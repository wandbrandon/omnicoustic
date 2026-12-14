//! Building pipe voices: the interface the flue setup (and the reed's,
//! later) plugs into, and [`LibraryPipes`], which builds a preset's flue
//! pipes from the library.
//!
//! The engine asks a [`PipeBuilder`] for every pipe of every rank, in the
//! original's configure order (rank by rank, keys ascending), before the
//! first block. A built pipe is its voice ([`PipeVoice`]: the render-side
//! [`PipeSynth`] plus the slots the engine's note handling calls) and its
//! placement: for each division output channel and each pipe channel, the
//! delay into the division line and the gains into the dry and reverb
//! buses (the trial's PipeGenerator +0x78, +0x90 and +0xa8, set from the
//! pipe's position and the microphones by the builder passes after
//! `ModeledPipeFlue::build`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use library::instrument::organ::{Organ, Pipe, Stop};
use library::preset::organ::{OrganPreset, Slot};
use rayon::prelude::*;

use super::placement::{PipeSite, pipe_channels};
use super::setup::Rank;
use crate::audio::AudioBuf;
use crate::flue::setup::cache::AutoTuneCache;
use crate::flue::setup::{AIR, PipeContext, PipeModel, SetupError, Tuning, configure};
use crate::generator::{PipeSynth, trial_muted};
use crate::libc_rand::CRand;
use crate::reed::setup::{ReedModel, cache::TuneCache, configure as reed_configure};

/// A pipe voice as the engine drives it: the render slots of
/// [`PipeSynth`] and the note slots. An engine is built on one thread and
/// rendered on another, so its voices are `Send`.
pub trait PipeVoice: PipeSynth + Send {
    /// Slot 2: the note starts at `offset` samples into the block;
    /// `retrigger` when it was still sounding.
    fn note_on(&mut self, offset: u32, velocity: f32, retrigger: bool);
    /// Slot 3: the note ends at `offset`; false when the pipe stopped at
    /// once (the engine then resets it).
    fn note_off(&mut self, offset: u32) -> bool;
    /// Slot 4: seconds since the note began, which the voice-steal score
    /// reads.
    fn age(&self) -> f32;
}

impl<T: PipeVoice + ?Sized> PipeSynth for Box<T> {
    fn set_wind(&mut self, wind: &[f32]) {
        (**self).set_wind(wind);
    }
    fn render(&mut self, tremulant: &crate::audio::AudioBuf, tremulant_on: bool) {
        (**self).render(tremulant, tremulant_on);
    }
    fn output(&mut self, out: &mut crate::audio::AudioBuf) {
        (**self).output(out);
    }
    fn is_finished(&self) -> bool {
        (**self).is_finished()
    }
    fn is_dead(&self) -> bool {
        (**self).is_dead()
    }
    fn reset(&mut self) {
        (**self).reset();
    }
}

/// Where one pipe channel goes on one division output channel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PipeOutput {
    /// Samples of delay into the division line.
    pub delay: u32,
    /// Gain into the dry bus.
    pub dry: f32,
    /// Gain into the reverb send bus.
    pub send: f32,
}

/// A built pipe.
pub struct BuiltPipe {
    pub voice: Box<dyn PipeVoice>,
    /// The voice's output channels (1 or 2).
    pub channels: usize,
    /// `outputs[c][k]`: pipe channel k onto division output channel c.
    pub outputs: Vec<Vec<PipeOutput>>,
    /// The pipe's gain in dB, as the steal score reads it.
    pub gain_db: f32,
}

impl std::fmt::Debug for BuiltPipe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuiltPipe").finish_non_exhaustive()
    }
}

/// What the builder is given for one pipe.
#[derive(Debug)]
pub struct PipeRequest<'a> {
    pub organ: &'a Organ,
    pub preset: &'a OrganPreset,
    pub rank: &'a Rank,
    pub stop: &'a Stop,
    pub slot: &'a Slot,
    /// The MIDI key.
    pub key: u32,
    pub sample_rate: f32,
    /// Frames per internal block (64).
    pub block: usize,
    /// Division output channels (2).
    pub output_channels: usize,
    /// The trial's mute of the demo's keys is on ([`super::EngineOptions`]):
    /// a pipe on those keys is not built and draws nothing.
    pub trial_mute: bool,
}

/// Why a pipe could not be built.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{stop} (key {key}): {reason}")]
pub struct BuildError {
    pub stop: String,
    pub key: u32,
    pub reason: String,
}

/// Builds pipe voices.
pub trait PipeBuilder {
    /// Called once with every pipe of the preset, in configure order,
    /// before [`Self::draws`], [`Self::site`] and [`Self::build`]: a
    /// builder with expensive work that does not depend on the random
    /// draws does it here, in parallel if it can. Nothing by default.
    fn prepare(&self, _requests: &[PipeRequest]) {}

    /// How many `rand()` values configuring this pipe draws (a flue pipe
    /// one, two with transient jets; a reed none), so the engine can place
    /// the tremulants' draws before them.
    fn draws(&self, request: &PipeRequest) -> u32;

    /// The pipe, drawing its `rand()` values from `rand`.
    fn build(&self, request: &PipeRequest, rand: &mut CRand) -> Result<BuiltPipe, BuildError>;

    /// What placing the pipe needs from its setup (its nominal pitch and,
    /// for an open flue, its open end's height), asked for every pipe
    /// before any is built. When every pipe has one, the engine places
    /// them all ([`super::placement`]) and their delays and gains replace
    /// [`BuiltPipe::outputs`]; `None` keeps the builder's own.
    fn site(&self, _request: &PipeRequest) -> Option<PipeSite> {
        None
    }
}

/// Which pipe: its rank's division and slot, the stop in the library and
/// the key.
type PipeId = (usize, usize, usize, u32);

fn id(request: &PipeRequest) -> PipeId {
    (request.rank.division, request.rank.slot, request.rank.stop, request.key)
}

/// The model a pipe is built from.
#[derive(Debug)]
enum Model {
    Flue(PipeModel),
    Reed(ReedModel),
}

/// What the engine asks of a pipe before the build.
#[derive(Debug)]
struct Prepared {
    model: Model,
    /// The pipe sounds nothing: it is on a muted key with the mute on, or
    /// its modes, autotune or jet delay failed (the trial does not build
    /// it).
    silent: bool,
    /// Whether the pipe's key is one the trial mutes (rule as in the
    /// original's build: the key, the folded key or the rounded nominal
    /// pitch).
    on_muted_key: bool,
}

impl Prepared {
    /// `rand()` values the pipe's configure takes: one for the chiff, if
    /// the pipe has one, and one for the noise; none for a pipe the trial
    /// does not build.
    fn configure_draws(&self) -> u32 {
        match &self.model {
            Model::Flue(model) if !self.silent => {
                1 + u32::from(model.chiff.drives(model.modes.frequency.len()).is_some())
            }
            _ => 0,
        }
    }

    /// How many of them come from the pass's sequence: a muted key's come
    /// from its own.
    fn draws(&self) -> u32 {
        if self.on_muted_key { 0 } else { self.configure_draws() }
    }
}

/// Pipes from the repository's library. Flue pipes are built with
/// [`PipeModel`] and [`configure`]; their autotunes run in parallel in
/// [`PipeBuilder::prepare`], through a cache keyed by the solver's input.
///
/// Reed pipes are built with [`ReedModel`] and [`reed_configure`], through
/// a [`TuneCache`]. A reed stop the setup cannot build (bore solver 2,
/// tongue model 1, aux modes 1 and 2, wind source 2: no factory style
/// reaches them) is refused, naming its stop, whether the preset draws it
/// or not. A reed whose bore, modes or autotune fail is invalid and silent,
/// as in the original.
///
/// The trial leaves the demo's muted keys out of the pipe network (no pipe,
/// no `rand()` draws). With [`PipeRequest::trial_mute`] off those keys
/// sound: their voices are built as any other's, from a `rand()` stream of
/// their own that starts far beyond the 9,454 draws of a trial run, so the
/// other pipes' draws are the trial's.
#[derive(Debug, Default)]
pub struct LibraryPipes {
    tunes: Arc<TuneCaches>,
    prepared: Mutex<HashMap<PipeId, Result<Arc<Prepared>, BuildError>>>,
}

/// The pipes' autotune results, each keyed by its solver's input: one set
/// serves every preset of an organ, so a preset set up again, or another
/// with the same stops, solves only what changed.
#[derive(Debug, Default)]
pub struct TuneCaches {
    flue: AutoTuneCache,
    reed: TuneCache,
}

/// Where the own `rand()` streams of the muted keys start in the sequence.
const MUTED_KEY_STREAM: u64 = 1 << 20;

impl LibraryPipes {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pipes whose autotunes come from, and go to, `tunes`.
    pub fn sharing(tunes: Arc<TuneCaches>) -> Self {
        LibraryPipes { tunes, prepared: Mutex::default() }
    }

    /// The autotune results held so far.
    pub fn cache(&self) -> &AutoTuneCache {
        &self.tunes.flue
    }

    fn error(request: &PipeRequest, reason: impl Into<String>) -> BuildError {
        BuildError { stop: request.stop.name.clone(), key: request.key, reason: reason.into() }
    }

    fn prepare_one(&self, request: &PipeRequest, tuning: &Tuning) -> Result<Arc<Prepared>, BuildError> {
        let cx = PipeContext {
            slot: request.slot,
            temperament: &request.preset.tuning.temperament_cents,
            tuning,
            constants: &request.organ.pipes,
            wind_source: 0,
            host_rate: request.sample_rate,
            host_frames: request.block as u32,
            noise_seed: request.rank.seed as u32,
            division: request.rank.division as u32,
            stop_slot: request.rank.slot as u32,
        };
        let key_index = request.key - request.stop.compass.low;
        let flue = match &request.stop.pipe {
            Pipe::Flue(flue) => flue,
            Pipe::Reed(reed) => return self.prepare_reed(request, reed, key_index, &cx),
        };
        let model = PipeModel::build_with(request.stop, flue, key_index, &cx, &|input| self.tunes.flue.run(input))
            .map_err(|e| Self::error(request, e.to_string()))?;
        let on_muted_key = [model.key as i32, model.folded_key as i32, model.nominal_pitch.round() as i32]
            .into_iter()
            .any(trial_muted);
        let silent = !model.valid || (request.trial_mute && on_muted_key);
        Ok(Arc::new(Prepared { model: Model::Flue(model), silent, on_muted_key }))
    }

    /// A reed pipe's model. A pipe that is invalid (no convergence) is a
    /// silent pipe.
    fn prepare_reed(
        &self,
        request: &PipeRequest,
        reed: &library::instrument::organ::Reed,
        key_index: u32,
        cx: &PipeContext,
    ) -> Result<Arc<Prepared>, BuildError> {
        let model = ReedModel::build_with(request.stop, reed, key_index, cx, &|input| self.tunes.reed.run(input))
            .map_err(|e| Self::error(request, e.to_string()))?;
        let on_muted_key = [model.key as i32, model.folded_key as i32, model.nominal_pitch.round() as i32]
            .into_iter()
            .any(trial_muted);
        let silent = !model.valid || (request.trial_mute && on_muted_key);
        Ok(Arc::new(Prepared { model: Model::Reed(model), silent, on_muted_key }))
    }

    fn lookup(&self, request: &PipeRequest) -> Result<Arc<Prepared>, BuildError> {
        let prepared = self.prepared.lock().unwrap_or_else(PoisonError::into_inner);
        match prepared.get(&id(request)) {
            Some(found) => found.clone(),
            None => Err(Self::error(request, "the pipe was not prepared")),
        }
    }
}

impl PipeBuilder for LibraryPipes {
    fn prepare(&self, requests: &[PipeRequest]) {
        let Some(first) = requests.first() else { return };
        let tuning = Tuning::new(first.preset.tuning.diapason_hz, first.preset.tuning.temperament);
        // Each pipe is independent: the results do not depend on how the
        // work is split over threads.
        let built: Vec<(PipeId, Result<Arc<Prepared>, BuildError>)> =
            requests.par_iter().map(|request| (id(request), self.prepare_one(request, &tuning))).collect();
        *self.prepared.lock().unwrap_or_else(PoisonError::into_inner) = built.into_iter().collect();
    }

    fn draws(&self, request: &PipeRequest) -> u32 {
        self.lookup(request).map_or(0, |p| p.draws())
    }

    fn site(&self, request: &PipeRequest) -> Option<PipeSite> {
        let prepared = self.lookup(request).ok()?;
        match &prepared.model {
            Model::Reed(reed) => Some(PipeSite { pitch: reed.nominal_pitch, open_end_m: None }),
            Model::Flue(model) => Some(PipeSite {
                pitch: model.nominal_pitch,
                open_end_m: (model.channels == 2)
                    .then(|| f64::from(AIR.sound_speed) / (model.fundamental + model.fundamental)),
            }),
        }
    }

    fn build(&self, request: &PipeRequest, rand: &mut CRand) -> Result<BuiltPipe, BuildError> {
        let prepared = self.lookup(request)?;
        let channels = match &prepared.model {
            Model::Flue(model) => model.channels as usize,
            Model::Reed(_) => pipe_channels(request.stop),
        };
        let outputs = vec![vec![PipeOutput { delay: 0, dry: 1.0, send: 0.0 }; channels]; request.output_channels];
        let model = match &prepared.model {
            Model::Reed(reed) => {
                let gain_db = reed.level_db as f32;
                if prepared.silent {
                    return Ok(BuiltPipe { voice: Box::new(SilentPipe), channels, outputs, gain_db });
                }
                // A reed draws no `rand()` values: its noises start from one
                // constant generator state.
                let mut voice = reed_configure::configure(reed).map_err(|e| Self::error(request, e.to_string()))?;
                voice.reset();
                return Ok(BuiltPipe { voice: Box::new(voice), channels, outputs, gain_db });
            }
            Model::Flue(model) => model,
        };
        let gain_db = model.level_db as f32;
        if prepared.silent {
            let voice = Box::new(SilentPipe);
            return Ok(BuiltPipe { voice, channels, outputs, gain_db });
        }
        // A muted key in the product takes its draws from a stream of its
        // own; every other pipe from the pass's.
        let mut own = CRand::after(
            MUTED_KEY_STREAM
                + 2 * ((((request.rank.stop * 4 + request.rank.division) * 20 + request.rank.slot) * 128) as u64
                    + u64::from(request.key)),
        );
        let stream = if prepared.on_muted_key { &mut own } else { rand };
        let mut drawn = *stream;
        let mut voice = configure::configure(model, &mut drawn).map_err(|e| match e {
            SetupError::TableScale => Self::error(request, "the windway jet cannot be configured (as in the original)"),
            e => Self::error(request, e.to_string()),
        })?;
        // The generator's configure ends with the voice reset (runtime.md:
        // the dump at its epilogue is "configured and reset").
        voice.reset();
        for _ in 0..prepared.configure_draws() {
            stream.draw();
        }
        debug_assert_eq!(
            stream.state(),
            drawn.state(),
            "{} key {}: configure drew a different number of values than the {} announced",
            request.stop.name,
            request.key,
            prepared.configure_draws()
        );
        Ok(BuiltPipe { voice: Box::new(voice), channels, outputs, gain_db })
    }
}

/// A pipe that holds no note and sounds nothing: the trial never builds
/// the pipes it stands for (invalid, or on a muted key).
pub(crate) struct SilentPipe;

impl PipeSynth for SilentPipe {
    fn set_wind(&mut self, _wind: &[f32]) {}
    fn render(&mut self, _tremulant: &AudioBuf, _tremulant_on: bool) {}
    fn output(&mut self, out: &mut AudioBuf) {
        out.zero();
    }
    fn is_finished(&self) -> bool {
        true
    }
    fn is_dead(&self) -> bool {
        true
    }
    fn reset(&mut self) {}
}

impl PipeVoice for SilentPipe {
    fn note_on(&mut self, _offset: u32, _velocity: f32, _retrigger: bool) {}
    fn note_off(&mut self, _offset: u32) -> bool {
        false
    }
    fn age(&self) -> f32 {
        0.0
    }
}
