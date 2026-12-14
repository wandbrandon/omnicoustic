//! Note effects (NFX): vibrato, tremolo and monophony.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoteEffects {
    /// The LFO's shape and skew.
    pub lfo_shape: f32,
    pub lfo_skew: f32,
    /// The LFO's rate, Hz.
    pub lfo_rate: f32,
    /// The LFO's phase at the note-on, degrees.
    pub lfo_phase: f32,
    /// Every note starts the LFO at its phase.
    pub lfo_phase_locked: bool,
    /// The time the vibrato and tremolo take to set in, s (0..5 with its
    /// per-key curve added).
    pub onset_duration: f32,
    pub onset_duration_per_key: Curve,
    /// Vibrato depth (0..100 with its per-key curve added).
    pub vibrato: f32,
    pub vibrato_per_key: Curve,
    pub vibrato_offset: f32,
    /// Tremolo depth, dB (0..60 with its per-key curve added).
    pub tremolo_depth: f32,
    pub tremolo_depth_per_key: Curve,
    /// The tremolo's phase between the stereo sides, degrees.
    pub tremolo_phase: f32,
    /// One note at a time.
    pub monophonic: bool,
    pub monophonic_legato: bool,
    /// The glide between monophonic notes.
    pub portamento: f32,
    pub portamento_constant_rate: bool,
}
