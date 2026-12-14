//! Per-key note-record fields read by the timbre stage. Callers evaluate
//! model and preset curves at the key's pitch (clamped at the ends) and
//! pass the values.
//!
//! The libm calls (`logf`, `expf`, `hypotf`, `atan2f`, `log10f`) are
//! `std`'s, which call the host's.

use dsp::math::{DB_TO_LN, clamp_nan_kept, gain_to_db, lerp};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Fewer than two partial indices for more rows.
    #[error("fewer than two partial indices for more rows")]
    TooFewPartialIndices,
    /// The preset's condition is nonzero: the murmur-hash perturbation
    /// needs the instrument seed, which is not traced.
    #[error("a nonzero condition needs the untraced instrument seed")]
    ConditionNotReconstructed,
}

/// Per-row partial index. The key's index list is extended with `last + first` until it
/// covers `rows`, then cut to `rows`.
///
/// # Errors
///
/// [`Error::TooFewPartialIndices`] when the list has fewer than two indices but the rows need
/// more.
pub fn partial_positions(indices: &[f32], rows: usize) -> Result<Vec<f32>, Error> {
    let mut v = indices.to_vec();
    if v.len() < rows {
        if v.len() < 2 {
            return Err(Error::TooFewPartialIndices);
        }
        while v.len() < rows {
            let next = v[v.len() - 1] + v[0];
            v.push(next);
        }
    }
    v.resize(rows, 1.0);
    Ok(v)
}

/// The string length: `clamp(curve · scalar, 0.1, 30)`.
pub fn string_length(length_curve: f32, length_scale: f32) -> f32 {
    clamp_nan_kept(length_curve * length_scale, 0.1, 30.0)
}

/// The natural log of the gain of `gain_db`.
pub fn log_gain(gain_db: f32) -> f32 {
    gain_db * DB_TO_LN
}

/// A two-component curve value read as a complex number (re, im) and turned
/// into `(logf(hypotf(re, im)), atan2f(im, re))`.
pub fn polar(re: f32, im: f32) -> (f32, f32) {
    (re.hypot(im).ln(), im.atan2(re))
}

/// `clamp(curve + scalar + condition term, −100, 25) · (model gain · ln10/20)`,
/// the condition term fused, `fma(ln(c + 1)·10, u, v)`, with u the
/// seed-and-key hash (no instrument seed, salted per use).
///
/// # Errors
///
/// Never: this always succeeds, and keeps the `Result` its callers expect.
pub fn hammer_tine_noise_nepers(
    noise_curve: f32,
    noise: f32,
    noise_scale: f32,
    condition: crate::resonance::Condition,
    key: f32,
) -> Result<f32, Error> {
    let mut v = noise_curve + noise;
    if condition.amount != 0.0 {
        let u = dsp::rng::unit(crate::resonance::condition_hash_plain(condition.seed, key, 0x20a583ad));
        v = ((condition.amount + 1.0).ln() * 10.0).mul_add(u, v);
    }
    let v = clamp_nan_kept(v, -100.0, 25.0);
    Ok(noise_scale * DB_TO_LN * v)
}

/// `clamp(curve · scalar · (u·c + 1), 0, 3)`, u the condition hash with the
/// instrument seed (salted per use).
///
/// # Errors
///
/// Never: this always succeeds, and keeps the `Result` its callers expect.
pub fn clamped_duplex_level(
    duplex_curve: f32,
    duplex_scale: f32,
    condition: crate::resonance::Condition,
    key: f32,
) -> Result<f32, Error> {
    Ok(clamp_nan_kept(crate::resonance::duplex_level(duplex_scale, duplex_curve, key, condition), 0.0, 3.0))
}

/// `(float)((double)(curve / 20) · ln 10)`: dB to nepers.
pub fn row_floor_nepers(row_floor_db: f32) -> f32 {
    ((row_floor_db / 20.0) as f64 * std::f64::consts::LN_10) as f32
}

/// A model three-component curve at pitch, each value clamped to [0, 1];
/// the source aborts unless it has three values.
pub fn blend_triple(values: &[f32]) -> Option<[f32; 3]> {
    let v: [f32; 3] = values.try_into().ok()?;
    Some(v.map(|x| clamp_nan_kept(x, 0.0, 1.0)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RowLevelError {
    /// Knots and values must match in length and be non-empty.
    #[error("knots and values differ in length or are empty")]
    Shape,
    /// Knots must be non-decreasing.
    #[error("knots decrease")]
    Unsorted,
}

/// For each mode row, `values` (a model multi-curve at pitch, times
/// ln10/20) interpolated over `log_knots` (logf of the model's knots) at
/// `logf(row frequency)` (column 0): the first value when
/// `x <= first knot`, the last when `last knot <= x`, else the segment
/// ends at the first knot not below x, weight `(x - k0) / span` (1 for a
/// zero span) and `fma(1 - w, v0, w·v1)`. A NaN x interpolates in the first
/// segment.
///
/// # Errors
///
/// [`RowLevelError::Shape`] when the knots and values differ in length or are empty.
/// [`RowLevelError::Unsorted`] when the knots decrease.
pub fn row_levels(log_knots: &[f32], values: &[f32], row_frequencies: &[f32]) -> Result<Vec<f32>, RowLevelError> {
    if log_knots.len() != values.len() || values.is_empty() {
        return Err(RowLevelError::Shape);
    }
    if log_knots.windows(2).any(|w| w[1] < w[0]) && values.len() > 1 {
        return Err(RowLevelError::Unsorted);
    }
    let n = values.len();
    Ok(row_frequencies
        .iter()
        .map(|&f| {
            let x = f.ln();
            if n == 1 || x <= log_knots[0] {
                return values[0];
            }
            if log_knots[n - 1] <= x {
                return values[n - 1];
            }
            let mut i = 0;
            while log_knots[i + 1] < x {
                i += 1;
            }
            let span = log_knots[i + 1] - log_knots[i];
            let w = if span == 0.0 { 1.0 } else { (x - log_knots[i]) / span };
            lerp(values[i], values[i + 1], w)
        })
        .collect())
}

/// Shaping gain of the key's spectrum, `(max|shaped| + 1e-12) / (max|stored row| + 1e-12)`, the
/// max taking `|x|` only when `m < |x|` (NaN skipped).
pub fn shaping_gain(stored_row: &[f32], shaped: &[f32]) -> f32 {
    let max = |v: &[f32]| v.iter().fold(0f32, |m, x| if m < x.abs() { x.abs() } else { m });
    let eps = 1.0e-12_f32;
    (max(shaped) + eps) / (max(stored_row) + eps)
}

/// The dB term added to both extra-partial level lists. A table over the
/// key's row frequencies (column 0, the first `min(rows, len + 1)`) holds
/// the per-partial dB (`partial_db`), zero past its end; each extra partial
/// takes its value at `max(1, position) * row_frequencies[0]` (zero
/// outside), minus `20 log10f(shaping_gain)`, or plus 1000 when that gain
/// is 0.
/// `None` when there are no rows.
pub fn extra_partial_spectrum_terms(
    positions: &[f32],
    row_frequencies: &[f32],
    partial_db: &[f32],
    shaping_gain: f32,
) -> Option<Vec<f32>> {
    if row_frequencies.is_empty() {
        return None;
    }
    let offset = gain_to_db(shaping_gain);
    let n = row_frequencies.len().min(partial_db.len() + 1);
    let values: Vec<f32> = (0..n).map(|i| partial_db.get(i).copied().unwrap_or(0.0)).collect();
    let knots = &row_frequencies[..n];
    Some(
        positions
            .iter()
            .map(|&p| {
                let x = if 1.0 <= p { p } else { 1.0 } * row_frequencies[0];
                library::interpolate(knots, &values, x, library::Boundary::ZeroOutside) - offset
            })
            .collect(),
    )
}

/// Extra partials (positions and two level lists) before the spectral
/// terms: model multi-curves at pitch. An empty position list clears both
/// level lists; both lengths must then match the positions.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtraPartials {
    pub positions: Vec<f32>,
    /// dB until [`ExtraPartials::finish`], nepers after.
    pub level_a: Vec<f32>,
    pub level_b: Vec<f32>,
}

impl ExtraPartials {
    pub fn new(positions: Vec<f32>, mut level_a: Vec<f32>, mut level_b: Vec<f32>) -> Option<Self> {
        if positions.is_empty() {
            level_a.clear();
            level_b.clear();
        }
        (level_b.len() == positions.len() && level_a.len() == positions.len()).then_some(Self {
            positions,
            level_a,
            level_b,
        })
    }

    /// For partials above 0.001 Hz (`f0 * position`, compared in double),
    /// adds `fma(1 - mix, model_db(ln f), profile)` with the instrument
    /// profile when enabled (else 0). Applied to `level_a` then `level_b`
    /// with the same curves.
    pub fn add_spectral_terms(
        &mut self,
        fundamental: f32,
        model_db: &dyn Fn(f32) -> f32,
        profile_db: Option<&dyn Fn(f32) -> f32>,
        mix: f32,
    ) {
        for levels in [&mut self.level_a, &mut self.level_b] {
            for (i, &p) in self.positions.iter().enumerate() {
                let f = fundamental * p;
                if (f as f64) > 0.001 {
                    let profile = profile_db.map_or(0.0, |c| c(f.ln()));
                    let model = model_db(f.ln());
                    levels[i] += (1.0 - mix).mul_add(model, profile);
                }
            }
        }
    }

    /// Final scaling: both level lists times ln10/20.
    pub fn finish(&mut self) {
        for v in self.level_a.iter_mut().chain(self.level_b.iter_mut()) {
            *v *= DB_TO_LN;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsp::math::db_to_gain;

    #[test]
    fn partial_positions_extend_and_resize() {
        assert_eq!(partial_positions(&[1.0, 2.0, 3.0], 5), Ok(vec![1.0, 2.0, 3.0, 4.0, 5.0]));
        assert_eq!(partial_positions(&[1.0, 2.0, 3.0, 4.0], 2), Ok(vec![1.0, 2.0]));
        assert_eq!(partial_positions(&[1.0], 3), Err(Error::TooFewPartialIndices));
        assert_eq!(partial_positions(&[1.0], 1), Ok(vec![1.0]));
    }

    #[test]
    fn clamps_and_db_helpers() {
        assert_eq!(string_length(1.0, 1.9), 1.9);
        assert_eq!(string_length(1.0, 100.0), 30.0);
        assert_eq!(string_length(0.0, 1.0), 0.1);
        assert_eq!(db_to_gain(0.0), 1.0);
        assert!((log_gain(15.0) - 15.0 * DB_TO_LN).abs() < 1e-6);
        let off = crate::resonance::Condition { amount: 0.0, seed: 0, instrument_seed: 0 };
        assert_eq!(hammer_tine_noise_nepers(0.0, 0.0, 0.0, off, 60.0), Ok(0.0));
        assert_eq!(hammer_tine_noise_nepers(40.0, 0.0, 1.0, off, 60.0), Ok(25.0 * DB_TO_LN));
        assert_eq!(clamped_duplex_level(2.0, 2.0, off, 60.0), Ok(3.0));
        // With a condition the level only grows (u ≥ 0) and stays clamped.
        let on = crate::resonance::Condition { amount: 2.0, seed: 1234, instrument_seed: 0 };
        let worn = hammer_tine_noise_nepers(0.0, 0.0, 1.0, on, 60.0).unwrap();
        assert!((0.0..=25.0 * DB_TO_LN).contains(&worn));
        let (lm, ph) = polar(0.95105654, -0.309017);
        assert!(lm.abs() < 1e-6 && (ph + 0.1 * std::f32::consts::PI).abs() < 1e-6);
    }

    #[test]
    fn shaping_gain_and_spectrum_term() {
        let g = shaping_gain(&[0.5, -2.0], &[1.0, 4.0]);
        assert!((g - 2.0).abs() < 1e-6);
        let t = extra_partial_spectrum_terms(&[1.0], &[100.0, 200.0, 300.0], &[], g).unwrap()[0];
        assert!((t + 20.0 * 2f32.log10()).abs() < 1e-5);
        assert_eq!(extra_partial_spectrum_terms(&[1.0], &[100.0], &[], 0.0), Some(vec![1000.0]));
        assert_eq!(extra_partial_spectrum_terms(&[1.0], &[], &[], 1.0), None);
        // Interpolated over the row frequencies, closed with 0 after the list.
        let v = extra_partial_spectrum_terms(&[0.5, 1.5, 2.5, 9.0], &[100.0, 200.0, 300.0], &[-3.0, 1.0, 0.0], 1.0)
            .unwrap();
        assert_eq!(v, vec![-3.0, -3.0 + 0.5 * 4.0, 0.5, 0.0]);
    }

    #[test]
    fn blend_triples_and_row_levels() {
        assert_eq!(blend_triple(&[-1.0, 0.5, 2.0]), Some([0.0, 0.5, 1.0]));
        assert_eq!(blend_triple(&[0.5]), None);
        let knots: Vec<f32> = [100.0f32, 1000.0].iter().map(|k| k.ln()).collect();
        let lv = row_levels(&knots, &[1.0, 2.0], &[50.0, 100.0, 316.22778, 1000.0, 5000.0]).unwrap();
        assert_eq!(lv[0], 1.0);
        assert_eq!(lv[1], 1.0);
        assert!((lv[2] - 1.5).abs() < 1e-5);
        assert_eq!(lv[3], 2.0);
        assert_eq!(lv[4], 2.0);
        assert_eq!(row_levels(&knots, &[1.0], &[1.0]), Err(RowLevelError::Shape));
    }

    #[test]
    fn extra_partials_shape_and_scale() {
        assert!(ExtraPartials::new(vec![], vec![1.0], vec![2.0]).unwrap().level_a.is_empty());
        assert!(ExtraPartials::new(vec![1.0], vec![1.0, 2.0], vec![1.0]).is_none());
        let mut x = ExtraPartials::new(vec![13.0, 26.0], vec![-18.0, -15.0], vec![-23.0, -20.0]).unwrap();
        x.add_spectral_terms(100.0, &|_| 2.0, None, 0.5);
        assert_eq!(x.level_a, vec![-17.0, -14.0]);
        assert_eq!(x.level_b, vec![-22.0, -19.0]);
        x.finish();
        assert_eq!(x.level_a[0], -17.0 * DB_TO_LN);
    }
}
