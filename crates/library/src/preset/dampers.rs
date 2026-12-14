//! The dampers: which keys have one, how strongly and how fast they damp.
use super::Variation;
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dampers {
    /// The highest key with a damper; −1 for the instrument's own.
    pub last_damper: f32,
    /// Damper position, a share of the string length, with its per-key
    /// curve (scaling it); 0 for the instrument's own.
    pub position: f32,
    pub position_per_key: Curve,
    /// Mute, 0..1, with its per-key curve added.
    pub mute: f32,
    pub mute_per_key: Curve,
    /// Damping duration, s, with its per-key curve.
    pub damping_duration: f32,
    pub damping_duration_per_key: Curve,
    pub damping_variation: Variation,
    /// Notes softer than it (velocity/128), played with the sustain pedal
    /// down while their key rings, damp the key instead; `None` is off.
    pub velocity_threshold: Option<f32>,
}
