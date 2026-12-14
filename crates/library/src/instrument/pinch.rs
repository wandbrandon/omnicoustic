//! The pinch-harmonic and glissando pedals.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pinch {
    /// Width of the pinch-harmonic notch.
    pub width: Curve,
    /// Level of the pinch-harmonic row shaping.
    pub level: Curve,
    /// Row floor under the glissando pedal, dB: the timbre record's log gain.
    pub glissando_row_floor_db: Curve,
    /// Gain of the strike value under the pinch-harmonic pedal.
    pub pedal_gain: Curve,
    /// Factor of the strike point under the pinch-harmonic pedal.
    pub point_scale: Curve,
    /// Gain of the strike value under the glissando pedal.
    pub glissando_pedal_gain: Curve,
    /// Glissando strokes per second at velocity 0 and 1.
    pub glissando_rates: [f32; 2],
}
