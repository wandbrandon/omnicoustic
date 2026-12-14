//! Compressor with a soft knee. Reset sets the gain to 1.
//!
//! This is a feedback design: the level is measured on the *output* after
//! the gain is applied, then used for the next sample.
//!
//! Parameters: `[1]` mix, `[2]` ratio, `[3]` make-up dB, `[4]` threshold dB,
//! `[5]` attack ms, `[6]` release ms.
//! Coefficients: `clamp(ln(10) / (t * fs), 0, 1)` in double. The meter
//! coefficient uses t = 20 ms.

use crate::{AudioEffect, EffectKind, EffectSetup, ProcessContext, param};
use dsp::math::{db_to_gain, gain_to_db};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Data {
    channels: usize,
    attack: f32,
    release: f32,
    mix: f32,
    makeup: f32,
    meter: f32,
    threshold: f32,
    ratio: f32,
    slope: f32,
}

pub(crate) struct Compressor2Effect {
    data: Data,
    gain: f32,
    level_peak: f32,
    level_db_half: f32,
    meters: [f32; 4],
}

/// `ln(10) / t` in double, above 1 to 1 and below 0 to 0.
fn coef(t: f32) -> f32 {
    let v = std::f64::consts::LN_10 / t as f64;
    let v = if v > 1.0 { 1.0 } else { v };
    (if v < 0.0 { 0.0 } else { v }) as f32
}

impl Compressor2Effect {
    pub(crate) fn new(setup: &EffectSetup, p: &[f32]) -> Self {
        Self { data: Self::data(setup, p), gain: 1.0, level_peak: 0.0, level_db_half: 0.0, meters: [-100.0; 4] }
    }

    fn data(setup: &EffectSetup, p: &[f32]) -> Data {
        let fs = setup.sample_rate;
        let ratio = param(p, 2);
        let ms = 0.001_f32; // 0.001
        Data {
            channels: setup.channels,
            mix: param(p, 1),
            threshold: param(p, 4),
            ratio,
            slope: -(ratio + -1.0),
            makeup: db_to_gain(param(p, 3)),
            attack: coef((param(p, 5) * ms) * fs),
            release: coef((param(p, 6) * ms) * fs),
            meter: coef(fs * 0.02),
        }
    }

    /// The soft-knee gain computer: the knee is fixed at 6 dB, `x =
    /// max(level - thr, 0) / 6`, then `x^2/2` below 1 and `x - 1/2` above
    /// (in double). Returns the linear target gain.
    pub(crate) fn target_gain(&self, level_db: f32) -> f32 {
        let over = level_db - self.data.threshold;
        let x = if over < 0.0 { 0.0 } else { over } / 6.0;
        let xd = x as f64;
        let d = if x < 1.0 { xd * 0.5 * xd } else { xd + -0.5 };
        db_to_gain(self.data.slope * ((d as f32) * 6.0))
    }
}

impl AudioEffect for Compressor2Effect {
    fn kind(&self) -> EffectKind {
        EffectKind::Compressor2
    }

    fn prepare(&mut self, setup: &EffectSetup, p: &[f32]) {
        self.data = Self::data(setup, p);
    }

    fn process(&mut self, buf: &mut [Vec<f32>], _: &ProcessContext) {
        let nch = buf.len();
        assert_eq!(nch, self.data.channels, "compressor2: channel count");
        if nch == 0 {
            return;
        }
        let d = self.data;
        let frames = buf[0].len();
        for i in 0..frames {
            let target = self.target_gain(self.level_db_half);
            let c = if self.gain <= target { d.release } else { d.attack };
            self.gain = target.mul_add(c, self.gain * (1.0 - c));
            let m = d.mix.mul_add(d.makeup * self.gain, 1.0 - d.mix);
            let mut ms = 1.0e-5f32;
            for ch in buf.iter_mut() {
                ch[i] *= m;
            }
            for ch in buf.iter() {
                ms = ch[i].mul_add(ch[i], ms);
            }
            let ms = ms / nch as f32;
            self.level_db_half = if ms == 0.0 { -500.0 } else { gain_to_db(ms) * 0.5 };
            let r = ms.sqrt();
            self.level_peak =
                if r <= self.level_peak { r.mul_add(d.meter, self.level_peak * (1.0 - d.meter)) } else { r };
        }
        self.meters[0] = self.level_peak;
        self.meters[1] = self.gain;
    }

    fn reset(&mut self) {
        self.gain = 1.0;
    }

    fn meters(&self) -> [f32; 4] {
        self.meters
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn compresses_and_stays_finite() {
        let mut c = Compressor2Effect::new(&EffectSetup::new(48000.0, 2), &[0.0, 1.0, 4.0, 0.0, -24.0, 2.0, 100.0]);
        let mut b = sine(2, 48000, 220.0, 48000.0, 1.0);
        c.process(&mut b, &ProcessContext::default());
        assert!(all_finite(&b));
        assert!(rms(&b[0][24000..]) < 0.5);
        assert!(c.gain < 1.0 && c.gain > 0.0);
    }

    #[test]
    fn below_threshold_is_unity() {
        let mut c = Compressor2Effect::new(&EffectSetup::new(48000.0, 1), &[0.0, 1.0, 4.0, 0.0, 0.0, 2.0, 100.0]);
        let mut b = sine(1, 4800, 220.0, 48000.0, 0.1);
        let r = b.clone();
        c.process(&mut b, &ProcessContext::default());
        assert_eq!(b, r);
    }

    #[test]
    fn extreme_parameters_are_finite() {
        let mut c = Compressor2Effect::new(&EffectSetup::new(96000.0, 2), &[0.0, 1.0, 100.0, 40.0, -96.0, 0.0, 0.0]);
        let mut b = sine(2, 9600, 50.0, 96000.0, 10.0);
        c.process(&mut b, &ProcessContext::default());
        assert!(all_finite(&b));
    }
}
