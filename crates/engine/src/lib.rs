#![forbid(unsafe_code)]
//! Real-time voice runtime for the physical-modelling synthesis.
//!
//! Split in two halves:
//! - [`EngineHandle`] (any non-audio thread) sends note, pedal and bank
//!   messages through a lock-free bounded queue and collects retired banks.
//! - [`AudioEngine`] (the audio callback) renders blocks. After
//!   construction (and [`AudioEngine::set_output`]) it never allocates,
//!   locks or frees: voice slots are preallocated, banks arrive as `Arc`s
//!   and are handed back to the control side for dropping.
//!
//! Voices are prepared off the audio thread into a [`VoiceBank`] (per-note
//! runtime records are precomputed at instrument load). Each voice is a
//! resonator bank rendered by [`ModeBank`].
//!
//! Voice lifecycle follows `physics::lifecycle`: per-key dampers, a damper
//! governor that takes a string down 90 dB within the key's damping time, a
//! new voice per strike with the older ones released, oldest-voice hard
//! stealing, the 1.5× newer-voice rule, −110 dB silence retirement
//! (`lc::SilenceDetector`) and the max-age fade. The optional output chain
//! after the voices is the manager block: mic channels → `FinalMixer` →
//! master gain → `PeakLimiter`.
//!
//! **Provisional** (named constants below): the identity sustain response
//! table, velocity scaling between prepared layers, and the defaults of
//! [`KeyParams::provisional`] for banks without per-key data.
mod bank;
mod bounce;
mod config;
pub mod damper_woosh;
mod engine;
mod engine_events;
mod engine_noises;
mod engine_pedals;
mod error;
mod events;
mod fades;
mod guitar;
mod handle;
mod harp;
mod key_params;
mod mics;
pub mod nfx;
mod noises;
pub mod percussion;
mod rattle;
mod rng;
mod spatap;
mod strike;
pub mod string_event;
mod template;
mod voice;
mod voice_damping;
mod voice_job;
mod voice_render;
mod voice_setup;
mod voice_trace;
pub use bank::*;
pub use bounce::*;
pub use config::*;
use dsp::rng::Xorshift128;
pub use effects::EffectKind;
pub use engine::*;
pub use error::Error;
pub use events::*;
use fades::*;
pub use guitar::*;
pub use handle::*;
pub use harp::*;
pub use key_params::*;
use mics::*;
pub use noises::*;
use rng::*;
use spatap::*;
pub use strike::*;
pub use template::*;
pub use threads::priority::Priority;
pub use voice::*;
use voice_job::*;

use crossbeam_queue::ArrayQueue;
use dsp::signal::ramp::Exp;
use effects::final_mixer::{FinalMixer, FinalMixerConfig};
use effects::microphones::{apply_gain, master_gain_update};
use effects::mtconvolver::MtConvolver;
use effects::peak_limiter::{PeakLimiter, PeakLimiterConfig};
use effects::reverb::RoomReverb;
use physics::key_release as kr;
use physics::lifecycle::{
    self as lc, Damper, DamperGovernor, DamperPedals, KeyDamperConfig, KeyLimits, PedalState, ResponseKind,
    SilenceDetector, VoiceDamper, VoiceDamperInputs, VoiceDamperUpdate,
};
use physics::mode_bank::ModeBank;
use physics::soundboard::{HarpDescription, HarpNetwork, NetworkBank};
use physics::spatap as sp;
use std::sync::Arc;
use threads::pool;

pub use library::preset::Pedal;
pub use physics::note_on::{PointInput, RegisterDelay};
