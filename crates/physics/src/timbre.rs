//! Note-on timbre stage: the component blend and the strike-position comb.
//!
//! The mode table is four row-major `rows x components` arrays: frequency,
//! damping, amplitude and phase.
//!
//! The math calls are `std`'s, which call the host libm (`sinf`, `logf`,
//! `expf`, `sin`) as the trial does.

/// Mode table (one voice's copy).
#[derive(Debug, Clone, PartialEq)]
pub struct ModeTable {
    pub components: usize,
    pub rows: usize,
    pub frequency: Vec<f32>,
    pub damping: Vec<f32>,
    pub amplitude: Vec<f32>,
    pub phase: Vec<f32>,
}

impl ModeTable {
    pub fn new(components: usize, rows: usize) -> Self {
        let n = components * rows;
        Self {
            components,
            rows,
            frequency: vec![0.0; n],
            damping: vec![0.0; n],
            amplitude: vec![0.0; n],
            phase: vec![0.0; n],
        }
    }
}

/// The component blend: components 1.. of every row move towards
/// component 0. `low`/`high` are the first three values of two per-key
/// vectors; `amount` and `mix` are blend controls. The endpoints c_i = fma(low_i, 1 − mix, mix·high_i);
/// below 1/2 the pair (c0, c1) at t = 2·amount, else (c1, c2) at
/// t = 2·(min(amount, 1) − 1/2); w = fma(−t, t, 2t); each component
/// x becomes fma(w, hi − lo, lo) with lo/hi = fma(1 − c, x, c·x₀).
/// Tables with one component are unchanged.
pub fn blend_components(table: &mut ModeTable, low: [f32; 3], high: [f32; 3], amount: f32, mix: f32) {
    let n = table.components;
    if n <= 1 {
        return;
    }
    let q = 1.0 - mix;
    let c = |i: usize| low[i].mul_add(q, high[i] * mix);
    let (a, b, t) = if amount < 0.5 {
        (c(0), c(1), amount + amount)
    } else {
        let t = amount.min(1.0);
        let t = t + -0.5;
        (c(1), c(2), t + t)
    };
    let w = (-t).mul_add(t, t + t);
    for row in 0..table.rows {
        let base = row * n;
        let x0 = table.amplitude[base];
        let (ax, bx) = (a * x0, b * x0);
        for j in 1..n {
            let x = table.amplitude[base + j];
            let lo = (1.0 - a).mul_add(x, ax);
            let hi = (1.0 - b).mul_add(x, bx);
            table.amplitude[base + j] = w.mul_add(hi - lo, lo);
        }
    }
}

/// Record and instrument inputs of the strike-position comb.
#[derive(Debug)]
pub struct CombInputs<'a> {
    /// Reference position and the scale of the voice position.
    pub(crate) reference: f32,
    pub(crate) scale: f32,
    pub(crate) level: f32,
    pub(crate) slope: f32,
    /// Per-row partial position (at least `rows` values).
    pub(crate) row_position: &'a [f32],
    /// Floor in `[0]`, odd-harmonic weights after it.
    pub(crate) weights: &'a [f32],
    /// Enables the phase flip.
    pub(crate) phase_flip: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CombError {
    /// The source asserts when the row positions are shorter than the rows.
    #[error("row positions shorter than the rows")]
    MissingRowPosition,
}

const PI: f64 = std::f64::consts::PI;

/// The strike-position comb. `strike` is the clamped strike value. Amplitudes are rescaled in
/// the log domain by the ratio of the comb at `strike * scale` to the comb
/// at `reference`; with `phase_flip`, rows whose sine at the voice position
/// is negative get +pi added to every phase.
///
/// # Errors
///
/// [`CombError::MissingRowPosition`] when the row positions are shorter than the rows while the
/// comb or the phase flip needs them.
pub fn strike_comb(table: &mut ModeTable, c: &CombInputs<'_>, strike: f32) -> Result<(), CombError> {
    let x2 = strike * c.scale;
    let x1 = c.reference;
    let n = table.components;
    if c.row_position.len() < table.rows && table.rows > 0 && (((x1 - x2).abs() as f64) > 1e-4 || c.phase_flip) {
        return Err(CombError::MissingRowPosition);
    }
    if ((x1 - x2).abs() as f64) > 1e-4 {
        // Weights past the floor: in blocks of eight (when there are at
        // least eight) the products are rounded and added in order, the
        // rest fused.
        let blocks = if c.weights.len() >= 9 { (c.weights.len() - 1) & !7 } else { 0 };
        for row in 0..table.rows {
            let f = c.row_position[row];
            let (mut s1, mut s2) = (0f32, 0f32);
            for (idx, &w) in c.weights.iter().enumerate().skip(1) {
                let d = (2 * idx - 1) as f64 * PI * f as f64;
                let (a, b) = (((x1 as f64 * d) as f32).sin(), ((x2 as f64 * d) as f32).sin());
                if idx <= blocks {
                    s1 += w * a;
                    s2 += w * b;
                } else {
                    s1 = w.mul_add(a, s1);
                    s2 = w.mul_add(b, s2);
                }
            }
            let g = 1.0 - row as f32 / table.rows as f32;
            let floor = c.weights.first().copied().unwrap_or(0.0);
            let (s1, s2) = (g * s1.abs(), g * s2.abs());
            let s1 = s1.max(floor);
            let s2 = s2.max(floor);
            for j in 0..n {
                let a = &mut table.amplitude[row * n + j];
                if *a != 0.0 {
                    let t = f * c.slope;
                    let l = (*a / c.level).ln();
                    let r = (s2 / s1).ln();
                    *a = (((l + t) + r) - t).exp() * c.level;
                }
            }
        }
    }
    if c.phase_flip {
        for row in 0..table.rows {
            let d = (c.row_position[row] as f64 * x2 as f64 * PI).sin();
            if (d as f32) < 0.0 {
                for j in 0..n {
                    let p = &mut table.phase[row * n + j];
                    *p = (*p as f64 + PI) as f32;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> ModeTable {
        let mut t = ModeTable::new(3, 2);
        t.amplitude = vec![1.0, 0.5, 0.25, 2.0, 1.0, 0.0];
        t
    }

    #[test]
    fn blend_leaves_single_component_tables_alone() {
        let mut t = ModeTable::new(1, 2);
        t.amplitude = vec![1.0, 2.0];
        blend_components(&mut t, [0.0; 3], [1.0; 3], 0.7, 0.5);
        assert_eq!(t.amplitude, vec![1.0, 2.0]);
    }

    #[test]
    fn blend_low_and_high_branches() {
        // amount < 0.5: endpoints c0 (w = 0) and c1 (w = 1 at amount = 0.5).
        let mut t = table();
        blend_components(&mut t, [1.0, 0.0, 0.5], [1.0, 0.0, 0.5], 0.0, 0.0);
        // c0 = 1: every component becomes component 0.
        assert_eq!(t.amplitude, vec![1.0, 1.0, 1.0, 2.0, 2.0, 2.0]);
        let mut t = table();
        blend_components(&mut t, [1.0, 0.0, 0.5], [1.0, 0.0, 0.5], 1.0, 0.0);
        // amount 1 -> t = 1, w = 1 -> c2 = 0.5: halfway to component 0.
        assert_eq!(t.amplitude, vec![1.0, 0.75, 0.625, 2.0, 1.5, 1.0]);
        let mut t = table();
        blend_components(&mut t, [1.0, 0.0, 0.5], [1.0, 0.0, 0.5], 0.5, 0.0);
        // amount 0.5 -> t = 0, w = 0 -> c1 = 0: unchanged.
        assert_eq!(t.amplitude, table().amplitude);
    }

    #[test]
    fn comb_is_identity_at_the_reference_position_and_scales_otherwise() {
        let pos = [1.0f32, 2.0];
        let w = [0.01f32, 1.0, 0.5];
        let c = CombInputs {
            reference: 0.125,
            scale: 1.0,
            level: 1.0,
            slope: 0.0,
            row_position: &pos,
            weights: &w,
            phase_flip: false,
        };
        let mut t = table();
        strike_comb(&mut t, &c, 0.125).unwrap();
        assert_eq!(t.amplitude, table().amplitude);
        let mut t = table();
        strike_comb(&mut t, &c, 0.25).unwrap();
        let comb = |x: f32, f: f32| {
            ((x as f64 * PI * f as f64) as f32).sin() + 0.5 * ((x as f64 * 3.0 * PI * f as f64) as f32).sin()
        };
        let ratio = comb(0.25, 1.0).abs() / comb(0.125, 1.0).abs();
        assert!((t.amplitude[1] - 0.5 * ratio).abs() < 1e-5, "{} {}", t.amplitude[1], 0.5 * ratio);
        assert_eq!(t.amplitude[5], 0.0); // zero amplitudes stay zero
    }

    #[test]
    fn comb_flips_phases_of_rows_with_negative_sine() {
        let pos = [1.0f32, 6.0];
        let w = [0.0f32];
        let c = CombInputs {
            reference: 0.25,
            scale: 1.0,
            level: 1.0,
            slope: 0.0,
            row_position: &pos,
            weights: &w,
            phase_flip: true,
        };
        let mut t = table();
        strike_comb(&mut t, &c, 0.25).unwrap();
        // sin(pi*0.25) > 0 keeps row 0; sin(6*pi*0.25) = -1 flips row 1.
        assert_eq!(&t.phase[..3], &[0.0; 3]);
        assert!(t.phase[3..].iter().all(|p| (*p - std::f32::consts::PI).abs() < 1e-6));
        let short = CombInputs { row_position: &pos[..1], ..c };
        assert_eq!(strike_comb(&mut table(), &short, 0.25), Err(CombError::MissingRowPosition));
    }
}
