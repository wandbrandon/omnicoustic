//! Action noises: the dampers', the pedal's and the keys' release.
use super::Variation;
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Noises {
    /// The action noises play.
    pub on: bool,
    /// Damper noise, dB, with its per-key curve added.
    pub damper_noise: f32,
    pub damper_noise_per_key: Curve,
    /// The damper noise level's variation (an offset, dB).
    pub damper_noise_variation: Variation,
    /// Pedal noise, dB (−90 or below is off).
    pub pedal_noise: f32,
    /// Key release noise, dB, with its per-key curve added.
    pub key_release_noise: f32,
    pub key_release_noise_per_key: Curve,
    pub key_release_noise_variation: Variation,
}
