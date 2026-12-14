//! The output stage: volume, level law and the limiter.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Output {
    /// Volume, dB.
    pub volume_db: f32,
    /// Volume per key, dB (added to the instrument's).
    pub volume_per_key_db: Curve,
    /// Post-effect gain, dB.
    pub post_effect_gain_db: f32,
    pub level_mode: LevelMode,
    pub limiter: Limiter,
}

/// The velocity level law, and with it the instrument's output gain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LevelMode {
    /// A power of the strike value (the instrument's first output gain).
    Power,
    /// Decibels linear in the strike value (its second output gain).
    Decibels,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Limiter {
    pub on: bool,
    pub sharpness: f32,
    /// Threshold and gain, dB.
    pub threshold_db: f32,
    pub gain_db: f32,
}
