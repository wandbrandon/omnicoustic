//! The envelope wah the Wah effect plays.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Wah {
    /// Band-pass gain, dB.
    pub bandpass_db: f32,
    /// Band-pass width, Hz.
    pub bandwidth: f32,
    /// Low-pass gain, dB.
    pub lowpass_db: f32,
    /// Envelope attack, s.
    pub envelope_attack: f32,
    /// Envelope release, s.
    pub envelope_release: f32,
    /// Lowest and highest centre frequency, Hz.
    pub frequency_min: f32,
    pub frequency_max: f32,
    /// Envelope range, dB.
    pub envelope_range_db: f32,
}
