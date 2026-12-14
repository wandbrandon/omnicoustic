//! The strings' terminations: the boundary each mode array is solved
//! against.
use crate::{Curve, CurveFamily};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModeBoundary {
    /// Amplitude per grid key (one per `keys.grid` key), per string.
    pub grid_amplitude: Vec<f32>,
    /// Reference frequency per grid key.
    pub grid_frequency: Vec<f32>,
    /// Slope per grid key.
    pub grid_slope: Vec<f32>,
    /// Amplitude multiplier over the internal key (times the preset's
    /// impedance), clamped to 0.1..20.
    pub amplitude: Curve,
    /// Frequency multiplier over the internal key (times the preset's
    /// cutoff), clamped to 0.1..10.
    pub frequency: Curve,
    /// Slope multiplier over the internal key (times the preset's Q factor),
    /// clamped to 0.1..10.
    pub slope: Curve,
    /// Phase, degrees over the candidate mode's frequency (Hz).
    pub phase: Curve,
    /// Blend of the boundary response.
    pub blend: f32,
    /// Positions of the boundary's resonances.
    pub resonance_positions: Vec<f32>,
    /// Gains of the boundary's resonances, one per position.
    pub resonance_gains: Vec<f32>,
    /// Offsets (dB) by pitch, a curve over the candidate frequency each.
    pub offset_db: CurveFamily,
    /// Random control of the strike perturbation.
    pub random_control: f32,
    /// Random multiplicative perturbation of the second array.
    pub random_multiplicative: Curve,
    /// Random additive perturbation of the second array.
    pub random_additive: Curve,
    /// Level of each mode array, dB (2 components).
    pub array_levels: Curve,
    /// The second mode array, on two-array instruments.
    pub second_array: Option<SecondArray>,
}

/// Mode array 1: solved like array 0 with its own band and multipliers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecondArray {
    /// Upper frequency limit, Hz.
    pub band_limit: f32,
    /// Amplitude multiplier over the internal key, after array 0's.
    pub amplitude: Curve,
    /// Frequency multiplier over the internal key.
    pub frequency: Curve,
    /// Slope multiplier over the internal key.
    pub slope: Curve,
    /// At or below 0 the array's rows are appended at note-on, else merged.
    pub merge: f32,
}
