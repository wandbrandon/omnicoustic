//! The reed pipe's set-up: from a library reed stop, a preset slot's
//! settings, the organ's constants, a tuning and a key to a pipe model
//! ([`model::ReedModel`]) and a configured voice, with no the trial data
//! involved.
//!
//! In order, leaf first: the bore's modes with their visco-thermal
//! losses ([`bore`]), their discretisation ([`discretize`]), the
//! autotune ([`autotune`]), the closure grains' noise spectrum
//! ([`spectrum`]) and the pipe's model ([`model`]).
//! research/organ/notes/reed-port-setup.md says how each is proven against
//! the original.

pub mod autotune;
pub mod bore;
pub mod cache;
pub mod configure;
pub mod discretize;
pub mod model;
pub mod spectrum;

pub use autotune::{TuneError, TuneInput, TuneResult};
pub use model::ReedModel;

use crate::flue::setup::curve::CurveReadError;
use crate::flue::setup::pitch::PitchError;

/// Why a reed model cannot be built.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SetupError {
    #[error("the stop is not a reed")]
    NotReed,
    #[error("the key is outside the stop's compass")]
    OutsideCompass,
    #[error("the stop has more than two oversampling keys")]
    OversamplingKeys,
    #[error("the bore is longer than 20 m")]
    BoreTooLong,
    #[error("a noise filter band has an unknown filter kind")]
    FilterKind,
    #[error("the pipe is invalid: its bore, modes or autotune failed")]
    InvalidPipe,
    #[error("the internal block is not a multiple of 4 frames")]
    BlockLength,
    #[error("the aux mode 1 and 2 excitations are not ported; no factory stop uses them")]
    AuxMode,
    #[error("the tongue follows the wind pressure (wind source 2), which needs the pressure table; not ported")]
    WindSource,
    #[error(transparent)]
    Curve(#[from] CurveReadError),
    #[error(transparent)]
    Pitch(#[from] PitchError),
    #[error(transparent)]
    Bore(#[from] bore::BoreError),
    #[error(transparent)]
    Discretize(#[from] discretize::DiscretizeError),
    #[error(transparent)]
    Tune(#[from] TuneError),
    #[error(transparent)]
    Spectrum(#[from] spectrum::SpectrumError),
}

use crate::flue::setup::PipeContext;
use crate::reed::ReedVoice;
use library::instrument::organ::{Pipe, Stop};

/// A ready voice for one key of a library reed stop: its model built and
/// configured. A pipe whose autotune does not converge is
/// [`SetupError::InvalidPipe`]: it stays silent, as in the original.
pub fn build_voice(stop: &Stop, key_index: u32, cx: &PipeContext) -> Result<ReedVoice, SetupError> {
    let Pipe::Reed(reed) = &stop.pipe else { return Err(SetupError::NotReed) };
    let model = ReedModel::build(stop, reed, key_index, cx)?;
    configure::configure(&model)
}
