//! The strings and their resonance: length, the sympathetic and duplex
//! resonance, the quadratic effect and the string network's curves.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Strings {
    /// String length: scales the per-key curve (1 the instrument's length).
    pub length: f32,
    pub length_per_key: Curve,
    /// Sympathetic resonance (the undamped strings').
    pub sympathetic_resonance: f32,
    pub sympathetic_resonance_per_key: Curve,
    /// Duplex scale resonance.
    pub duplex_resonance: f32,
    pub duplex_resonance_per_key: Curve,
    /// Quadratic effect: the phantom partials' gain (0..20 with its
    /// per-key curve).
    pub quadratic_effect: f32,
    pub quadratic_effect_per_key: Curve,
    /// The string network's resonance duration over the frequency, Hz.
    pub resonance_duration: Curve,
    /// The string network's resonance equalizer over the frequency, Hz.
    pub resonance_equalizer: Curve,
}
