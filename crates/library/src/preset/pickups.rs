//! The electric pianos' pickups and the Clavinet's.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pickups {
    /// Pickup symmetry, 0..1 with its per-key curve (scaling it).
    pub symmetry: f32,
    pub symmetry_per_key: Curve,
    /// Pickup distance (0.2..2 with the instrument's and its per-key curve).
    pub distance: f32,
    pub distance_per_key: Curve,
    /// Hammer and tine noise, with its per-key curve.
    pub hammer_tine_noise: f32,
    pub hammer_tine_noise_per_key: Curve,
    /// The Clavinet's low and high pickup levels.
    pub clavinet_low: f32,
    pub clavinet_high: f32,
}
