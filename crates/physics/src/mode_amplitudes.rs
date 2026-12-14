//! Mode amplitudes for one key: damping leak, per-component amplitude
//! shape, per-row energy normalization against the row weights, random
//! phases, then a peak normalization.
//!
//! Every amplitude is multiplied by a protected integer factor (read as 1)
//! and the phases are drawn with a protected double (π). The math calls
//! are the host's (`expf`, `pow`).
use dsp::math::db_to_gain;
#[derive(Debug)]
pub struct Input<'a> {
    /// Row-major rows x components matrices.
    pub frequencies: &'a [f32],
    pub damping: &'a [f32],
    pub rows: usize,
    pub components: usize,
    /// Row weights (at least `rows` values).
    pub weights: &'a [f32],
    /// Percent of the fastest component's damping added to
    /// every component of a row.
    pub damping_leak_percent: f32,
    /// Component amplitude floor in dB.
    pub floor_db: f32,
    /// Component amplitude shape.
    pub shape: f32,
    /// Random-phase scale (when the instrument's variation flag is set).
    pub phase_scale: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    /// Damping after the leak, amplitudes after peak normalization, phases.
    pub damping: Vec<f32>,
    pub amplitudes: Vec<f32>,
    pub phases: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("inputs differ in shape")]
    Shape,
    /// First-component damping <= 0.
    #[error("first-component damping not positive")]
    NonPositiveDamping,
    /// Negative row frequency.
    #[error("negative row frequency")]
    NegativeFrequency,
    /// |d_i + d_j| < 1e-20.
    #[error("damping sum below 1e-20")]
    DampingSum,
}

/// Row amplitudes, then the peak normalization.
///
/// # Errors
///
/// As [`generator_amplitudes`].
pub fn prepare(input: &Input<'_>) -> Result<Output, Error> {
    let mut out = generator_amplitudes(input)?;
    normalize_peak(&mut out.amplitudes);
    Ok(out)
}

/// Per row: a₀ = 1 and a_k = floor + (1 − floor)·(d_k /
/// max(d₀, 1e-10))^(3.5 − 3·shape) (shape ≥ 1/2, double `pow`) or
/// floor + ((1 − floor)·2·shape)·r² with floor = expf(−0.1151·dB) (one
/// unless one component or 0 dB); the damping gains leak·0.01·d₀. Then,
/// rows last to first, the amplitudes times weight / sqrt(Σ_j Σ_i
/// a_j·a_i / (d_i + d_j)) (double).
///
/// # Errors
///
/// [`Error::Shape`] when there are no components or the frequencies, damping or weights do not
/// cover the rows. [`Error::NonPositiveDamping`] for a row whose first component has no damping
/// above 0. [`Error::NegativeFrequency`] for a row whose first frequency is negative.
/// [`Error::DampingSum`] for two dampings that cancel to under 1e-20.
pub fn generator_amplitudes(input: &Input<'_>) -> Result<Output, Error> {
    let (rows, n) = (input.rows, input.components);
    if n == 0 || input.frequencies.len() != rows * n || input.damping.len() != rows * n || input.weights.len() < rows {
        return Err(Error::Shape);
    }
    let floor = if input.floor_db != 0.0 && n != 1 { db_to_gain(-input.floor_db) as f64 } else { 1.0 };
    let span = 1.0 - floor;
    let exponent = (input.shape * -3.0) as f64 + 3.5;
    let quadratic = span * (input.shape + input.shape) as f64;
    let leak = input.damping_leak_percent * 0.01_f32;
    let mut damping = input.damping.to_vec();
    let mut amplitudes = vec![0f32; rows * n];
    for row in 0..rows {
        let d = &mut damping[row * n..(row + 1) * n];
        let a = &mut amplitudes[row * n..(row + 1) * n];
        a[0] = 1.0;
        for k in 1..n {
            if d[0] <= 0.0 {
                return Err(Error::NonPositiveDamping);
            }
            let ratio = d[k] / d[0].max(1.0e-10_f32);
            let value = if 0.5 <= input.shape {
                span * (ratio as f64).powf(exponent)
            } else {
                quadratic * (ratio * ratio) as f64
            };
            a[k] = (floor + value) as f32;
        }
        let fastest = leak * d[0];
        for value in d.iter_mut() {
            *value += fastest;
        }
    }
    for row in (0..rows).rev() {
        if input.frequencies[row * n] < 0.0 {
            return Err(Error::NegativeFrequency);
        }
        let d = &damping[row * n..(row + 1) * n];
        let a = &amplitudes[row * n..(row + 1) * n];
        let mut energy = 0f64;
        for j in 0..n {
            for i in 0..n {
                let sum = (d[j] + d[i]) as f64;
                if sum.abs() < 1.0e-20_f64 {
                    return Err(Error::DampingSum);
                }
                energy += (a[j] * a[i]) as f64 / sum;
            }
        }
        let scale = input.weights[row] as f64 / energy.sqrt();
        for value in &mut amplitudes[row * n..(row + 1) * n] {
            *value = (scale * *value as f64) as f32;
        }
    }
    Ok(Output { damping, amplitudes, phases: random_phases(rows, n, input.phase_scale) })
}

/// The generator's peak normalization: every
/// amplitude times 1 / max |a| (the maximum kept unless strictly
/// exceeded; no guard for an all-zero matrix).
pub fn normalize_peak(amplitudes: &mut [f32]) {
    let peak = amplitudes.iter().fold(0f32, |m, &v| {
        let v = if v < 0.0 { -v } else { v };
        if m < v { v } else { m }
    });
    let gain = 1.0 / peak;
    for value in amplitudes {
        *value *= gain;
    }
}

/// The protected double used for the phases (π).
pub const RANDOM_PHASE_DOUBLE: f64 = std::f64::consts::PI;

/// Row-major random phases: zero, or for a nonzero scale
/// `(f32)((D + D) * scale * ((f32)w * 2^-32 - 0.5))` per component, rows
/// outer, with Marsaglia xorshift128 seeded (x, y, z, w) = (0x2983,
/// 0x6b09c700, 0x77cbeb39, 0x8a94b57e).
pub fn random_phases(rows: usize, components: usize, scale: f32) -> Vec<f32> {
    let mut phases = vec![0f32; rows * components];
    if scale == 0.0 {
        return phases;
    }
    let mut rng = dsp::rng::Xorshift128([0x2983, 0x6b09_c700, 0x77cb_eb39, 0x8a94_b57e]);
    let twice = RANDOM_PHASE_DOUBLE + RANDOM_PHASE_DOUBLE;
    for phase in &mut phases {
        *phase = ((twice * scale as f64) * rng.centred() as f64) as f32;
    }
    phases
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input<'a>(f: &'a [f32], d: &'a [f32], w: &'a [f32], n: usize) -> Input<'a> {
        Input {
            frequencies: f,
            damping: d,
            rows: f.len() / n,
            components: n,
            weights: w,
            damping_leak_percent: 6.0,
            floor_db: 9.0,
            shape: 0.7,
            phase_scale: 0.0,
        }
    }

    #[test]
    fn leak_shape_energy_and_peak_follow_the_source_formulas() {
        let f = [440., 440.1, 440.4, 880., 880.2, 880.8];
        let d = [0.5, 1.0, 2.0, 1.0, 1.5, 3.0];
        let w = [2.0, 1.0];
        let out = prepare(&input(&f, &d, &w, 3)).unwrap();
        // Leak: 6% of the first component's damping.
        assert_eq!(out.damping[1], 6.0 * 0.01 * 0.5 + 1.0);
        // Shape: ratio^(3.5 - 3*0.7) * (1 - floor) + floor.
        let floor = (-9.0f64 * 10f64.ln() / 20.).exp();
        let a1 = (2.0f64).powf(3.5 - 2.1) * (1. - floor) + floor;
        let a2 = (4.0f64).powf(3.5 - 2.1) * (1. - floor) + floor;
        let a = [1.0, a1, a2];
        let dl: Vec<f64> = d[..3].iter().map(|v| *v as f64 + 0.03).collect();
        let mut energy = 0.;
        for j in 0..3 {
            for i in 0..3 {
                energy += a[j] * a[i] / (dl[i] + dl[j]);
            }
        }
        let row0: Vec<f64> = a.iter().map(|v| v * 2.0 / energy.sqrt()).collect();
        let peak = out.amplitudes.iter().fold(0f32, |m, v| m.max(v.abs()));
        assert_eq!(peak, 1.0);
        // Ratios within a row survive the global rescale.
        let ratio = out.amplitudes[2] / out.amplitudes[0];
        assert!(((ratio as f64) - row0[2] / row0[0]).abs() < 1e-5);
        assert!(out.phases.iter().all(|p| *p == 0.0));
    }

    #[test]
    fn single_component_and_source_assertions() {
        let f = [100., 200.];
        let d = [1.0, 2.0];
        let w = [1.0, 4.0];
        let out = prepare(&input(&f, &d, &w, 1)).unwrap();
        // One component: a = w * sqrt(2 d') with d' = d * 1.06.
        let expect0 = 1.0 * (2.0f64 * 1.06).sqrt();
        let expect1 = 4.0 * (2.0f64 * 2.12).sqrt();
        assert!((out.amplitudes[0] as f64 - expect0 / expect1).abs() < 1e-6);
        assert_eq!(out.amplitudes[1], 1.0);
        let bad = [0.0, 1.0];
        assert_eq!(prepare(&input(&[1., 1.], &bad, &w, 2)), Err(Error::NonPositiveDamping));
        let mut random = input(&f, &d, &w, 1);
        random.phase_scale = 0.1;
        let out = prepare(&random).unwrap();
        assert_eq!(out.phases, random_phases(2, 1, 0.1));
    }

    #[test]
    fn random_phases_follow_the_reseeded_xorshift128() {
        // First output of xorshift128 from the source seed, by hand:
        // t = 0x2983 ^ (0x2983 << 11); w' = w ^ (w >> 19) ^ t ^ (t >> 8).
        let (x, w) = (0x2983u32, 0x8a94_b57eu32);
        let t = x ^ (x << 11);
        let first = w ^ (w >> 19) ^ t ^ (t >> 8);
        let unit = dsp::rng::unit(first) - 0.5;
        let p = random_phases(2, 3, 0.4);
        assert_eq!(p[0], ((2. * std::f64::consts::PI * 0.4f32 as f64) * unit as f64) as f32);
        assert!(p.iter().all(|v| v.abs() <= 0.4 * std::f32::consts::PI));
        assert!(p.windows(2).all(|pair| pair[0] != pair[1]));
        // Reseeded per call; zero scale gives zeros.
        assert_eq!(p, random_phases(2, 3, 0.4));
        assert!(random_phases(2, 3, 0.0).iter().all(|v| *v == 0.0));
    }
}
