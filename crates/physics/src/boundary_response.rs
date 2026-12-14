//! The boundary response of one mode array: a bounded gain
//! (frequency tilt, offset and resonances) times a unit phase term, as a
//! complex number. It uses the std transcendentals throughout (`log2`, `exp`,
//! `tan`, `ln`, `powf`, and one double `sin_cos` of the phase).
use dsp::numeric::complex::Complex64;

/// The log substituted for ln c when c is 0, the trial's value. ln 0.01 is -4.605170185988091:
/// this literal is 2.2e-8 below it, and is kept so the bits match.
const LN_HUNDREDTH_APPROX: f64 = -4.605_170_208_339_834;

#[derive(Debug)]
pub struct Model<'a> {
    pub amplitude: f32,
    /// Lower bound for the reference used by frequency tilt.
    pub minimum_reference: f32,
    /// Tilt in dB per octave above the reference.
    pub slope: f32,
    pub resonance_positions: &'a [f32],
    pub resonance_gains: &'a [f32],
    /// Weight of the phase attenuation, in [0, 1].
    pub blend: f32,
}
#[derive(Debug)]
pub struct Input {
    pub fundamental: f32,
    /// Prepared reference frequency, distinct from the fundamental.
    pub reference: f32,
    pub frequency: f32,
    pub offset_db: f32,
    /// Already evaluated model phase curve at the candidate frequency.
    pub phase_degrees: f32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("invalid input")]
    InvalidInput,
    #[error("blend not translated")]
    UnsupportedBlend,
    #[error("argument outside the math domain")]
    UnsupportedMathDomain,
    #[error("source amplitude assertion")]
    SourceAmplitudeAssertion,
}

/// For any blend in [0, 1] and any finite phase φ (the phase curve at the
/// frequency, degrees). With t = tan φ the phase
/// attenuation is c = 1/√(fma(t, t, 1)) (= |cos φ|), e = exp(fma(ln c,
/// blend, (1 − blend)·0)); at c = 0, ln c is ln 0.01 and e is multiplied by
/// (f32)pow(1 − blend, 0.25), floored at the f32 1e-20. The result is
/// (cos φ, sin φ)·(g·e) with g the bounded gain.
///
/// # Errors
///
/// [`Error::UnsupportedBlend`] for a blend outside 0 to 1 (or NaN). [`Error::InvalidInput`] for
/// a model or input number that is not finite, a reference or frequency that is not above 0, or
/// resonance positions and gains of different lengths. [`Error::SourceAmplitudeAssertion`] for
/// an amplitude of 1e-20 or less. [`Error::UnsupportedMathDomain`] when the phase gives no
/// attenuation.
pub fn respond(model: &Model<'_>, input: &Input) -> Result<Complex64, Error> {
    if !(0.0..=1.0).contains(&model.blend) {
        return Err(Error::UnsupportedBlend);
    }
    let bounded_gain = magnitude(model, input)?;
    let phase = (input.phase_degrees / 180.0) as f64 * std::f64::consts::PI;

    let (sin, cos) = (phase.sin(), phase.cos());
    let tangent = phase.tan();
    let c = 1.0 / tangent.mul_add(tangent, 1.0).sqrt();
    let rest = (1.0f32 - model.blend) as f64;
    let quarter = rest.powf(0.25);
    if !(c >= 0.0) {
        return Err(Error::UnsupportedMathDomain);
    }
    let log_c = if c == 0.0 { LN_HUNDREDTH_APPROX } else { c.ln() };
    let mut attenuation = (log_c * model.blend as f64).exp();
    if c == 0.0 {
        attenuation *= quarter as f32 as f64;
        let floor = 1e-20f32 as f64;
        if attenuation.abs() < floor {
            attenuation = floor;
        }
    }
    let m = bounded_gain * attenuation;
    Ok(Complex64 { re: cos * m, im: sin * m })
}

/// The bounded gain before the phase term.
fn magnitude(model: &Model<'_>, input: &Input) -> Result<f64, Error> {
    if !model.amplitude.is_finite()
        || !model.minimum_reference.is_finite()
        || !model.slope.is_finite()
        || !input.fundamental.is_finite()
        || !input.reference.is_finite()
        || !input.frequency.is_finite()
        || !input.offset_db.is_finite()
        || !input.phase_degrees.is_finite()
        || input.reference <= 0.0
        || input.frequency <= 0.0
        || model.resonance_positions.len() != model.resonance_gains.len()
        || model.resonance_positions.iter().chain(model.resonance_gains).any(|v| !v.is_finite())
    {
        return Err(Error::InvalidInput);
    }
    // The amplitude must exceed 1e-20.
    if (model.amplitude as f64) <= 1e-20 {
        return Err(Error::SourceAmplitudeAssertion);
    }
    let reference = if input.reference > model.minimum_reference { input.reference } else { model.minimum_reference };
    // Tilt −slope·log2(f/reference) dB, capped to [−200, 0].
    let log = (input.frequency / reference).log2();
    let tilt = -(model.slope * log);
    let negative = if tilt < 0.0 { tilt } else { 0.0 } as f64;
    let bounded = if negative > -200.0 { negative } else { -200.0 };
    let ln10 = std::f64::consts::LN_10;
    let exponent = ((bounded + input.offset_db as f64) / 10.0) * ln10;
    let mut gain = exponent.exp() * model.amplitude as f64;
    if gain <= 1e-40 || !gain.is_finite() {
        return Err(Error::SourceAmplitudeAssertion);
    }
    let mut fundamental = input.fundamental;
    if let Some(minimum) = model.resonance_positions.iter().copied().reduce(f32::min)
        && minimum >= 50.0
    {
        fundamental = 1.0;
    }
    let threshold = input.reference as f64 * 2.5;
    for (&position, &amplitude) in model.resonance_positions.iter().zip(model.resonance_gains) {
        let center = (fundamental * position) as f64;
        if threshold < center {
            let distance = (input.frequency as f64 - center) / input.reference as f64;
            let square = distance * distance;
            let shape = if square >= 100.0 { 0.0 } else { (-square).exp() };
            let exponent = ((shape * amplitude as f64) / 10.0) * ln10;
            gain *= exponent.exp();
        }
    }
    Ok(if gain < 1.0 {
        1.0
    } else if gain > 1e12 {
        1e12
    } else {
        gain
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input() -> Input {
        Input { fundamental: 440., reference: 440., frequency: 880., offset_db: 0., phase_degrees: 0. }
    }
    fn model() -> Model<'static> {
        Model {
            amplitude: 100.,
            minimum_reference: 200.,
            slope: 0.,
            resonance_positions: &[],
            resonance_gains: &[],
            blend: 0.,
        }
    }

    #[test]
    fn zero_phase_keeps_the_gain_and_power_of_two_tilt() {
        let m = model();
        let mut i = input();
        assert_eq!(respond(&m, &i).unwrap(), Complex64 { re: 100., im: 0. });
        i.phase_degrees = -0.;
        assert_eq!(respond(&m, &i).unwrap().im.to_bits(), (-0.0f64).to_bits());
        let mut m = model();
        m.slope = 10.;
        let value = respond(&m, &input()).unwrap();
        assert!((value.re - 10.).abs() < 1e-14);
    }
    #[test]
    fn absolute_resonance_positions_and_gain_clamp_follow_source_branches() {
        let mut m = model();
        let mut i = input();
        i.frequency = 1000.;
        i.reference = 300.;
        m.resonance_positions = &[1000.];
        m.resonance_gains = &[10.];
        let value = respond(&m, &i).unwrap();
        assert!((value.re - 1000.).abs() < 1e-10);
        m.amplitude = 1e20;
        assert_eq!(respond(&m, &i).unwrap().re, 1e12);
        m.amplitude = 1e-21;
        assert_eq!(respond(&m, &i), Err(Error::SourceAmplitudeAssertion));
    }
    #[test]
    fn the_phase_rotates_and_the_blend_attenuates_by_cos() {
        let m = model();
        let mut i = input();
        let mut blended = model();
        blended.blend = 1.0;
        for degrees in [-54f32, -45., -15., 30., 44.76] {
            i.phase_degrees = degrees;
            let phi = (degrees / 180.) as f64 * std::f64::consts::PI;
            let z = respond(&blended, &i).unwrap();
            assert!((z.re.hypot(z.im) - 100. * phi.cos()).abs() < 1e-9, "{degrees}");
            assert!((z.im.atan2(z.re) - phi).abs() < 1e-12);
            let z = respond(&m, &i).unwrap();
            assert!((z.re.hypot(z.im) - 100.).abs() < 1e-9);
        }
        i.phase_degrees = 90.;
        let z = respond(&blended, &i).unwrap();
        assert!(z.re.hypot(z.im) < 1e-8);
        blended.blend = 1.5;
        assert_eq!(respond(&blended, &i), Err(Error::UnsupportedBlend));
    }
}
