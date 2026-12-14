//! Clavinet equalizer: one of 16 presets (index −1 means no EQ), rebuilt
//! when the preset, the channel count or the rate changes. It builds a
//! parametric EQ from the preset (master gain 1, smoothing 1/70 s) plus one
//! anti-click channel per output.
//!
//! Each preset is three `{freq Hz, gain dB, Q, kind}` bands: a low shelf, a
//! peak and a high shelf. The table holds the 16 pickup/tone combinations
//! of the Clavinet models.

use crate::chain::AntiClick;
use crate::eq::{BandKind, BandSpec, EqSpec, ParametricEq};

/// The preset table.
pub const CLAVINET_PRESETS: [[[f32; 4]; 3]; 16] = [
    [[400.0, -30.0, 0.5, 2.0], [1600.0, -30.0, 0.17, 1.0], [6000.0, -30.0, 0.5, 3.0]],
    [[100.0, 0.0, 0.6, 2.0], [6000.0, -6.0, 0.36, 1.0], [2400.0, -24.0, 0.2, 3.0]],
    [[100.0, -4.0, 0.5, 2.0], [600.0, 0.0, 0.17, 1.0], [6000.0, -12.0, 0.5, 3.0]],
    [[100.0, 0.0, 0.5, 2.0], [400.0, -1.0, 0.17, 1.0], [4000.0, -18.0, 0.5, 3.0]],
    [[200.0, -8.0, 0.5, 2.0], [1200.0, 0.0, 0.17, 1.0], [6000.0, -6.0, 0.5, 3.0]],
    [[100.0, -2.0, 0.5, 2.0], [600.0, 0.0, 0.17, 1.0], [4000.0, -12.0, 0.5, 3.0]],
    [[150.0, -6.0, 0.5, 2.0], [900.0, 0.0, 0.17, 1.0], [6000.0, -9.0, 0.5, 3.0]],
    [[600.0, 0.0, 0.5, 2.0], [2000.0, 0.0, 0.3, 1.0], [6000.0, -5.0, 0.5, 3.0]],
    [[600.0, -8.0, 0.5, 2.0], [2000.0, 0.0, 0.3, 1.0], [6000.0, 8.0, 0.5, 3.0]],
    [[100.0, -2.0, 0.5, 2.0], [600.0, 0.0, 0.17, 1.0], [5000.0, -3.0, 0.5, 3.0]],
    [[150.0, -6.0, 0.5, 2.0], [900.0, 0.0, 0.17, 1.0], [6000.0, -2.0, 0.5, 3.0]],
    [[100.0, 0.0, 0.5, 2.0], [1200.0, -5.0, 0.3, 1.0], [6000.0, -2.0, 0.5, 3.0]],
    [[400.0, -8.0, 0.5, 2.0], [1600.0, 0.0, 0.17, 1.0], [6000.0, 1.0, 0.5, 3.0]],
    [[100.0, -1.0, 0.5, 2.0], [600.0, -5.0, 0.3, 1.0], [6000.0, 1.0, 0.5, 3.0]],
    [[260.0, -9.0, 0.32433, 2.0], [500.0, 1.0, 0.4, 1.0], [6000.0, 0.0, 0.5, 3.0]],
    [[150.0, 0.0, 0.5, 2.0], [900.0, 0.0, 0.17, 1.0], [6000.0, 0.0, 0.5, 3.0]],
];

/// The EQ spec of a preset: the band kind must be an integer in 0..=16.
pub fn preset_spec(index: usize) -> Option<EqSpec> {
    let p = CLAVINET_PRESETS.get(index)?;
    let bands = p
        .iter()
        .map(|b| {
            let k = b[3];
            debug_assert!(k == k.floor() && (0.0..=16.0).contains(&k));
            BandSpec::new(BandKind::from_stored(k), b[0], b[1], b[2])
        })
        .collect();
    Some(EqSpec { master_gain: 1.0, bands, zero_gain_without_gain_control: false })
}

#[derive(Debug)]
pub struct ClavinetEqualizer {
    pub(crate) preset: Option<usize>,
    eq: ParametricEq,
    anti_click: Vec<AntiClick>,
}

impl ClavinetEqualizer {
    pub fn new(preset: Option<usize>, sample_rate: f32, channels: usize) -> Self {
        let mut eq = ParametricEq::with_form(sample_rate, channels, crate::eq::Form::Blocks);
        if let Some(spec) = preset.and_then(preset_spec) {
            eq.configure(sample_rate, channels, &spec, crate::eq::Ramp::Jump);
        }
        Self { preset, eq, anti_click: vec![AntiClick::new(sample_rate); channels] }
    }

    pub fn equalizer(&self) -> &ParametricEq {
        &self.eq
    }

    /// Clears the EQ's section histories and the anti-click.
    pub fn reset(&mut self) {
        self.eq.reset();
        self.anti_click.iter_mut().for_each(AntiClick::clear);
    }

    /// The EQ on every channel, then the anti-click.
    pub fn process(&mut self, buf: &mut [Vec<f32>]) {
        if self.preset.is_some() {
            self.eq.process(buf);
        }
        for (a, c) in self.anti_click.iter_mut().zip(buf.iter_mut()) {
            a.process(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::impulse;

    #[test]
    fn all_presets_valid_and_stable() {
        for i in 0..16 {
            let mut c = ClavinetEqualizer::new(Some(i), 44100.0, 2);
            // Denormal flushing happens at block starts, so run in host-sized
            // blocks.
            let mut b = impulse(2, 32768);
            for s in (0..32768).step_by(256) {
                let mut blk: Vec<Vec<f32>> = b.iter().map(|ch| ch[s..s + 256].to_vec()).collect();
                c.process(&mut blk);
                for (ch, o) in b.iter_mut().zip(blk) {
                    ch[s..s + 256].copy_from_slice(&o);
                }
            }
            // The original flushes section state only below 1e-20 at block
            // starts and relies on the host's FTZ/DAZ mode for the rest, so
            // subnormal tails are allowed here; non-finite values are not.
            assert!(b.iter().all(|c| c.iter().all(|v| v.is_finite())), "{i}");
            assert!(b[0][32767].abs() < 1e-5, "{i} {}", b[0][32767]);
        }
        assert!(preset_spec(16).is_none());
    }

    #[test]
    fn preset_0_cuts_everything_by_30_db() {
        let c = ClavinetEqualizer::new(Some(0), 44100.0, 1);
        let mut b = vec![vec![0.0f32; 64]];
        let mut c2 = ClavinetEqualizer::new(Some(0), 44100.0, 1);
        c2.process(&mut b);
        let _ = c;
        let m = 20.0 * c2.equalizer().magnitude(0, 1600.0).log10();
        assert!(m < -25.0, "{m}");
    }
}
