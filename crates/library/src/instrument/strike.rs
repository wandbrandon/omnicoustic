//! The strike: when it starts, how its onset rises and how its pitch
//! glides.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Strike {
    /// Hammer flight time, s: the strike's start delay and the note-on
    /// damper lift.
    pub flight_time: f32,
    /// Strike-point spread (humanisation).
    pub spread: Curve,
    /// Strike mix of the note array.
    pub mix: f32,
    /// Per-strike damping variation amount.
    pub damping_variation: f32,
    /// Reference offsets of the key record (3 components).
    pub reference_offsets: Curve,
    /// Soft onset envelope inputs (2 components).
    pub onset_soft: Curve,
    /// Hard onset envelope inputs (2 components).
    pub onset_hard: Curve,
    /// Square the onset envelope.
    pub onset_square: bool,
    /// Pitch glide input A.
    pub glide_a: Curve,
    /// Pitch glide input C.
    pub glide_c: Curve,
    /// The factor the glide ends on.
    pub glide_released: Curve,
    /// Gain of the sampled excitation, dB, over the MIDI key.
    pub excitation_db: Curve,
}
