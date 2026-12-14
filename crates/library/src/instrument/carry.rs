//! A re-strike: how it pulls the key's older voices down and carries them
//! over.
use crate::{Curve, CurveFamily};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Carry {
    /// The hammer gain's swing on a carried strike.
    pub level: Curve,
    /// Amplitude variation of a carried strike.
    pub variation: Curve,
    /// Step of the carried strike's band walk.
    pub band_step: Curve,
    /// Upper bound of the band walk.
    pub band_upper: Curve,
    /// Lower bound of the band walk.
    pub band_lower: Curve,
    /// The band walk's curves by pitch.
    pub band_family: CurveFamily,
    /// Mix of the band walk.
    pub band_mix: f32,
    /// How far a re-strike pulls an older voice down over 50 ms, dB, over
    /// the MIDI key.
    pub restrike_db: Curve,
    /// A strike within this time of the key's last voice carries some of it
    /// over, s, over the MIDI key.
    pub window: Curve,
}
