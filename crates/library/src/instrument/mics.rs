//! What the instrument gives the microphones: the pickups' delays, the
//! per-mic delay offsets and the binaural head's beams.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mics {
    /// The keys the pickups' delay tables are given at.
    pub key_anchors: Vec<f32>,
    /// Delay of pickup 1 and pickup 2 at each anchor key, s (before the
    /// stereo width).
    pub pickup_delays: [Vec<f32>; 2],
    /// Delay added to each mic, s, over the MIDI key (one component per
    /// mic).
    pub delay_offsets: Curve,
    /// Delay compensation leaves the mics' base delays unscaled, and the
    /// soundboard's per-mic onsets need compensation on.
    pub keep_base_delays: bool,
    /// The binaural head's six beam angles.
    pub binaural_beam_angles: [f32; 6],
}
