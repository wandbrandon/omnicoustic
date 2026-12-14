//! Dynamics: the level over velocity, the velocity responses and the
//! attack.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dynamics {
    /// Dynamics: the range from the softest to the loudest strike, dB, with
    /// its per-key curve added.
    pub range_db: f32,
    pub range_db_per_key: Curve,
    /// Velocity: the strike value over the instrument's note-on response
    /// (0..1).
    pub velocity: Curve,
    /// The release value over the note-off velocity (0..1).
    pub note_off_velocity: Curve,
    /// The sustain pedal's value over its controller (0..1).
    pub sustain_velocity: Curve,
    /// The aftertouch value over its controller (0..1).
    pub aftertouch_velocity: Curve,
    /// Velocity offset, −1..1 with its per-key curve added.
    pub velocity_offset: f32,
    pub velocity_offset_per_key: Curve,
    /// Attack envelope: the strike's fade-in, s, with its per-key curve
    /// added (none below 1 ms, at most 10 s).
    pub attack: f32,
    pub attack_per_key: Curve,
}
