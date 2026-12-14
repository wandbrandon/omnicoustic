//! The electric pianos' tine pickup and preamp.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pickup {
    /// Pickup distance (times the preset's), clamped to 0.2..2.
    pub distance: Curve,
    /// Scale of the hammer/tine noise.
    pub hammer_tine_noise_scale: f32,
    /// Tine pickup reach.
    pub tine_reach: f32,
    /// Tine stiffness.
    pub tine_stiffness: f32,
    /// Tine saturation; with it and the blend 0 there is no tine pickup.
    pub tine_saturation: f32,
    /// Tine blend: the tine mix curve's input.
    pub tine_blend: f32,
    pub preamp: Preamp,
}

/// The preamp, curves over the keyboard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preamp {
    /// Drive A, dB: drive 10^(A/20).
    pub drive_db: Curve,
    /// Level B, dB: level 10^((B − A)/20).
    pub level_db: Curve,
    pub knee: Curve,
    /// Shelf gain, dB (designed at 4× the rate).
    pub shelf_db: Curve,
    /// Shelf corner, Hz.
    pub shelf_hz: Curve,
}
