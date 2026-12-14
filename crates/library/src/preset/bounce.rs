//! Hammer bounce: the hammer striking again after the note-on.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bounce {
    pub on: bool,
    /// Delay before the first bounce, ms (without the tempo sync).
    pub delay_ms: f32,
    /// The delay follows the tempo: one `sync_speed` note value.
    pub sync: bool,
    /// The note value of the synced delay (1..=30).
    pub sync_speed: u32,
    pub velocity_sensitivity: f32,
    pub delay_loss: f32,
    pub velocity_loss: f32,
    pub humanization: f32,
    /// The bounce strike's attack, s, with its per-key curve added.
    pub envelope: f32,
    pub envelope_per_key: Curve,
}
