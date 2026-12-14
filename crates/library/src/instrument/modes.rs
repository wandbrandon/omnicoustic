//! The mode table's weights and phases.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Modes {
    /// Upper frequency limit of mode array 0, Hz (the band is
    /// min(rate / 2, this)).
    pub band_limit: f32,
    /// Energy scale of the note array; also the second array's level.
    pub energy_scale: f32,
    /// Level per key (index key − 1), of the mode weights and the comb.
    pub key_level: Vec<f32>,
    /// Tilt per key, dB/octave (index key − 1).
    pub key_slope: Vec<f32>,
    /// Centre of the mode-weight window.
    pub weight_centre: Curve,
    /// Width of the mode-weight window.
    pub weight_width: Curve,
    /// Spectrum, dB over ln(frequency).
    pub spectrum: Curve,
    /// Coupling term A of the timbre record: log magnitude and phase (2
    /// components).
    pub coupling_a: Curve,
    /// Coupling term B (2 components).
    pub coupling_b: Curve,
    pub phase_offsets: PhaseOffsets,
}

/// Phases and delays the mode preparation adds to the solved modes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhaseOffsets {
    /// Phase of the even partial indices, radians.
    pub even_radians: f32,
    /// Phase of every mode, degrees.
    pub every_degrees: f32,
    /// Phase of the odd partial indices, degrees (times the pickup symmetry).
    pub odd_degrees: Curve,
    /// Phase of the even partial indices, degrees.
    pub even_degrees: Curve,
    /// Delay of the odd partial indices, s.
    pub odd_delay: Curve,
    /// Delay of the even partial indices, s.
    pub even_delay: Curve,
}
