//! Per-row mode weights: the stored per-key spectrum row, shaped with the
//! preset's static hammer hardness; `mode_amplitudes`
//! then turns them into mode amplitudes. The per-strike, velocity-dependent
//! hardness enters later, in the note-on timbre stage (`note_on::timbre`).
//! Math calls are the host's (`log`, `exp`, `logf`).
use dsp::math::{db_to_gain, db_to_gain_f64};
pub struct Input<'a> {
    /// Stored spectrum for the key, one value per row.
    pub values: &'a [f32],
    /// Partial index per row.
    pub indices: &'a [f32],
    pub quadratic: f32,
    pub fundamental: f32,
    /// Curve over ln(frequency), in dB; `None` when the preset does not apply it.
    pub profile_db: Option<&'a dyn Fn(f32) -> f32>,
    /// Model curve over ln(frequency), in dB.
    pub model_db: &'a dyn Fn(f32) -> f32,
    /// The model curve is weighted by (1 − this).
    pub model_mix: f32,
    /// dB per partial index 1..=N; must be nonempty with last value 0.
    pub partial_db: &'a [f32],
    /// At the note pitch: tilt exponent (clamped to [0.1, 10]), Gaussian
    /// centre and width in Hz.
    pub hardness: f32,
    pub centre: f32,
    pub width: f32,
    /// Per-key level and tilt slope.
    pub level: f32,
    pub slope: f32,
    /// A protected integer value, subtracted before the logarithm.
    pub log_offset: f64,
}

impl<'a> std::fmt::Debug for Input<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Input").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    /// A stored weight is <= 1e-35.
    #[error("a stored weight is not above 1e-35")]
    NonPositiveWeight,
    #[error("a partial index has no weight")]
    MissingIndex,
    /// `partial_db` empty or not ending in 0.
    #[error("partial dB curve empty or not ending in 0")]
    PartialCurve,
}

/// The partial's frequency:
/// (n·f0)·sqrt(fma(n·n, q, 1)), in double.
fn partial_frequency(n: f64, quadratic: f32, fundamental: f32) -> f64 {
    (n * fundamental as f64) * (n * n).mul_add(quadratic as f64, 1.0).sqrt()
}

/// Three stages over the rows.
/// 1. weight · exp((profile(ln f) + (1 − mix)·model(ln f))·ln10/20), the
///    curves at ln f in float;
/// 2. weight · exp(c·ln10/20), c the `partial_db` curve (knots 1..=N) at
///    the row's partial index;
/// 3. the Gaussian-weighted log tilt: with e = exp(−d²) (exp(−100) past
///    d² > 100), d = (f − centre)/width, line = fma(−f/f0, slope,
///    logf(level)), s = fma(e, hardness − 1, 1), the weight becomes
///    exp(fma(ln(w − offset) − line, s, line)).
///
/// # Errors
///
/// [`Error::NonPositiveWeight`] for a stored weight of 1e-35 or less. [`Error::MissingIndex`]
/// for a weight without a partial index. [`Error::PartialCurve`] for a partial dB curve that is
/// empty or does not end in 0.
pub fn weights(input: &Input<'_>) -> Result<Vec<f32>, Error> {
    let mut w = input.values.to_vec();
    for (i, weight) in w.iter_mut().enumerate() {
        if *weight <= 1.0e-35_f32 {
            return Err(Error::NonPositiveWeight);
        }
        let n = *input.indices.get(i).ok_or(Error::MissingIndex)? as f64;
        let ln_f = partial_frequency(n, input.quadratic, input.fundamental).ln() as f32;
        let a = input.profile_db.map_or(0.0, |curve| curve(ln_f) as f64);
        let g = a + ((1.0 - input.model_mix) * (input.model_db)(ln_f)) as f64;
        let factor = db_to_gain_f64(g);
        *weight = (factor * *weight as f64) as f32;
    }
    if input.partial_db.last() != Some(&0.0) {
        return Err(Error::PartialCurve);
    }
    let knots: Vec<f32> = (1..=input.partial_db.len()).map(|k| k as f32).collect();
    for i in 0..w.len().min(input.indices.len()) {
        let c = library::interpolate(&knots, input.partial_db, input.indices[i], library::Boundary::Clamp);
        let factor = db_to_gain_f64(c as f64);
        w[i] = (factor * w[i] as f64) as f32;
    }
    let level = input.level.ln() as f64;
    let hardness = (input.hardness + -1.0) as f64;
    for i in 0..w.len() {
        let n = *input.indices.get(i).ok_or(Error::MissingIndex)? as f64;
        let f = partial_frequency(n, input.quadratic, input.fundamental);
        let d = (f - input.centre as f64) / input.width as f64;
        let e = if d * d > 100.0 { 3.720075976020836e-44_f64 } else { (-(d * d)).exp() };
        let l = (w[i] as f64 - input.log_offset).ln();
        let line = (-(f / input.fundamental as f64)).mul_add(input.slope as f64, level);
        let s = e.mul_add(hardness, 1.0);
        w[i] = (l - line).mul_add(s, line).exp() as f32;
    }
    Ok(w)
}

/// The Clavinet's two pickups on the weights, applied after the weights
/// are set. Row i's partial number n is seen at the
/// pickups as s1 = sin(nπ·`x_low`) and s2 = sin(nπ·`x_high`) (positions
/// looked up at the pitch); `low` and `high` are the Clavinet Low /
/// High Mic parameters, the high one taken as
/// 0.001 when both are below 0.001.
/// * `mixed`: with m = min(|low − high|, 1) and
///   c = sqrt(fma(low, low, high²)/2)·(1 − m), each weight is multiplied
///   by c + m·|fma(low, s1, high·s2)| / max(|s1 + s2|, `floor`).
/// * otherwise: by |fma(low, s1, high·s2)| / max(|s1 + s2|,
///   fma(`floor`·|low − high|, 1/2, 0.001)), times 10^(n·g/20) with
///   g = `tilt_db`·((|low| − |high|)·(`fundamental`/10000)).
///
/// Both pickups at +1 leave the weights as they are. s1 is computed in
/// single precision (`sinf`) and s2 in double (`sin`), as the source does;
/// π is a protected double.
#[expect(
    clippy::too_many_arguments,
    reason = "the routine's inputs, passed one by one as the trial's routine takes them"
)]
pub fn clavinet_pickups(
    weights: &mut [f32],
    indices: &[f32],
    low: f32,
    high: f32,
    x_low: f32,
    x_high: f32,
    floor: f32,
    tilt_db: f32,
    fundamental: f32,
    mixed: bool,
) {
    let high = if high < 0.001 && low < 0.001 { 0.001 } else { high };
    let pickups = |n: f32| {
        let k = n as f64 * std::f64::consts::PI;
        let s1 = ((k * x_low as f64) as f32).sin();
        let s2 = (k * x_high as f64).sin() as f32;
        (s1, s2, low.mul_add(s1, high * s2).abs())
    };
    if mixed {
        let m = (low - high).abs().min(1.0);
        let c = (low.mul_add(low, high * high) * 0.5).sqrt() * (1.0 - m);
        for (w, &n) in weights.iter_mut().zip(indices) {
            let (s1, s2, mix) = pickups(n);
            let den = (s1 + s2).abs();
            let den = den.max(floor);
            *w *= c + (m * mix) / den;
        }
    } else {
        let fl = (floor * (low - high).abs()).mul_add(0.5, 0.001);
        let g = tilt_db * ((low.abs() - high.abs()) * (fundamental / 10000.0));
        for (w, &n) in weights.iter_mut().zip(indices) {
            let (s1, s2, mix) = pickups(n);
            let den = (s1 + s2).abs();
            let den = den.max(fl);
            let tilt = db_to_gain(n * g);
            *w *= (mix / den) * tilt;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clavinet_pickups_in_phase_change_nothing() {
        let mut w = vec![1.0f32, 0.5, 0.25, 0.125];
        let n = [1.0, 2.0, 3.0, 4.0];
        clavinet_pickups(&mut w, &n, 1.0, 1.0, 0.2252, 0.0763, 0.6, -6.0, 261.6, true);
        assert_eq!(w, vec![1.0, 0.5, 0.25, 0.125]);
        // The low pickup reversed: |s2 − s1| / max(|s1 + s2|, floor).
        clavinet_pickups(&mut w, &n, -1.0, 1.0, 0.2252, 0.0763, 0.6, -6.0, 261.6, true);
        let pi = std::f64::consts::PI;
        let (s1, s2) = ((pi * 0.2252f32 as f64) as f32, (pi * 0.0763f32 as f64) as f32);
        let want = (s2.sin() - s1.sin()).abs() / (s1.sin() + s2.sin()).abs().max(0.6);
        assert!((w[0] - want).abs() < 1e-6, "{} vs {want}", w[0]);
    }

    fn input<'a>(values: &'a [f32], indices: &'a [f32], zero: &'a dyn Fn(f32) -> f32) -> Input<'a> {
        Input {
            values,
            indices,
            quadratic: 6.5e-4,
            fundamental: 440.,
            profile_db: None,
            model_db: zero,
            model_mix: 1.0,
            partial_db: &[0.0],
            hardness: 1.0,
            centre: 4000.,
            width: 2000.,
            level: 25.67,
            slope: 0.296,
            log_offset: 0.0,
        }
    }

    #[test]
    fn unit_hardness_keeps_the_stored_row() {
        let zero = |_: f32| 0.0;
        let values = [28.809546, 16.276981, 13.79749, 0.05];
        let indices = [1., 2., 3., 4.];
        let w = weights(&input(&values, &indices, &zero)).unwrap();
        for (a, b) in w.iter().zip(values) {
            assert!(((a - b) / b).abs() < 1e-6, "{a} {b}");
        }
    }

    #[test]
    fn hardness_pulls_partials_toward_the_line_near_the_centre() {
        let zero = |_: f32| 0.0;
        let values = [28.8, 16.3, 13.8, 9.8, 3.6, 4.8, 3.1, 1.8, 1.0, 0.97];
        let indices: Vec<f32> = (1..=10).map(|i| i as f32).collect();
        let mut soft = input(&values, &indices, &zero);
        soft.hardness = 0.5;
        let w = weights(&soft).unwrap();
        // Row 9 (f ~ 3960 Hz) sits at the centre: halfway in log space.
        let line = (25.67f64).ln() - 9. * (1. + 81. * 6.5e-4f64).sqrt() * 0.296;
        let expected = ((values[8] as f64).ln() * 0.5 + line * 0.5).exp();
        assert!(((w[8] as f64 - expected) / expected).abs() < 1e-3, "{} {expected}", w[8]);
        // Row 1 (440 Hz) is 1.78 widths below the centre: weight e^-3.17.
        let f = 440. * (1. + 6.5e-4f64).sqrt();
        let e = (-((f - 4000.) / 2000.).powi(2)).exp();
        let line = (25.67f64).ln() - (1. + 6.5e-4f64).sqrt() * 0.296;
        let s = 1. - 0.5 * e;
        let expected = (s * ((values[0] as f64).ln() - line) + line).exp();
        assert!(((w[0] as f64 - expected) / expected).abs() < 1e-5, "{} {expected}", w[0]);
    }

    #[test]
    fn decibel_curves_and_source_assertions() {
        let six = |_: f32| 6.0;
        let zero = |_: f32| 0.0;
        let values = [1.0, 1.0];
        let indices = [1., 2.];
        let mut i = input(&values, &indices, &six);
        i.model_mix = 0.0;
        let w = weights(&i).unwrap();
        assert!((w[0] - 1.995_262_3).abs() < 1e-5, "{}", w[0]);
        let mut i = input(&values, &indices, &zero);
        i.partial_db = &[6.0, 0.0];
        let w = weights(&i).unwrap();
        assert!((w[0] - 1.995_262_3).abs() < 1e-5 && (w[1] - 1.0).abs() < 1e-6);
        i.partial_db = &[6.0];
        assert_eq!(weights(&i), Err(Error::PartialCurve));
        let zeros = [0.0, 1.0];
        assert_eq!(weights(&input(&zeros, &indices, &zero)), Err(Error::NonPositiveWeight));
    }
}
