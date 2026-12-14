//! Parametric equalizer effect: a five-band EQ; a new EQ takes over the old one's state and ramps to its
//! values. Smoothing time is 1/70 s.
//!
//! Parameters for band `i` (0-based): `[4i+1]` frequency in Hz (clamped to
//! `0..fs*0.95/2`), `[4i+2]` gain in dB, `[4i+3]` Q, `[4i+4]` kind
//! (rounded half away; see [`crate::eq::BandKind`]), `[21+i]` band enable.
//! Kinds without a gain control have their gain forced to 0 dB.

use crate::eq::{BandKind, BandSpec, EqSpec, ParametricEq};
use crate::{AudioEffect, EffectKind, EffectSetup, ProcessContext, param};

/// The effect's band count.
const BANDS: usize = 5;

pub(crate) struct ParametricEqualizerEffect {
    eq: ParametricEq,
}

impl ParametricEqualizerEffect {
    pub(crate) fn new(setup: &EffectSetup, p: &[f32]) -> Self {
        Self { eq: Self::eq(setup, p) }
    }

    /// The band list for parameters `p`.
    pub(crate) fn spec(fs: f32, p: &[f32]) -> EqSpec {
        let lim = (fs * 0.95) * 0.5;
        let bands = (0..BANDS)
            .filter(|i| param(p, 21 + i) != 0.0)
            .map(|i| {
                let f = param(p, 4 * i + 1);
                let f = if f < 0.0 { 0.0 } else { f };
                let f = if f < lim { f } else { lim };
                BandSpec {
                    kind: BandKind::from_code(param(p, 4 * i + 4).round() as i32),
                    freq_hz: f,
                    gain_db: param(p, 4 * i + 2),
                    q: param(p, 4 * i + 3),
                    enabled: true,
                }
            })
            .collect();
        EqSpec { master_gain: 1.0, bands, zero_gain_without_gain_control: true }
    }

    /// A fresh EQ for parameters `p`.
    fn eq(setup: &EffectSetup, p: &[f32]) -> ParametricEq {
        let mut eq = ParametricEq::with_form(setup.sample_rate, 0, crate::eq::Form::Blocks);
        eq.configure(setup.sample_rate, setup.channels, &Self::spec(setup.sample_rate, p), crate::eq::Ramp::Jump);
        eq
    }

    /// [`AudioEffect::prepare`]; returns whether the old EQ could not hand
    /// its state over.
    fn prepare_eq(&mut self, setup: &EffectSetup, p: &[f32]) -> bool {
        let mut eq = Self::eq(setup, p);
        let refused = !eq.transfer_from(&mut self.eq, crate::eq::Ramp::Smooth);
        self.eq = eq;
        refused
    }
}

impl AudioEffect for ParametricEqualizerEffect {
    fn kind(&self) -> EffectKind {
        EffectKind::ParametricEq
    }

    fn prepare(&mut self, setup: &EffectSetup, p: &[f32]) {
        self.prepare_eq(setup, p);
    }

    /// The channel count must match; any block length.
    fn process(&mut self, buf: &mut [Vec<f32>], _: &ProcessContext) {
        assert_eq!(buf.len(), self.eq.channels(), "pequalizer: channel count");
        self.eq.process(buf);
    }

    fn reset(&mut self) {
        self.eq.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    fn params(bands: &[(f32, f32, f32, f32, bool)]) -> Vec<f32> {
        let mut p = vec![0.0f32; 26];
        for (i, b) in bands.iter().enumerate() {
            p[4 * i + 1] = b.0;
            p[4 * i + 2] = b.1;
            p[4 * i + 3] = b.2;
            p[4 * i + 4] = b.3;
            p[21 + i] = if b.4 { 1.0 } else { 0.0 };
        }
        p
    }

    #[test]
    fn all_disabled_is_identity() {
        let mut e =
            ParametricEqualizerEffect::new(&EffectSetup::new(48000.0, 2), &params(&[(1000.0, 12.0, 1.0, 1.0, false)]));
        let mut b = sine(2, 1024, 1000.0, 48000.0, 0.5);
        let r = b.clone();
        e.process(&mut b, &ProcessContext::default());
        assert_eq!(b, r);
    }

    #[test]
    fn peak_band_boosts() {
        let mut e =
            ParametricEqualizerEffect::new(&EffectSetup::new(48000.0, 2), &params(&[(1000.0, 12.0, 1.0, 1.0, true)]));
        let mut b = sine(2, 48000, 1000.0, 48000.0, 0.1);
        e.process(&mut b, &ProcessContext::default());
        let g = 20.0 * (rms(&b[0][24000..]) / (0.1 / 2f32.sqrt())).log10();
        assert!((g - 12.0).abs() < 0.2, "{g}");
    }

    /// A host block of 99 frames reaches the effect as 64 + 35; the
    /// pieces play what one block of the same frames plays.
    #[test]
    fn pieces_of_any_length_play() {
        let setup = EffectSetup::new(48000.0, 2);
        let p = params(&[(1000.0, 12.0, 1.0, 1.0, true), (6000.0, -6.0, 0.7, 4.0, true)]);
        let (mut whole, mut cut) =
            (ParametricEqualizerEffect::new(&setup, &p), ParametricEqualizerEffect::new(&setup, &p));
        let input = sine(2, 990, 1000.0, 48000.0, 0.3);
        // The first 128 frames let the bands settle in both.
        let mut a = input.clone();
        whole.process(&mut a, &ProcessContext::default());
        let mut b: Vec<Vec<f32>> = vec![Vec::new(); 2];
        let mut pos = 0;
        while pos < 990 {
            for len in [64, 35] {
                let mut piece: Vec<Vec<f32>> = input.iter().map(|c| c[pos..pos + len].to_vec()).collect();
                cut.process(&mut piece, &ProcessContext::default());
                b.iter_mut().zip(&piece).for_each(|(o, c)| o.extend_from_slice(c));
                pos += len;
            }
        }
        let gap = a
            .iter()
            .zip(&b)
            .flat_map(|(x, y)| x[128..].iter().zip(&y[128..]))
            .map(|(x, y)| (x - y).abs())
            .fold(0.0f32, f32::max);
        assert!(gap < 1e-5, "{gap}");
    }

    #[test]
    fn lowpass_kind_ignores_gain_and_clamps_frequency() {
        let s = ParametricEqualizerEffect::spec(48000.0, &params(&[(1e9, 30.0, 0.7, 4.0, true)]));
        assert_eq!(s.bands[0].gain_db, 30.0);
        assert!(s.zero_gain_without_gain_control);
        assert_eq!(s.bands[0].freq_hz, 48000.0 * 0.95 * 0.5);
    }
}
