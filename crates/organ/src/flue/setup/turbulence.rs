//! The slow turbulence bank: 16 rotating phasors spread between two
//! frequencies, weighted by the stop's spectrum, summed every `period`
//! samples into the wind modulation (the trial's `TurbulenceBank::configure`
//! and its phase draw).

use super::curve::{self, CurveReadError};
use crate::flue::TurbulenceBank;
use dsp::math::cosf_alone;
use dsp::rng::Xorshift128;
use library::Curve;

/// The bank's oscillators sit at low + 0.0023094688·m·(high − low) for these m.
const SPREAD: [f32; 16] =
    [0.0, 1.0, 3.0, 5.0, 7.0, 13.0, 19.0, 47.0, 79.0, 109.0, 193.0, 197.0, 281.0, 359.0, 383.0, 443.0];

/// The state every generator of a voice starts from, the same for every
/// pipe (the voice's constructor): the turbulence phases', the attack
/// noise's and the transient arming's.
pub const GENERATOR_SEED: [u32; 4] = [988_399, 2_124_868_604, 1_239_511_685, 2_109_765_850];

/// sin and cos of a phase by range reduction and two short polynomials
/// (reduction by π/4 in three parts, then the sine and cosine series on the
/// remainder). Historical note: this is the routine the trial inlines for
/// the phase draw. `phase.sin_cos()` differs in the last bits, and the oracle
/// pipe tests (organ/tests/oracle_pipe) amplify that to about 3e-4 of a block's
/// output, so the polynomial stays until the audibility check says it can go.
pub fn sincos_ps(x: f32) -> (f32, f32) {
    let a = x.abs();
    let j = (a * 1.2732395f32) as u32;
    let j1 = (j.wrapping_add(1)) & !1;
    let y = j1 as f32;
    let r = ((a + y * -0.78515625) + y * -2.4187564849853516e-4) + y * -3.7748949774459411e-8;
    let z = r * r;
    let mut c = z * 2.443315711809948e-5;
    c += -1.388731625493765e-3;
    c *= z;
    c += 4.166664568298827e-2;
    c *= z;
    c *= z;
    c -= z * 0.5;
    c += 1.0;
    let mut s = z * -1.9515295891e-4;
    s += 8.3321608736e-3;
    s *= z;
    s += -1.6666654611e-1;
    s *= z;
    s *= r;
    s += r;
    let swap = j1 & 2 != 0;
    let (ys, yc) = if swap { (c, s) } else { (s, c) };
    let sin_negative = (x < 0.0) != (j1 & 4 != 0);
    let cos_negative = j1.wrapping_sub(2) & 4 == 0;
    (if sin_negative { -ys } else { ys }, if cos_negative { -yc } else { yc })
}

/// A configured bank, its phases drawn from `generator` (which advances).
/// `low_hz`, `high_hz` and `spectrum` are the stop's, `rate` the internal
/// sample rate, `period` the samples between sums.
pub fn configure(
    low_hz: f32,
    high_hz: f32,
    spectrum: &Curve,
    rate: f32,
    period: u32,
    generator: Xorshift128,
) -> Result<TurbulenceBank, CurveReadError> {
    let span = high_hz - low_hz;
    let frequencies: Vec<f32> = SPREAD.iter().map(|&m| 0.0023094688f32.mul_add(m * span, low_hz)).collect();
    let mut weights = Vec::with_capacity(16);
    for &f in &frequencies {
        weights.push(curve::held(spectrum, f)?);
    }
    let mut sum = 0.0f32;
    for &w in &weights {
        sum += w;
    }
    let inverse = 1.0 / sum;
    for w in &mut weights {
        *w *= inverse;
    }
    let update_rate = rate / period as f32;
    let step = 1.0 / update_rate;
    let mut cos = Vec::with_capacity(16);
    let mut sin = Vec::with_capacity(16);
    for &f in &frequencies {
        let omega = ((step * f) as f64 * std::f64::consts::TAU) as f32;
        cos.push(cosf_alone(omega));
        sin.push(omega.sin());
    }
    let mut bank = TurbulenceBank {
        weights,
        cos,
        sin,
        real: vec![0.0; 16],
        imaginary: vec![0.0; 16],
        period,
        count: period,
        value: 0.0,
        slope: 0.0,
        phase_generator: generator,
    };
    bank.draw_phases();
    Ok(bank)
}

impl TurbulenceBank {
    /// New random phases (four draws per group of four oscillators), the
    /// sum Σ w·im of them, and one rotation.
    pub fn draw_phases(&mut self) {
        let n = self.cos.len();
        for k in 0..n {
            let draw = self.phase_generator.draw();
            let phase = ((draw as f64 * (1.0 / 4_294_967_296.0)) * std::f64::consts::TAU) as f32;
            let (s, c) = sincos_ps(phase);
            self.real[k] = c;
            self.imaginary[k] = s;
        }
        self.value = self.sum_and_rotate();
        self.slope = 0.0;
    }
}
