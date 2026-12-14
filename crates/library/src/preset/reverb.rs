//! The room reverb: which room, and the settings the preset gives it.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reverb {
    pub on: bool,
    /// The room's name (a [`crate::Room`]'s).
    pub room: String,
    /// Mix, dB.
    pub mix_db: f32,
    /// Room dimensions, m.
    pub size: f32,
    /// Duration, s.
    pub duration: f32,
    /// Pre-delay, s.
    pub pre_delay: f32,
    /// Early reflections, dB.
    pub early_reflections_db: f32,
    pub tone: f32,
    /// The output's low cut, Hz.
    pub highpass_hz: f32,
}
