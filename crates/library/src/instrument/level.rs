//! Level: the velocity response and the key's volume.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Level {
    /// Velocity level scale k; the level law's exponent is 1/(20 log10 k).
    pub scale: f32,
    /// Note-on response over velocity (0..1 to 0..1), before the preset's
    /// velocity curve.
    pub note_on_response: Curve,
    /// Sustain-pedal response over the pedal position (0..1 to 0..1).
    pub sustain_response: Curve,
    /// Level over the strike value (times min(1, Dynamics / 50)).
    pub strike_level: Curve,
    /// Strike response over the strike value.
    pub strike_response: Curve,
    /// Level change at full soft pedal, dB (times Soft Level / 0.3).
    pub soft_pedal_db: Curve,
    /// Volume, dB (plus the preset's volume curve).
    pub volume_db: Curve,
    /// Velocity range of the percussion, dB (non-zero on harpsichords).
    pub percussion_db: f32,
}
