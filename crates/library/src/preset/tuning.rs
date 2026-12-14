//! Tuning: the scale, the diapason, the stretch and the unison.
use super::Variation;
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tuning {
    /// The temperament: each scale degree's pitch, cents.
    pub scale_cents: Vec<f32>,
    /// The scale degree of each key from the root (empty: degree k for the
    /// k-th key).
    pub keyboard_map: Vec<i32>,
    /// The key the scale starts at (MIDI).
    pub scale_root_key: i32,
    /// The scale runs down the keyboard.
    pub scale_reversed: bool,
    /// The key the diapason tunes (MIDI).
    pub reference_key: i32,
    /// Diapason: the reference key's frequency, Hz.
    pub diapason: f32,
    /// Keys play the note records of their tuned pitch (a transposing
    /// diapason) instead of their own.
    pub transposing: bool,
    /// Detune per key, cents.
    pub detune: Curve,
    /// The octaves are stretched by the solved inharmonicity (stretch
    /// tuning); off, Octave Stretching scales them directly.
    pub stretch_tuning: bool,
    /// Octave Stretching: 1 is the instrument's own stretch.
    pub octave_stretching: f32,
    /// The interval the stretch tuning matches, semitones; 0 for the
    /// instrument's own.
    pub stretch_interval: u32,
    /// The weight of each partial in the stretch matching, over the partial
    /// index.
    pub stretch_points: Curve,
    /// Stretch tuning roughness, added to the instrument's smoothing.
    pub stretch_tuning_roughness: f32,
    /// Unison width: the detune between a key's strings.
    pub unison: f32,
    /// Unison width per key, over the internal key.
    pub unison_per_key: Curve,
    /// Unison balance: the spread between a key's strings.
    pub unison_balance: f32,
    /// Unison balance per key, over the internal key.
    pub unison_balance_per_key: Curve,
    /// The unison spread's variation.
    pub unison_spread_variation: Variation,
    /// Direct sound duration: with the instrument's floor, the level the
    /// modes' amplitudes start from, dB.
    pub direct_sound: f32,
    pub direct_sound_per_key: Curve,
    /// Smear: the spread of the partials' phases at the strike.
    pub smear: f32,
}
