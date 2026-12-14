//! The soundboard and lid: the impedance that bounds the strings, and the
//! lid and wall the mics hear.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Soundboard {
    /// Soundboard impedance: the boundary's amplitude (and the harp
    /// reverb's level), with its per-key curve over the internal key.
    pub impedance: f32,
    pub impedance_per_key: Curve,
    /// Cutoff: the boundary's reference frequency, with its per-key curve
    /// over the internal key.
    pub cutoff: f32,
    pub cutoff_per_key: Curve,
    /// Q factor: the boundary's slope, with its per-key curve over the
    /// internal key.
    pub q_factor: f32,
    pub q_factor_per_key: Curve,
    /// The lid is on; the lid position then sets the lid mix.
    pub lid: bool,
    /// Lid position, 0 (closed) to 1.
    pub lid_position: f32,
    /// Wall distance of an upright with a turned frame, m.
    pub wall_distance: f32,
}
