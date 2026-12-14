//! The audio effects.
//!
//! ## Effect object model
//! Every effect provides new data, prepare, install, process and reset:
//! * `prepare` fills a fresh `Data` payload from the effect slot's
//!   parameters (non-real-time thread).
//! * `install` swaps the payload in on the RT thread. It carries ramps and
//!   state over from the previous payload. An effect is built with its
//!   first payload installed (no ramps), so it never runs without one.
//! * `process` works in place on a planar block.
//! * `reset` clears state and the meters.
//!
//! [`AudioEffect::prepare`] covers prepare and install. The wrapper
//! [`chain::AudioEffectChain`] adds the on/off crossfade and the per-slot
//! anti-click.
#![forbid(unsafe_code)]

pub mod cache;
pub mod chain;
mod chorus;
pub mod clavinet_eq;
pub mod combo_amp;
mod compressor;
mod compressor2;
pub mod delay;
pub mod eq;
mod error;
pub mod final_mixer;
pub mod foorvb;
mod fuzz;
pub mod harp_reverb;
mod kept;
pub mod lfo;
pub mod microphones;
pub mod mtconvolver;
pub mod peak_limiter;
mod peq_effect;
mod phaser;
pub mod pqresample;
pub mod reverb;
pub mod reverb_synth;
pub mod soundboard_ir;
pub mod tempo;
mod tremolo;
mod wah;

pub use error::Error;

/// Effect type identifiers. Any other value builds no effect. Type 5 is
/// set up with 4x oversampling, but the factory maps it to no effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EffectKind {
    None = 0,
    Tremolo = 1,
    Wah = 2,
    Chorus = 3,
    /// The second chorus variant (flanger-like: delay times scaled by a
    /// feedback-style curve).
    ChorusB = 4,
    Fuzz = 6,
    Delay = 7,
    ComboAmp = 8,
    Compressor = 9,
    ParametricEq = 10,
    Phaser = 11,
    Compressor2 = 14,
}

/// The instrument-model wah settings. The defaults are used when no
/// instrument model overrides them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WahModel {
    /// Band-pass gain in dB (linear gain 10^(x/20)).
    pub bandpass_gain_db: f32,
    /// Bandwidth factor (bandwidth = x · fc / 1000).
    pub bandwidth: f32,
    /// Low-pass gain in dB.
    pub lowpass_gain_db: f32,
    /// Envelope attack and release, in seconds.
    pub env_attack_s: f32,
    pub env_release_s: f32,
    /// Sweep range in Hz.
    pub freq_min_hz: f32,
    pub freq_max_hz: f32,
    /// Auto-wah envelope range in dB.
    pub env_range_db: f32,
}

impl Default for WahModel {
    fn default() -> Self {
        Self {
            bandpass_gain_db: 8.0,
            bandwidth: 300.0,
            lowpass_gain_db: -20.0,
            env_attack_s: 0.1,
            env_release_s: 0.1,
            freq_min_hz: 400.0,
            freq_max_hz: 2400.0,
            env_range_db: 12.0,
        }
    }
}

/// What `prepare` sees: the host setup and the shared chain settings.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectSetup {
    /// The sample rate the effect runs at (already oversampled).
    pub(crate) sample_rate: f32,
    pub(crate) channels: usize,
    /// Maximum block size.
    pub(crate) block_size: usize,
    /// The slot's enable flag.
    pub(crate) enabled: bool,
    /// Tempo-sync mode (0 when off).
    pub(crate) tempo_sync: Option<tempo::NoteValue>,
    /// Per-channel values. The tremolo multiplies them by its rate to get a
    /// per-channel phase offset.
    pub(crate) channel_offsets: Vec<f32>,
    pub(crate) wah: WahModel,
}

impl EffectSetup {
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        Self {
            sample_rate,
            channels,
            block_size: 512,
            enabled: true,
            tempo_sync: None,
            channel_offsets: Vec::new(),
            wah: WahModel::default(),
        }
    }
}

/// Per-call context: the host tempo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProcessContext {
    pub(crate) tempo_bpm: f64,
}

impl Default for ProcessContext {
    fn default() -> Self {
        Self { tempo_bpm: 120.0 }
    }
}

/// One effect instance, built prepared by [`create_effect`]. `params` is
/// the slot's float vector.
pub trait AudioEffect: Send {
    fn kind(&self) -> EffectKind;
    /// Prepare + install of new settings in place of the current ones:
    /// ramps and state carry over from them.
    fn prepare(&mut self, setup: &EffectSetup, params: &[f32]);
    /// Process: planar channels in place. All channels must have the
    /// same length.
    fn process(&mut self, buf: &mut [Vec<f32>], ctx: &ProcessContext);
    /// Reset.
    fn reset(&mut self);
    /// The effect's four meter values (if it has them).
    fn meters(&self) -> [f32; 4] {
        [-100.0; 4]
    }
}

/// The effect of the given kind, built prepared for `setup` and `params`
/// (the first install, with no ramps); none for [`EffectKind::None`],
/// whose slot leaves the block unchanged.
pub fn create_effect(kind: EffectKind, setup: &EffectSetup, params: &[f32]) -> Option<Box<dyn AudioEffect>> {
    Some(match kind {
        EffectKind::None => return None,
        EffectKind::Tremolo => Box::new(tremolo::TremoloEffect::new(setup, params)),
        EffectKind::Wah => Box::new(wah::WahEffect::new(setup, params)),
        EffectKind::Chorus => Box::new(chorus::ChorusEffect::new(false, setup, params)),
        EffectKind::ChorusB => Box::new(chorus::ChorusEffect::new(true, setup, params)),
        EffectKind::Fuzz => Box::new(fuzz::FuzzEffect::new(setup, params)),
        EffectKind::Delay => Box::new(delay::DelayEffect::new(setup, params)),
        EffectKind::ComboAmp => Box::new(combo_amp::ComboAmpEffect::new(setup, params)),
        EffectKind::Compressor => Box::new(compressor::CompressorEffect::new(setup, params)),
        EffectKind::ParametricEq => Box::new(peq_effect::ParametricEqualizerEffect::new(setup, params)),
        EffectKind::Phaser => Box::new(phaser::PhaserEffect::new(setup, params)),
        EffectKind::Compressor2 => Box::new(compressor2::Compressor2Effect::new(setup, params)),
    })
}

/// Reads parameter `i`; a missing entry reads as 0.
#[inline]
pub(crate) fn param(p: &[f32], i: usize) -> f32 {
    p.get(i).copied().unwrap_or(0.0)
}

#[cfg(test)]
pub(crate) mod test_util {

    pub(crate) fn impulse(ch: usize, n: usize) -> Vec<Vec<f32>> {
        let mut b = vec![vec![0.0; n]; ch];
        for c in &mut b {
            c[0] = 1.0;
        }
        b
    }
    pub(crate) fn sine(ch: usize, n: usize, hz: f32, fs: f32, amp: f32) -> Vec<Vec<f32>> {
        (0..ch).map(|_| (0..n).map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / fs).sin()).collect()).collect()
    }
    pub(crate) fn all_finite(b: &[Vec<f32>]) -> bool {
        b.iter().all(|c| c.iter().all(|v| v.is_finite() && !v.is_subnormal()))
    }
    pub(crate) fn peak(b: &[Vec<f32>]) -> f32 {
        b.iter().flat_map(|c| c.iter()).fold(0.0f32, |m, v| m.max(v.abs()))
    }
    pub(crate) fn rms(c: &[f32]) -> f32 {
        (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).sqrt()
    }
}
