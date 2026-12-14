//! The voice diffusion: per-mic all-pass filters that decorrelate a voice.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Diffusion {
    /// Amount over the MIDI key; at most 0.01 means none for the key.
    pub amount: Curve,
    /// Jitter of the filters over the MIDI key.
    pub jitter: Curve,
    /// The instrument turns diffusion off (the voices' and the harp
    /// output's).
    pub off: bool,
}
