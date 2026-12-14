//! The room reverb. Kind 1 impulses are synthesised; see below.
//!
//! Structure:
//! * There are two engines, chosen by the model's reverb type. The legacy
//!   algorithmic reverb ("Old Algo. reverb") runs when its flag is set.
//!   Every other type convolves with an impulse response synthesised at
//!   runtime.
//! * The output passes through a single-band parametric EQ: kind 15
//!   (2nd-order Butterworth high-pass) at a frequency of at least 19.9 Hz.
//! * Two anti-click banks (in and out) run around the core.
//! * `builtin_reverbs.dat` holds the room definitions (parameters), not
//!   impulse data.
//!
//! Placement: the room reverb runs in place on the mic channels, at the
//! engine's internal rate, after the effect chain and before the final
//! mixer.
//!
//! The impulse synthesiser (kind 1, every built-in room the presets name)
//! is in [`crate::reverb_synth`]. Not translated: the legacy algorithmic
//! engine, the tapped-delay path, the anti-click banks (they act only once
//! armed) and the per-channel gain ramps the core switches to while a mix
//! change fades. [`RoomReverb`] convolves with the synthesised impulses in
//! the MTConvolver ([`crate::mtconvolver`], add off): the routes are
//! channel c on impulse c (the synthesis pairs channels across four
//! impulses only with a flag, clear for the built-in rooms checked).

use crate::Error;
use crate::eq::{BandKind, BandSpec, EqSpec, ParametricEq};
use crate::mtconvolver::{MtConvolver, Route};
use dsp::math::{db_to_gain, gain_to_db};
use library::{Boundary, Curve};
use threads::priority::Priority;

/// The reverb parameters as stored in the preset. They feed the impulse
/// synthesiser; how each one maps into the impulse is not recovered, so
/// only the high-pass and the switch reach [`RoomReverb`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReverbParams {
    pub(crate) switch: bool,
    pub(crate) duration_s: f32,
    pub(crate) mix_db: f32,
    pub(crate) room_dimensions_m: f32,
    pub(crate) pre_delay_s: f32,
    pub(crate) early_reflections_db: f32,
    pub(crate) tone: f32,
    pub(crate) highpass_hz: f32,
    pub(crate) envelope_db_per_s: f32,
    pub(crate) resampling: f32,
}

impl ReverbParams {
    /// The high-pass must be at least 19.9 Hz.
    ///
    /// # Errors
    ///
    /// [`Error::ReverbHighpass`] when the high-pass is below 19.9 Hz.
    pub fn check(&self) -> Result<(), Error> {
        if self.highpass_hz >= 19.9 { Ok(()) } else { Err(Error::ReverbHighpass(self.highpass_hz)) }
    }
}

/// The level correction (dB) against the reverb mix (dB), read with clamped
/// ends. The correction applied is the curve value negated.
const MIX_CORRECTION: ([f32; 19], [f32; 19]) = (
    [
        -50.0, -40.0, -25.0, -20.0, -15.0, -10.0, -5.0, 0.0, 3.0, 5.0, 7.0, 10.0, 12.0, 15.0, 17.0, 20.0, 25.0, 30.0,
        50.0,
    ],
    [0.0, 0.1, 0.6, 0.9, 1.3, 1.5, 1.5, 0.85, 0.0, -0.6, -1.2, -2.2, -2.7, -3.4, -3.7, -4.0, -4.3, -4.4, -4.4],
);

/// One mic's inputs to [`mix_gains`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MicMix {
    /// The mic gain.
    pub gain: f32,
    /// Level compensation (output mode 3 with a preset flag set, or a mic of
    /// model 10010 or 10011).
    pub compensated: bool,
    /// Pressure-to-gradient mix.
    pub pattern: f32,
}

/// Per-mic (dry, wet) gains of the room stage. `room` is (mix dB, room
/// definition level) when the preset's reverb is on.
/// * r = exp(mix·0.115129255) (1 at 0 dB) for mix > −49.999 dB, else 0;
///   c = exp(C·0.115129255) with C the negated `MIX_CORRECTION` at
///   20·log10 r (at −1000 when r = 0); off: r = 0, c = 1.
/// * Pattern factor p: 1 for omni, 2/π for figure-8, else
///   (2·fma(1−pt, θ, pt·sin θ))/π − (1−pt) with θ = acos(max(−1, −(1−pt)/pt)),
///   the division in double.
/// * a = gain·r·p; t = c·fma(k, a, 1)/√fma(a, a, 1); dry = (1/(a + 1))·t,
///   wet = (a/(a + 1))·t; both divided by the gain when not compensated.
///
/// # Errors
///
/// [`Error::MicGain`] when a mic's gain is not above 1e-6.
pub fn mix_gains(room: Option<(f32, f32)>, mics: &[MicMix]) -> Result<Vec<(f32, f32)>, Error> {
    let k = room.map_or(0.0, |(_, k)| k);
    let (r, c) = match room {
        None => (0.0, 1.0),
        Some((mix, _)) => {
            let r = if (mix as f64) <= -49.999 {
                0.0
            } else if mix != 0.0 {
                db_to_gain(mix)
            } else {
                1.0
            };
            let x = gain_to_db(r);
            let (xs, ys) = &MIX_CORRECTION;
            let db = -Curve { knots: xs.to_vec(), values: ys.to_vec() }.at_divided(x, Boundary::Clamp);
            (r, db_to_gain(db))
        }
    };
    mics.iter()
        .map(|m| {
            let pt = m.pattern;
            let p = if pt == 0.0 {
                1.0
            } else if pt == 1.0 {
                0.63661975_f32
            } else {
                let q = 1.0 - pt;
                let arg = -q / pt;
                let theta = (if arg < -1.0 { -1.0 } else { arg }).acos();
                let v = q.mul_add(theta, pt * theta.sin());
                ((v + v) as f64 / std::f64::consts::PI - q as f64) as f32
            };
            if (m.gain as f64) <= 1e-6 {
                return Err(Error::MicGain);
            }
            let a = (r * m.gain) * p;
            let t = c * (k.mul_add(a, 1.0) / a.mul_add(a, 1.0).sqrt());
            let (mut dry, mut wet) = ((1.0 / (a + 1.0)) * t, (a / (a + 1.0)) * t);
            if !m.compensated {
                dry /= m.gain;
                wet /= m.gain;
            }
            Ok((dry, wet))
        })
        .collect()
}

#[derive(Debug)]
pub struct RoomReverb {
    sample_rate: f32,
    conv: MtConvolver,
    hp: ParametricEq,
    /// Per channel (dry, wet), see [`mix_gains`].
    gains: Vec<(f32, f32)>,
    scratch: Vec<Vec<f32>>,
}

impl RoomReverb {
    /// `ir[ch]` is channel `ch`'s impulse response (see
    /// [`crate::reverb_synth`]), convolved at the engine's `block` (64);
    /// `highpass_hz` is the output high-pass (>= 19.9 Hz);
    /// `gains[ch]` is channel `ch`'s (dry, wet), repeated over further
    /// channels; `priority` is for the convolver's background threads.
    ///
    /// # Errors
    ///
    /// The convolver's: see [`MtConvolver::with_priority`] for an impulse set
    /// it cannot plan or a background thread that will not start.
    pub fn new(
        sample_rate: f32,
        block: usize,
        ir: &[Vec<f32>],
        highpass_hz: f32,
        gains: &[(f32, f32)],
        priority: Priority,
    ) -> Result<Self, Error> {
        let routes: Vec<Route> = (0..ir.len()).map(|c| (c, c, c, 1.0)).collect();
        let conv = MtConvolver::with_priority(block, ir, &routes, ir.len(), ir.len(), priority)?;
        let mut hp = ParametricEq::with_form(sample_rate, ir.len(), crate::eq::Form::Blocks);
        let spec = EqSpec {
            master_gain: 1.0,
            bands: vec![BandSpec::new(BandKind::HighPassButterworth, highpass_hz.max(19.9), 0.0, 1.0)],
            zero_gain_without_gain_control: false,
        };
        hp.configure(sample_rate, ir.len(), &spec, crate::eq::Ramp::Jump);
        let scratch = vec![Vec::with_capacity(4096); ir.len()];
        let gains = (0..ir.len()).map(|c| gains.get(c).or(gains.last()).copied().unwrap_or((1.0, 0.0))).collect();
        Ok(Self { sample_rate, conv, hp, gains, scratch })
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// With settled gains: per channel the convolution, the high-pass, then
    /// `buf·dry` (skipped at 1) and `+ wet·y` (skipped at 0, a plain add at
    /// 1, else fused). Any length. Allocation-free for blocks up to
    /// 4096 frames.
    pub fn process(&mut self, buf: &mut [Vec<f32>]) {
        let n = buf.first().map_or(0, Vec::len);
        for s in &mut self.scratch {
            s.clear();
            s.resize(n, 0.0);
        }
        {
            let ins: crate::mtconvolver::Channels<&[f32]> = buf.iter().map(Vec::as_slice).collect();
            let mut outs: crate::mtconvolver::Channels<&mut [f32]> =
                self.scratch.iter_mut().map(Vec::as_mut_slice).collect();
            self.conv.process(&ins, &mut outs, crate::mtconvolver::Mix::Replace);
        }
        self.hp.process(&mut self.scratch);
        for ((o, w), &(dry, wet)) in buf.iter_mut().zip(&self.scratch).zip(&self.gains) {
            if dry != 1.0 {
                for a in o.iter_mut() {
                    *a *= dry;
                }
            }
            if wet == 1.0 {
                o.iter_mut().zip(w).for_each(|(a, b)| *a += b);
            } else if wet != 0.0 {
                o.iter_mut().zip(w).for_each(|(a, b)| *a = b.mul_add(wet, *a));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highpass_below_the_source_assertion_is_refused() {
        let p = ReverbParams {
            switch: true,
            duration_s: 1.2,
            mix_db: -3.0,
            room_dimensions_m: 20.0,
            pre_delay_s: 0.01,
            early_reflections_db: 0.0,
            tone: 0.0,
            highpass_hz: 20.0,
            envelope_db_per_s: 0.0,
            resampling: 1.0,
        };
        assert!(p.switch && p.check().is_ok());
        assert!(ReverbParams { highpass_hz: 10.0, ..p }.check().is_err());
    }

    #[test]
    fn reverb_tail_and_highpass() {
        let ir = vec![
            (0..4800)
                .map(|i| if i % 97 == 0 { 0.5 * (-(i as f32) / 1200.0).exp() } else { 0.0 })
                .collect::<Vec<f32>>();
            2
        ];
        let mut r = RoomReverb::new(48000.0, 64, &ir, 40.0, &[(1.0, 1.0)], Priority::Ordinary).unwrap();
        let mut b = vec![vec![0.0f32; 10240]; 2];
        b[0][0] = 1.0;
        b[1][0] = 1.0;
        for s in (0..10240).step_by(512) {
            let mut blk: Vec<Vec<f32>> = b.iter().map(|c| c[s..s + 512].to_vec()).collect();
            r.process(&mut blk);
            for (c, o) in b.iter_mut().zip(blk) {
                c[s..s + 512].copy_from_slice(&o);
            }
        }
        assert!(b[0].iter().all(|v| v.is_finite()));
        assert!(b[0][256..2000].iter().any(|v| v.abs() > 0.05));
    }

    /// The wet path has no latency of its own (the MTConvolver's head runs
    /// at the engine block): an impulse whose only tap sits at 100 puts the
    /// wet peak at sample 100.
    #[test]
    fn wet_path_has_no_latency() {
        let mut h = vec![0.0f32; 4096];
        h[100] = 1.0;
        let mut r = RoomReverb::new(48000.0, 64, &[h], 19.9, &[(0.0, 1.0)], Priority::Ordinary).unwrap();
        let mut b = vec![vec![0.0f32; 1024]];
        b[0][0] = 1.0;
        r.process(&mut b);
        let peak = (0..1024).max_by(|&i, &j| b[0][i].abs().total_cmp(&b[0][j].abs())).unwrap();
        assert_eq!(peak, 100);
    }
}

#[cfg(test)]
mod mix_tests {
    use super::*;

    #[test]
    fn reverb_off_leaves_compensated_mics_dry() {
        let m = MicMix { gain: 3.0, compensated: true, pattern: 0.0 };
        assert_eq!(mix_gains(None, &[m]).unwrap(), vec![(1.0, 0.0)]);
        // Uncompensated: the mic gain divides the dry signal.
        let g = mix_gains(None, &[MicMix { compensated: false, ..m }]).unwrap();
        assert!((g[0].0 - 1.0 / 3.0).abs() < 1e-6 && g[0].1 == 0.0);
    }

    #[test]
    fn mix_splits_dry_and_wet() {
        // 0 dB mix, omni, unit gain: a = 1, c = 10^(−0.85/20) (the curve
        // is read negated), t = c·(k+1)/√2.
        let g = mix_gains(Some((0.0, 1.8)), &[MicMix { gain: 1.0, compensated: true, pattern: 0.0 }]).unwrap();
        let t = 10f32.powf(-0.85 / 20.0) * 2.8 / 2f32.sqrt();
        assert!((g[0].0 - t / 2.0).abs() < 1e-5 && (g[0].1 - t / 2.0).abs() < 1e-5);
        // Figure-8 factor 2/π.
        let f8 = mix_gains(Some((0.0, 0.0)), &[MicMix { gain: 1.0, compensated: true, pattern: 1.0 }]).unwrap();
        let a = std::f32::consts::FRAC_2_PI;
        assert!((f8[0].1 / f8[0].0 - a).abs() < 1e-5);
    }
}
