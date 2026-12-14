//! The generator's planes (polarisations) and the delay between them.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Planes {
    /// Modes above this frequency (Hz) stay in plane 0.
    pub band: Curve,
    /// The plane delay lines, when the instrument has them.
    pub delay: Option<PlaneDelay>,
    /// Time of the transfer between the planes, s, over the MIDI key; 0 for
    /// none.
    pub transfer: Curve,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaneDelay {
    /// Delay, s.
    pub seconds: Curve,
    /// Ramp, s.
    pub ramp_seconds: Curve,
    /// The two gains, dB (2 components).
    pub gains_db: Curve,
    /// Mode frequency, Hz.
    pub mode_hz: Curve,
}
