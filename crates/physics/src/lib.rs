//! The engine's physics: mode tables, the coupled-string solver, note
//! records, the hammer, soundboard and resonance models, and the voice's
//! mode bank ([`mode_bank::ModeBank`]).
#![forbid(unsafe_code)]

pub mod blooming;
pub mod boundary_response;
pub mod coefficients;
pub mod coherence;
mod coupled_modes;
pub mod coupled_polynomial;
pub mod damper_drop;
pub mod excitation;
pub mod hammer;
pub mod harp_description;
pub mod key_physics;
pub mod key_release;
pub mod lifecycle;
pub mod mic_model;
pub mod mode_amplitudes;
pub mod mode_bank;
pub mod mode_preparation;
pub mod mode_weights;
pub mod note_on;
pub mod note_record;
pub mod pedal_smoother;
pub mod physical_inputs;
pub mod physical_modes;
pub mod plane_delay;
pub mod resonance;
mod resonator_bank;
pub mod soundboard;
pub mod spatap;
pub mod stretch_tuning;
pub mod timbre;
pub mod tine;
pub mod tuning;
