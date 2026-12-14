//! Fuzz effect.
//!
//! Parameters: `[1]` mix, `[2]` output level in dB, `[3]` drive.
//!
//! The drive maps piecewise to a pre-gain:
//! `g = d<5 ? 2d : d<10 ? 10+3.6(d-5) : 28+7(d-10)`, then
//! `pre = 10^((g-10)/20)`, and `post = 10^((max(-(d-12)*5/6, 6) + level)/20)`.
//!
//! Path: `x*pre`, then 4x oversampling, then the asymmetric square-law clip
//! `min(max(x+0.123,0)^2 * 3.9989 - 0.0605, 0.057)`, then decimation,
//! `*post`, then a fixed 5-band EQ (with the block cascade), then a mix
//! with the dry input.

use crate::eq::{BandKind, BandSpec, EqSpec, ParametricEq};
use crate::{AudioEffect, EffectKind, EffectSetup, ProcessContext, param};
use dsp::math::db_to_gain;
use dsp::resample::oversampler::OversamplerX4;
use dsp::signal::ramp::Linear;
use dsp::signal::ramped::{mix_in, mul};

/// The fixed tone EQ as `{type, Hz, dB, Q}`.
pub(crate) const FUZZ_EQ: [BandSpec; 5] = [
    BandSpec::new(BandKind::HighPass, 100.0, 0.0, 0.63_f32),
    BandSpec::new(BandKind::Peak, 212.0, 2.0, 1.72_f32),
    BandSpec::new(BandKind::Peak, 1200.0, -1.2_f32, 5.0),
    BandSpec::new(BandKind::Peak, 2100.0, -1.2_f32, 2.3_f32),
    BandSpec::new(BandKind::LowPass, 12000.0, 4.1_f32, 0.358_f32),
];

/// The clipping curve: `fma(v², 3.9989421, −0.0605)` with `v = max(x +
/// 0.123, 0)`, then `fminnm` with 0.057.
#[inline]
pub(crate) fn clip(x: f32) -> f32 {
    let v = x + 0.123_f32;
    let v = if 0.0 <= v { v } else { 0.0 };
    let y = (v * v).mul_add(3.9989421_f32, -0.0605_f32);
    y.min(0.057_f32)
}

struct Data {
    channels: usize,
    fs: f32,
    mix: f32,
    pre: f32,
    post: f32,
    eq: ParametricEq,
}

pub(crate) struct FuzzEffect {
    data: Data,
    dry_s: Linear,
    wet_s: Linear,
    pre_s: Linear,
    post_s: Linear,
    os: OversamplerX4,
    meter: [f32; 2],
    /// The block's input, for the dry mix.
    dry: crate::kept::Kept,
    /// One channel at four times the rate.
    up: Vec<f32>,
}

impl FuzzEffect {
    /// Installed with no previous Data: the gains jump.
    pub(crate) fn new(setup: &EffectSetup, p: &[f32]) -> Self {
        let mut f = Self {
            data: Self::data(setup, p),
            dry_s: Linear::default(),
            wet_s: Linear::default(),
            pre_s: Linear::default(),
            post_s: Linear::default(),
            os: OversamplerX4::new(setup.channels),
            meter: [0.0; 2],
            dry: crate::kept::Kept::new(setup.channels, setup.block_size),
            up: Vec::with_capacity(4 * setup.block_size),
        };
        f.install(0.0);
        f
    }

    /// A fresh Data from the slot's parameters, with a fresh EQ.
    fn data(setup: &EffectSetup, p: &[f32]) -> Data {
        let fs = setup.sample_rate;
        let (pre, post) = Self::drive_to_gains(param(p, 3), param(p, 2));
        let mut eq = ParametricEq::with_form(fs, 0, crate::eq::Form::Blocks);
        let spec = EqSpec { master_gain: 1.0, bands: FUZZ_EQ.to_vec(), zero_gain_without_gain_control: false };
        eq.configure(fs, setup.channels, &spec, crate::eq::Ramp::Jump);
        Data { channels: setup.channels, fs, mix: param(p, 1), pre, post, eq }
    }

    /// The gain ramps toward the Data's over `n` samples.
    fn install(&mut self, n: f32) {
        let d = &self.data;
        self.pre_s.set(d.pre, n);
        self.dry_s.set(1.0 - d.mix, n);
        self.wet_s.set(d.mix, n);
        self.post_s.set(d.post, n);
    }

    /// The pre- and post-gains for a drive and an output level in dB.
    pub(crate) fn drive_to_gains(drive: f32, level_db: f32) -> (f32, f32) {
        let g = if 5.0 <= drive || drive.is_nan() {
            if 10.0 <= drive || drive.is_nan() {
                (drive + -10.0).mul_add(7.0, 28.0)
            } else {
                ((drive + -5.0) / 5.0).mul_add(18.0, 10.0)
            }
        } else {
            (drive / 5.0).mul_add(10.0, 0.0)
        };
        let p = ((drive + -12.0) / 6.0).mul_add(-5.0, 0.0).max(6.0);
        (db_to_gain(g + -10.0), db_to_gain(p + level_db))
    }
}

impl AudioEffect for FuzzEffect {
    fn kind(&self) -> EffectKind {
        EffectKind::Fuzz
    }

    /// The oversampler is rebuilt for a new channel count. Gains ramp over
    /// 0.1 s when replacing, and the EQ takes over the old one's state.
    fn prepare(&mut self, setup: &EffectSetup, p: &[f32]) {
        let mut d = Self::data(setup, p);
        if self.os.channels() != setup.channels {
            self.os = OversamplerX4::new(setup.channels);
        }
        let n = (d.fs as f64 * 0.1) as i32 as f32;
        d.eq.transfer_from(&mut self.data.eq, crate::eq::Ramp::Jump);
        self.data = d;
        self.install(n);
    }

    fn process(&mut self, buf: &mut [Vec<f32>], _: &ProcessContext) {
        let d = &mut self.data;
        assert_eq!(buf.len(), d.channels, "fuzz: channel count");
        self.dry.copy(buf);
        let dry = &self.dry.0;
        mul(buf, &mut self.pre_s);
        let frames = buf.first().map_or(0, std::vec::Vec::len);
        let up = &mut self.up;
        up.clear();
        up.resize(frames * 4, 0.0);
        for (ch, c) in buf.iter_mut().enumerate() {
            self.os.upsample(ch, c, up);
            for v in up.iter_mut() {
                *v = clip(*v);
            }
            self.os.downsample(ch, up, c);
        }
        mul(buf, &mut self.post_s);
        for (ch, c) in buf.iter_mut().enumerate() {
            d.eq.process_channel(ch, c);
        }
        mul(buf, &mut self.wet_s);
        mix_in(buf, dry, &mut self.dry_s);
        let (mut mn, mut mx) = (0.0f32, 0.0f32);
        for c in buf.iter() {
            if let Some(&first) = c.first() {
                let (cmin, cmax) =
                    c.iter().fold((first, first), |(a, b), &v| (if v < a { v } else { a }, if v > b { v } else { b }));
                if cmin <= mn {
                    mn = cmin;
                }
                if mx <= cmax {
                    mx = cmax;
                }
            }
        }
        self.meter = [mn, mx];
    }

    fn reset(&mut self) {
        self.post_s.snap();
        self.pre_s.snap();
        self.wet_s.snap();
        self.dry_s.snap();
        self.os.reset();
        self.data.eq.reset();
    }

    fn meters(&self) -> [f32; 4] {
        [self.meter[0], self.meter[1], -100.0, -100.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn clip_curve_shape() {
        assert!(clip(0.0).abs() < 1e-6);
        assert_eq!(clip(-1.0), -0.0605_f32);
        assert_eq!(clip(1.0), 0.057_f32);
        let mut prev = clip(-0.2);
        for i in 0..100 {
            let v = clip(-0.2 + i as f32 * 0.004);
            assert!(v >= prev - 1e-7);
            prev = v;
        }
    }

    #[test]
    fn gain_mapping_matches_assembly() {
        let (pre, post) = FuzzEffect::drive_to_gains(5.0, 0.0);
        assert!((pre - 1.0).abs() < 1e-6);
        assert!((20.0 * post.log10() - 6.0).abs() < 1e-4);
        let (pre, post) = FuzzEffect::drive_to_gains(0.0, -3.0);
        assert!((20.0 * pre.log10() + 10.0).abs() < 1e-4);
        assert!((20.0 * post.log10() - 7.0).abs() < 1e-4);
    }

    #[test]
    fn dry_mix_is_transparent_and_wet_is_bounded() {
        let mut f = FuzzEffect::new(&EffectSetup::new(48000.0, 2), &[0.0, 0.0, 0.0, 8.0]);
        let mut b = sine(2, 2048, 300.0, 48000.0, 0.5);
        let r = b.clone();
        f.process(&mut b, &ProcessContext::default());
        for (x, y) in b[0].iter().zip(&r[0]) {
            assert!((x - y).abs() < 1e-6);
        }
        let mut f = FuzzEffect::new(&EffectSetup::new(48000.0, 2), &[0.0, 1.0, 0.0, 15.0]);
        let mut b = sine(2, 9600, 300.0, 48000.0, 1.0);
        f.process(&mut b, &ProcessContext::default());
        assert!(all_finite(&b));
        assert!(peak(&b) < 2.0);
        assert!(rms(&b[0][4800..]) > 1e-3);
    }
}
