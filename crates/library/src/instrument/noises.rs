//! The action noises played from recorded samples: the key-release noise.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Noises {
    /// Level of the key-release noise (linear gain at 0 dB Key Release
    /// Noise).
    pub key_release_level: f32,
    /// The slices of the key-release sample a note-off plays.
    pub key_release_slices: Vec<SampleSlice>,
}

/// A slice of a recorded sample a voice plays.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SampleSlice {
    /// Start and end, s.
    pub span: [f32; 2],
    /// Onset (s), gain (dB) and shelf (dB) over the release or strike
    /// value, read at 0, 0.5 and 1 (3 components).
    pub shape: Curve,
}
