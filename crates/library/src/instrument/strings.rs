//! The strings (or bars, tines, reeds) of each key: how many sound
//! together, their detuning and the shape of their modes.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Strings {
    /// Strings per internal key, 128 entries (index = key).
    pub per_key: Vec<u32>,
    /// Detune scale over the internal key (times the preset's Unison Width).
    pub detune: Curve,
    /// The strings' frequency offsets (Hz) per grid key: one row per
    /// `keys.grid` key, one value per string slot.
    pub offsets: Vec<Vec<f32>>,
    /// Exponent p of the offsets' scale (f₀ / 440 Hz)^p.
    pub offset_power: f32,
    /// Length (m) the preset's String Length is relative to.
    pub reference_length: f32,
    /// Floor of the direct sound (times the preset's Direct Sound), dB.
    pub direct_sound_floor: Curve,
    /// Amplitude shape across the strings, 0..1.
    pub shape: Curve,
    /// Damping ratio between the strings' modes, 1..1e6.
    pub damping_ratio: Curve,
    /// Percent of the fastest damping added to each row.
    pub damping_leak_percent: Curve,
    /// Scale of the modes' random phases.
    pub phase_scale: Curve,
    /// Frequency ratio of each string to the key's fundamental.
    pub frequency_ratios: Vec<f32>,
    /// Share of the primary string: 1 solves the strings together, 0 each
    /// on its own.
    pub primary_share: f32,
    /// Amplitude of each string (secondary branch).
    pub amplitudes: Vec<f32>,
    /// Level of each string, linear power (secondary branch).
    pub levels: Vec<f32>,
    /// Blend triple of the low strings (3 components).
    pub blend_low: Curve,
    /// Blend triple of the high strings (3 components).
    pub blend_high: Curve,
    /// Per-strike frequency perturbation amount.
    pub strike_variation: Curve,
    /// Phase mode of the per-strike phase variation: 0 spreads by 1 from
    /// row 40, 1 by `phase_spread` from row 0, any other value by
    /// `phase_spread` from that row.
    pub phase_mode: u32,
    /// Phase spread of the per-strike phase variation.
    pub phase_spread: Curve,
    /// Voices a string may hold before the quietest is faded out; 0 for no
    /// cap.
    pub voice_cap: u32,
}
