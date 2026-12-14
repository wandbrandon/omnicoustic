//! The flue pipe's set-up: from a library flue stop, its slot's settings,
//! the organ's constants, the tuning and a key to a ready voice
//! ([`build_voice`]), with no the trial data involved.
//!
//! In order, leaf first: curves ([`curve`]), the slot's settings
//! ([`slot`]), the pitch ([`pitch`]), the filters ([`filters`]), the
//! air column's modes ([`modes`]), the turbulence bank ([`turbulence`]), the
//! regime controller ([`regime`]), the prototype states ([`start`]), the
//! autotune ([`autotune`]), the pipe's model ([`model`]) and the voice
//! ([`configure`]). research/organ/notes/flue-setup-port.md and
//! flue-autotune-port.md say which are proven against the original and
//! how; the whole chain is, on every flue stop of the church organ.

pub mod autotune;
pub mod cache;
pub mod configure;
pub mod curve;
pub mod filters;
pub mod model;
pub mod modes;
pub mod pitch;
pub mod regime;
pub mod slot;
pub mod start;
pub mod turbulence;

pub use autotune::{AutoTuneError, AutoTuneInput, AutoTuneResult};
pub use model::{PipeContext, PipeModel};
pub use pitch::{Temperament, Tuning};

use super::FlueVoice;
use crate::libc_rand::CRand;
use library::instrument::organ::{Pipe, Stop};

/// The air the pipes speak in: constants of the program, the same for
/// every organ (the trial's instrument model sets them in its constructor;
/// they are not in the data).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Air {
    /// Density ρ, kg/m³.
    pub density: f32,
    /// Speed of sound c, m/s.
    pub sound_speed: f32,
    /// Dynamic viscosity μ, Pa·s.
    pub viscosity: f32,
    /// Specific heat c_p, thermal conductivity κ and the ratio of specific
    /// heats γ (inferred names; read only by the reed's bore solver).
    pub specific_heat: f32,
    pub thermal_conductivity: f32,
    pub heat_capacity_ratio: f32,
}

/// The program's air.
pub const AIR: Air = Air {
    density: 1.2255988121032715,
    sound_speed: 340.4288330078125,
    viscosity: 1.782298022590112e-05,
    specific_heat: 240.0,
    thermal_conductivity: 0.006055614911019802,
    heat_capacity_ratio: 1.4019999504089355,
};

/// The attack noise's seed base: a stop's pipes take this plus the number
/// of stops of the same code before it in its division.
pub const NOISE_SEED_BASE: u32 = 845_213;

/// Why a voice cannot be built.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SetupError {
    #[error("the stop is not a flue")]
    NotFlue,
    #[error("the key is outside the stop's compass")]
    OutsideCompass,
    #[error("the stop has more than two oversampling keys")]
    OversamplingKeys,
    #[error("the table jet (model 3) is not ported; no factory stop uses it")]
    TableJet,
    #[error("the Bernoulli loss is negative")]
    NegativeBernoulli,
    #[error("a regime law above 3")]
    RegimeLaw,
    #[error("a custom noise band has an unknown filter kind")]
    FilterKind,
    #[error("the mouth filter's kind is not 0 or 1")]
    MouthFilter,
    #[error("the wind source is not 0, 1 or 2")]
    WindSource,
    #[error("the internal block is not a multiple of 4 frames")]
    BlockLength,
    #[error("a jet table's scale is not finite (the windway jet's gain table: 0/0)")]
    TableScale,
    #[error("the pipe is invalid: its modes, autotune or jet delay failed")]
    InvalidPipe,
    #[error(transparent)]
    Curve(#[from] curve::CurveReadError),
    #[error(transparent)]
    Pitch(#[from] pitch::PitchError),
    #[error(transparent)]
    AutoTune(#[from] AutoTuneError),
}

/// A ready voice for one key of a library flue stop: its model built and
/// configured.
pub fn build_voice(stop: &Stop, key_index: u32, cx: &PipeContext, rand: &mut CRand) -> Result<FlueVoice, SetupError> {
    let Pipe::Flue(flue) = &stop.pipe else { return Err(SetupError::NotFlue) };
    let model = PipeModel::build(stop, flue, key_index, cx)?;
    configure::configure(&model, rand)
}
