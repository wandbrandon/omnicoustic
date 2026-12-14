//! The HarpReverb: the reverberation of the string network's output.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HarpReverb {
    /// Pre-delay, s, before each channel's offset.
    pub predelay: f32,
    /// Comb delays of the two channels, s.
    pub comb_delays: [Vec<f32>; 2],
    /// Time to fall 60 dB, s.
    pub decay_time: f32,
    pub allpass_gains: Vec<f32>,
    /// All-pass delays, s.
    pub allpass_delays: Vec<f32>,
    /// FIR order at 44.1 kHz.
    pub fir_taps_44k: u32,
    /// Low-pass cutoff, Hz.
    pub cutoff: f32,
    /// Input gain over the pedal.
    pub input: Curve,
    /// Feedback over the pedal.
    pub feedback: Curve,
}
