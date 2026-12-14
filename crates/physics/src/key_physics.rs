//! The key's stretch (cents) and the string's quadratic coefficient, in
//! float with the host libm (`powf`, `expf`, `log10f`, `log2`, `exp2`).

#[derive(Debug)]
pub struct Input {
    pub key: u32,
    /// The preset's shape value times its curve at the key.
    pub preset_shape: f32,
    pub model_shape: f32,

    pub shift_falloff: f32,

    pub amplitude: f32,

    pub center: f32,

    pub distance_scale: f32,

    pub smoothing_square: f32,
}
#[derive(Debug)]
pub struct Prepared {
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the oracle test, which checks it against the trial"))]
    pub(crate) shift: f32,
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the oracle test, which checks it against the trial"))]
    pub(crate) cents: f64,
    pub quadratic: f64,
}
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    /// The stored curve has no value at the shifted key.
    #[error("the stored curve has no value at the shifted key")]
    InvalidInput,
}

/// The shift and gain both branches share.
fn shift_and_gain(input: &Input) -> (f32, f32) {
    let eased = |x: f32| (1.0 - x).max(0.0).mul_add(0.3_f32, x);
    let preset = input.preset_shape;
    let preset = if preset < 0.1_f32 { 0.1_f32 } else { preset };
    let preset = if preset > 30.0 { 30.0 } else { preset };
    let u = eased((preset / 10.0).powf(0.85_f32) * 10.0);
    let v = eased((input.model_shape / 10.0).powf(0.85_f32) * 10.0);
    let width = input.center + -12.0;
    let pivot = 1.83_f32;
    let baseline = (width * (v - pivot)) / 8.17_f32;
    let current = (width * (u - pivot)) / 8.17_f32;
    let shift = (current + baseline.round()) - baseline;
    let fall = (-(input.shift_falloff * shift)).exp();
    let gain = (pivot / u).powf(8.0).mul_add(0.100000024_f32, 0.9_f32) * fall;
    (shift, gain)
}

/// The quadratic coefficient, 2^(cents/600) − 1.
fn prepared(shift: f32, cents: f64) -> Prepared {
    Prepared { shift, cents, quadratic: (cents / 600.0).exp2() - 1.0 }
}

/// No stored curve: cents =
/// min(amplitude·gain·exp(scale·(sqrt(fma(d, d, s)) − sqrt(s))), 2400) with
/// d = (shift − centre) + key.
///
/// # Errors
///
/// Never: this path always succeeds, and returns a `Result` so it can stand in for
/// [`with_stored_curve_scalar`].
pub fn without_stored_curve_scalar(input: &Input) -> Result<Prepared, Error> {
    let (shift, gain) = shift_and_gain(input);
    let level = input.amplitude * gain;
    let d = (shift - input.center) + input.key as f32;
    let distance = d.mul_add(d, input.smoothing_square).sqrt() - input.smoothing_square.sqrt();
    let cents = (level * (input.distance_scale * distance).exp()).min(2400.0);
    Ok(prepared(shift, cents as f64))
}

/// The stored curve (`curve` evaluates it): log10 of
/// the inharmonicity B at key + shift, the gain multiplying B:
/// B = expf((log10f(gain) + curve)·ln 10), cents = min(1200·log2(sqrt(B + 1)),
/// 2400) in double.
///
/// # Errors
///
/// [`Error::InvalidInput`] when the stored curve has no value at the shifted key.
pub fn with_stored_curve_scalar(input: &Input, curve: &dyn Fn(f32) -> Option<f32>) -> Result<Prepared, Error> {
    let (shift, gain) = shift_and_gain(input);
    let stored = curve(shift + input.key as f32).ok_or(Error::InvalidInput)?;
    let b = ((gain.log10() + stored) * std::f32::consts::LN_10).exp();
    let cents = ((b as f64 + 1.0).sqrt().log2() * 1200.0).min(2400.0);
    Ok(prepared(shift, cents))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_shape_preserves_integer_shift_and_zero_amplitude() {
        // Shape=10 maps to 10 exactly; pivot/shape is not an identity, so
        // isolate zero amplitude and shift rounding without a fabricated piano.
        let p = without_stored_curve_scalar(&Input {
            key: 37,
            preset_shape: 10.,
            model_shape: 10.,
            shift_falloff: 0.,
            amplitude: 0.,
            center: 37.,
            distance_scale: 0.,
            smoothing_square: 80.,
        })
        .unwrap();
        assert_eq!(p.shift, 25.);
        assert_eq!(p.cents, 0.);
        assert_eq!(p.quadratic, 0.);
    }
    #[test]
    fn quadratic_conversion_and_cap_are_connected() {
        let p = without_stored_curve_scalar(&Input {
            key: 69,
            preset_shape: 1.9,
            model_shape: 1.9,
            shift_falloff: 0.09,
            amplitude: 10_000.,
            center: 37.,
            distance_scale: 0.09,
            smoothing_square: 80.,
        })
        .unwrap();
        assert_eq!(p.cents, 2400.);
        assert_eq!(p.quadratic, 15.);
    }
    fn stored_input() -> Input {
        Input {
            key: 60,
            preset_shape: 10.,
            model_shape: 10.,
            shift_falloff: 0.,
            amplitude: 1e6,
            center: 37.,
            distance_scale: 1.,
            smoothing_square: 80.,
        }
    }
    #[test]
    fn stored_curve_is_log10_inharmonicity_at_shifted_key() {
        // Equal shapes: integer shift 25 (as above), gain = 0.1 * (pivot/u)^8 + 0.9.
        let (shift, gain) = shift_and_gain(&stored_input());
        assert_eq!(shift, 25.);
        let queried = std::cell::Cell::new(0f32);
        let p = with_stored_curve_scalar(&stored_input(), &|x| {
            queried.set(x);
            Some(-3.0)
        })
        .unwrap();
        assert_eq!(queried.get(), 85.);
        // B = gain * 1e-3; cents = 600 log2(1 + B); quadratic returns B.
        let b = gain as f64 * 1e-3;
        assert!((p.cents - 600. * (1. + b).log2()).abs() < 1e-6 * p.cents);
        assert!((p.quadratic - b).abs() < 1e-6 * b);
        // Amplitude and distance terms of the empty branch play no part.
        let mut other = stored_input();
        other.amplitude = 0.;
        other.distance_scale = 0.;
        assert_eq!(with_stored_curve_scalar(&other, &|_| Some(-3.0)).unwrap().cents, p.cents);
    }
    #[test]
    fn stored_curve_caps_at_two_octaves() {
        let p = with_stored_curve_scalar(&stored_input(), &|_| Some(2.0)).unwrap();
        assert_eq!(p.cents, 2400.);
        assert!(with_stored_curve_scalar(&stored_input(), &|_| None).is_err());
    }
}
