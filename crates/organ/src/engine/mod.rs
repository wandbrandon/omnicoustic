//! The organ engine around the pipes: from MIDI in to audio out.
//! research/organ/notes/engine-port.md lists each ported
//! function, its address and its proof.
//!
//! * Blocks: the host hands 256-frame blocks; the engine renders 64-frame
//!   internal blocks, and the events that fall in a block are handled at
//!   their sample offset in it before it renders.
//! * [`keyboard`](crate::engine::keyboard): keys, couplers, mono couplers, crescendo, Tutti and
//!   combinations into one bit per (rank, key); the engine diffs it
//!   against the pipes sounding and starts and stops [`voices`](crate::engine::voices).
//! * [`pipes`](crate::engine::pipes): the interface pipe setups plug into ([`PipeBuilder`](crate::engine::pipes::PipeBuilder)).
//! * Per block: the voices' housekeeping, the [`tremulant`](crate::engine::tremulant)s, the pipes,
//!   the [`division`](crate::engine::division) buses (delay lines, case resonance, EQ), then the
//!   [`output`](crate::engine::output) stage (reverb stage, mixer, master gain, limiter, safety).
//!
//! * [`noise`](crate::engine::noise): the key, stop, coupler and ambient noises, mixed into the
//!   division buses' noise lines; [`reverb`](crate::engine::reverb): the room on the send bus.

// `midi` and `registration` are the interface beside the engine itself; the
// rest is public for the oracle tests only.
#[doc(hidden)]
pub mod division;
#[doc(hidden)]
pub mod keyboard;
pub mod midi;
#[doc(hidden)]
pub mod noise;
#[doc(hidden)]
pub mod output;
#[doc(hidden)]
pub mod pipes;
#[doc(hidden)]
pub mod placement;
pub mod registration;
#[doc(hidden)]
pub mod reverb;
#[doc(hidden)]
pub mod setup;
#[doc(hidden)]
pub mod spatial;
#[doc(hidden)]
pub mod tremulant;
#[doc(hidden)]
pub mod upsample;
#[doc(hidden)]
pub mod voices;

use dsp::math::db_to_gain;
use dsp::signal::ramp::Exp;
use library::instrument::organ::Organ;
use library::preset::organ::OrganPreset;
use threads::pool::{Pool, Work};
use threads::priority::Priority;

use crate::swell::SwellFilter;

pub use crate::generator::PipeSynth;
pub use crate::libc_rand::CRand;
pub use division::DivisionBuffers;
pub use keyboard::Console;
pub use output::{OutputStage, ReverbStage};
pub use pipes::{BuildError, BuiltPipe, LibraryPipes, PipeBuilder, PipeOutput, PipeRequest, PipeVoice, TuneCaches};
pub use placement::{PipeSite, Placement, PlacementError};
pub use setup::{Rank, SetupError};
pub use spatial::{SpatialDiffuser, SpatialError};
pub use tremulant::{TREMULANTS, TremulantGenerator, TremulantSettings};
pub use voices::{DEFAULT_POLYPHONY, Pipe, Voices};

use std::sync::Arc;
use std::time::Instant;
use voices::Generator;

/// Frames per internal block.
pub const BLOCK: usize = 64;
/// Frames per host block in an offline render.
pub const HOST_BLOCK: usize = 256;
/// The output peak below which an engine with nothing sounding goes silent.
const SILENCE_PEAK: f32 = 1e-6;
/// The threads the pipes render on when the count is left open: one per
/// core, at most this many.
pub const DEFAULT_THREADS: usize = 4;
/// Pipes that can render on the pool in one block, for each pipe of the
/// polyphony: the sounding ones and those fading out under them. Beyond
/// that the caller renders the rest itself.
const JOBS_PER_VOICE: usize = 4;

/// What draws a tremulant: its own switch (the console's, a combination's)
/// and the crescendo's stage. It runs while either does.
///
/// General Cancel clears the switch and leaves the crescendo's draw, as the
/// pedal stays where it is; whether the original does the same is not
/// checked against the trial (no MIDI mapping reaches both).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct TremulantDrawn {
    switch: bool,
    crescendo: bool,
}

impl TremulantDrawn {
    fn on(self) -> bool {
        self.switch || self.crescendo
    }
}

/// One pipe's block, as the pool takes it: the pipe's generator, away from
/// its pipe while it renders.
struct PipeJob {
    generator: Generator,
    pipe: usize,
    wind: Arc<[f32]>,
}

impl Work for PipeJob {
    fn run(&mut self) {
        self.generator.render_block(&self.wind);
    }
}

/// The threads the pipes render on, and the jobs that carry them there.
struct Helpers {
    pool: Pool<PipeJob>,
    /// Jobs standing by, each holding an idle generator.
    spare: Vec<PipeJob>,
    /// This block's.
    jobs: Vec<PipeJob>,
}

/// What the console is told to do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    NoteOn {
        keyboard: usize,
        key: u32,
        velocity: f32,
    },
    NoteOff {
        keyboard: usize,
        key: u32,
    },
    Stop {
        keyboard: usize,
        slot: usize,
        on: bool,
    },
    Coupler {
        index: usize,
        on: bool,
    },
    MonoCoupler {
        index: usize,
        on: bool,
    },
    Tremulant {
        index: usize,
        on: bool,
    },
    Expression {
        swell_box: usize,
        value: f32,
    },
    Crescendo {
        value: f32,
    },
    /// The preset's volume, in dB: the master gain glides to it.
    Volume {
        db: f32,
    },
    Tutti {
        on: bool,
    },
    GeneralCancel,
    Combination {
        bank: usize,
        combination: usize,
    },
    Sustain {
        value: f32,
    },
    Sostenuto {
        value: f32,
    },
    Hold {
        on: bool,
    },
    AllNotesOff,
    /// Every key of one keyboard is let go.
    KeyboardOff {
        keyboard: usize,
    },
}

/// An action at a sample position of the render.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Event {
    pub frame: u64,
    pub action: Action,
}

/// Why an engine could not be made.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Setup(#[from] SetupError),
    #[error("a pipe cannot be built: {0}")]
    Pipe(#[from] BuildError),
    #[error("the pipes cannot be placed: {0}")]
    Placement(#[from] PlacementError),
    #[error(transparent)]
    Spatial(#[from] SpatialError),
    #[error("the noises cannot be set up: {0}")]
    Noise(#[from] noise::NoiseError),
    #[error("the reverb cannot be set up: {0}")]
    Reverb(#[from] reverb::ReverbError),
    #[error("no engine rate for a host at {0} Hz (hosts from 44.1 kHz up are played)")]
    Rate(f32),
}

/// How an engine is set up beyond the preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EngineOptions {
    /// Keep the demo's muted keys ([`crate::generator::trial_muted`])
    /// silent as the trial does: its pipes there are never built, draw no
    /// `rand()` values and ignore their notes. Off by default: those keys
    /// sound. Switched on to compare with the trial or the original.
    pub trial_mute: bool,
}

/// The organ engine.
pub struct OrganEngine {
    pub preset: OrganPreset,
    /// The rate the pipes and the room run at: the host's, or for a host
    /// above 48 kHz that rate over [`Self::upsampling`].
    pub sample_rate: f32,
    /// How many host frames the output stage makes of each engine frame.
    pub upsampling: u32,
    pub ranks: Vec<Rank>,
    pub console: Console,
    /// Per rank, per key: the bits the pipes sound by (the engine's copy
    /// of the matrix).
    sounding: Vec<Vec<bool>>,
    pub voices: Voices,
    pub tremulants: TremulantGenerator,
    pub divisions: DivisionBuffers,
    pub noises: noise::NoiseGenerators,
    pub output: OutputStage,
    /// The wind each pipe reads: a block of zeros (no writer of the wind
    /// controllers' buffer exists in 2.1.2; runtime.md).
    wind: Arc<[f32]>,
    /// Where the pipes render side by side; none: one after another.
    helpers: Option<Helpers>,
    /// Per tremulant: its switch, and the crescendo stage's draw.
    tremulant_drawn: [TremulantDrawn; TREMULANTS],
    /// Host frames rendered.
    clock: u64,
    /// Set once nothing sounds and the output is below [`SILENCE_PEAK`]:
    /// blocks then render nothing, and the tremulants stand still, until
    /// the next event.
    silent: bool,
    trial_mute: bool,
}

impl std::fmt::Debug for OrganEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrganEngine").finish_non_exhaustive()
    }
}

impl OrganEngine {
    /// Sets `preset` up on `organ` for a host at `host_rate`, every pipe
    /// from `builder`.
    ///
    /// # Errors
    ///
    /// [`EngineError::Rate`] for a host below 44.1 kHz; [`EngineError::Setup`] for a preset with too many keyboards
    /// or slots, a style or stop the organ lacks, a stop whose compass runs backwards, or an unknown equalizer
    /// band or output mode; and the pipe, placement, spatial, noise or reverb failures the builder and the
    /// organ's tables can raise.
    pub fn new(
        organ: &Organ,
        preset: &OrganPreset,
        host_rate: f32,
        builder: &dyn PipeBuilder,
    ) -> Result<Self, EngineError> {
        Self::with_options(organ, preset, host_rate, builder, EngineOptions::default())
    }

    /// [`Self::new`] with options.
    ///
    /// # Errors
    ///
    /// The same as [`Self::new`].
    pub fn with_options(
        organ: &Organ,
        preset: &OrganPreset,
        host_rate: f32,
        builder: &dyn PipeBuilder,
        options: EngineOptions,
    ) -> Result<Self, EngineError> {
        let ranks = setup::resolve_ranks(organ, preset)?;
        Self::with_ranks(organ, preset, host_rate, builder, &ranks, options)
    }

    fn with_ranks<'a>(
        organ: &'a Organ,
        preset: &'a OrganPreset,
        host_rate: f32,
        builder: &dyn PipeBuilder,
        ranks: &'a [Rank],
        options: EngineOptions,
    ) -> Result<Self, EngineError> {
        let (sample_rate, upsampling) = upsample::engine_rate(host_rate).ok_or(EngineError::Rate(host_rate))?;
        let console = Console::new(preset, ranks, sample_rate);
        // The requests in configure order, and the pass's rand() length.
        let mut requests = Vec::new();
        for rank in ranks {
            for key in rank.keys() {
                requests.push((rank, key));
            }
        }
        let request = |rank: &'a Rank, key: u32| PipeRequest {
            organ,
            preset,
            rank,
            stop: &organ.stops[rank.stop],
            slot: setup::slot(preset, rank),
            key,
            sample_rate,
            block: BLOCK,
            output_channels: 2,
            trial_mute: options.trial_mute,
        };
        // Every request in configure order, for the builder to prepare
        // (in parallel, if it can) before it is asked for draws, sites and
        // pipes.
        let all: Vec<PipeRequest> = requests.iter().map(|&(r, k)| request(r, k)).collect();
        builder.prepare(&all);
        let pipe_draws: u64 = requests.iter().map(|&(r, k)| u64::from(builder.draws(&request(r, k)))).sum();
        // The pass ends with the noises' draws (runtime.md).
        let pass = TREMULANTS as u64 + pipe_draws + noise::rand_draws(organ, preset);
        // The second configure pass is the one that plays.
        let mut rand = CRand::after(pass);
        let seeds = [rand.draw(), rand.draw(), rand.draw(), rand.draw()];
        let fade = (sample_rate * 0.05) as u32;
        // Where the pipes stand, when the builder says what that needs:
        // the placement then sets every pipe's delays and gains.
        let sites: Option<Vec<Vec<PipeSite>>> =
            ranks.iter().map(|rank| rank.keys().map(|key| builder.site(&request(rank, key))).collect()).collect();
        let placement = match sites {
            Some(sites) => Some(Placement::new(organ, preset, ranks, &sites, sample_rate, 2)?),
            None => None,
        };
        let mut pipes = Vec::with_capacity(requests.len());
        let mut rank_start = Vec::with_capacity(ranks.len());
        for (r, rank) in ranks.iter().enumerate() {
            rank_start.push(pipes.len());
            for key in rank.keys() {
                let built = builder.build(&request(rank, key), &mut rand)?;
                let outputs = placement.as_ref().and_then(|p| p.outputs(ranks, r, key)).unwrap_or(&built.outputs);
                let mut pipe = Pipe::new(built.voice, key, built.channels, outputs, BLOCK, fade);
                pipe.division = rank.division;
                pipe.slot = rank.slot;
                pipe.kind = rank.kind;
                pipe.tremulant = rank.tremulant;
                pipe.swell_box = rank.swell_box;
                pipe.gain_db = built.gain_db;
                pipe.set_trial_mute(options.trial_mute);
                if let Some(b) = rank.swell_box
                    && let Some(params) = preset.expression.get(b)
                {
                    let pedal = preset.registration.expression_pedals.get(b).copied().unwrap_or(1.0);
                    pipe.generator.swell = Some(swell_filter(params, b, built.channels, sample_rate, pedal));
                }
                pipes.push(pipe);
            }
        }
        let voices = Voices::new(pipes, rank_start);
        let settings: [TremulantSettings; TREMULANTS] = std::array::from_fn(|i| {
            let t = preset.tremulants.get(i);
            TremulantSettings {
                rate_hz: t.map_or(0.0, |t| t.rate_hz),
                amplitude: t.map_or(0.0, |t| t.amplitude),
                skew: t.map_or(0.0, |t| t.skew),
                shape: t.map_or(0.0, |t| t.shape),
                on: preset.registration.tremulants.get(i).copied().unwrap_or(false),
            }
        });
        let tremulants = TremulantGenerator::new(
            &settings,
            organ.tremulant_jitter.amplitude,
            organ.tremulant_jitter.rate,
            sample_rate,
            BLOCK,
            seeds,
        );
        // The noises draw their seeds after the pipes'.
        let noises = noise::NoiseGenerators::new(organ, preset, &console, sample_rate, BLOCK, &mut rand)?;
        let mut divisions = DivisionBuffers::new(organ, preset, &voices, sample_rate, BLOCK)?;
        divisions.noise = placement.as_ref().map(|p| noise::NoiseLines::new(p, BLOCK));
        let output = OutputStage::new(organ, preset, host_rate, BLOCK, upsampling)?;
        let sounding = ranks.iter().map(|r| vec![false; r.len()]).collect();
        let mut engine = OrganEngine {
            preset: preset.clone(),
            sample_rate,
            upsampling,
            ranks: ranks.to_vec(),
            console,
            sounding,
            voices,
            tremulants,
            divisions,
            noises,
            output,
            wind: vec![0.0; BLOCK].into(),
            helpers: None,
            tremulant_drawn: settings.map(|s| TremulantDrawn { switch: s.on, crescendo: false }),
            clock: 0,
            silent: false,
            trial_mute: options.trial_mute,
        };
        // Pipes drawn by the registration without a key (none) and the
        // matrix as built.
        engine.sync_pipes(0, 0.5);
        Ok(engine)
    }

    /// Plays the preset's room from `rooms` (the library's organ rooms,
    /// [`library::Library::organ_rooms`]) when its reverb is on.
    ///
    /// # Errors
    ///
    /// [`EngineError::Reverb`] when the reverb is on and the preset's room is not among `rooms`, is not a
    /// synthesised room, or its impulse responses cannot be synthesised or loaded into the convolver.
    pub fn set_rooms(&mut self, rooms: &[library::Room]) -> Result<(), EngineError> {
        let room = reverb::OrganRoom::new(rooms, &self.preset, self.sample_rate, BLOCK)?;
        self.output.set_room(room);
        Ok(())
    }

    /// Renders the pipes on `threads` threads, the caller's among them (0:
    /// one per core, at most [`DEFAULT_THREADS`]), as the original does;
    /// with one, the default, they render one after another. The helpers
    /// run at `priority`: the caller waits for them, so a stream on an
    /// audio thread needs [`Priority::Audio`]. The samples are the same
    /// however many threads render them.
    pub fn set_threads(&mut self, threads: usize, priority: Priority) {
        let threads = match threads {
            0 => std::thread::available_parallelism().map_or(1, std::num::NonZero::get).min(DEFAULT_THREADS),
            n => n,
        };
        self.helpers = (threads > 1).then(|| {
            let jobs = (self.voices.polyphony * JOBS_PER_VOICE).min(self.voices.pipes.len());
            let spare = || PipeJob { generator: voices::idle_generator(), pipe: 0, wind: self.wind.clone() };
            Helpers {
                pool: Pool::new(threads, jobs, priority),
                spare: (0..jobs).map(|_| spare()).collect(),
                jobs: Vec::with_capacity(jobs),
            }
        });
    }

    /// Says no block follows until `next_block`: live, the helper threads
    /// sleep until shortly before it.
    pub fn rest(&self, next_block: Instant) {
        if let Some(helpers) = &self.helpers {
            helpers.pool.rest(next_block);
        }
    }

    /// The sounding pipes' block, each into its generator's output.
    fn render_pipes(&mut self) {
        let Some(helpers) = self.helpers.as_mut().filter(|_| self.voices.active.len() > 1) else {
            for &i in &self.voices.active {
                self.voices.pipes[i].generator.render_block(&self.wind);
            }
            return;
        };
        // Each pipe's generator goes to the pool in a job and comes back
        // to its pipe; what the jobs cannot hold renders here.
        for &i in &self.voices.active {
            match helpers.spare.pop() {
                Some(mut job) => {
                    std::mem::swap(&mut job.generator, &mut self.voices.pipes[i].generator);
                    job.pipe = i;
                    helpers.jobs.push(job);
                }
                None => self.voices.pipes[i].generator.render_block(&self.wind),
            }
        }
        helpers.pool.run(&mut helpers.jobs);
        for mut job in helpers.jobs.drain(..) {
            std::mem::swap(&mut job.generator, &mut self.voices.pipes[job.pipe].generator);
            helpers.spare.push(job);
        }
    }

    /// Host frames rendered so far: the frame the next block starts at,
    /// which events are placed against.
    pub fn clock(&self) -> u64 {
        self.clock
    }

    /// Host frames per internal block: what [`Self::render`] takes
    /// multiples of.
    pub fn block(&self) -> usize {
        BLOCK * self.upsampling as usize
    }

    /// Whether a pipe or a noise is sounding (the room may still ring
    /// after they stop).
    pub fn sounding(&self) -> bool {
        !self.voices.active.is_empty() || self.noises.playing()
    }

    /// The parts of the path that are bypassed, for a renderer to report.
    pub fn bypassed(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.divisions.noise.is_none() {
            out.push("the key, stop, coupler and ambient noises (unplaced: no pipe sites)");
        }
        if matches!(self.output.reverb, ReverbStage::WetBypassed) {
            out.push("the reverb's room (no organ rooms given)");
        }
        out
    }

    /// The diff pass: pipes whose bit
    /// changed start or stop, rank by rank, keys ascending.
    fn sync_pipes(&mut self, offset: u32, velocity: f32) {
        for r in 0..self.ranks.len() {
            for k in 0..self.sounding[r].len() {
                let want = self.console.matrix.bits[r][k];
                if want == self.sounding[r][k] {
                    continue;
                }
                let pipe = self.voices.rank_start[r] + k;
                if want {
                    self.voices.pipe_on(pipe, offset, velocity);
                } else {
                    self.voices.pipe_off(pipe, offset);
                }
                self.sounding[r][k] = want;
            }
        }
    }

    /// Handles one action at `offset` in the block.
    fn handle(&mut self, action: Action, offset: u32) {
        let mut velocity = 0.5;
        let o = offset as i32;
        match action {
            Action::NoteOn { keyboard, key, velocity: v } => {
                if (self.trial_mute && crate::generator::trial_muted(key as i32)) || keyboard >= setup::KEYBOARDS {
                    return;
                }
                velocity = v;
                self.console.keys.note_on(keyboard, key, o);
                self.console.refresh();
            }
            Action::NoteOff { keyboard, key } => {
                if (self.trial_mute && crate::generator::trial_muted(key as i32)) || keyboard >= setup::KEYBOARDS {
                    return;
                }
                self.console.keys.note_off(keyboard, key, o);
                self.console.refresh();
            }
            Action::Stop { keyboard, slot, on } => {
                if self.console.matrix.set_stop(keyboard, slot, on) {
                    self.console.refresh();
                }
            }
            Action::Coupler { index, on } => {
                self.console.keys.set_coupler(index, on);
                self.console.refresh();
            }
            Action::MonoCoupler { index, on } => {
                self.console.keys.set_mono_coupler(index, on);
                self.console.refresh();
            }
            Action::Tremulant { index, on } => self.set_tremulant(index, on),
            // A pedal's place is 0 to 1; anything else (a NaN too) is held to it.
            Action::Expression { swell_box, value } => self.voices.set_expression(swell_box, pedal(value)),
            Action::Volume { db } => self.output.set_volume(db, self.sample_rate),
            Action::Crescendo { value } => {
                if let Some(draw) = self.console.set_crescendo(pedal(value)) {
                    for (i, on) in draw.into_iter().enumerate() {
                        if let Some(on) = on {
                            self.tremulant_drawn[i].crescendo = on;
                            self.apply_tremulant(i);
                        }
                    }
                }
            }
            Action::Tutti { on } => {
                self.console.matrix.tutti = on;
                self.console.refresh();
            }
            Action::GeneralCancel => {
                self.console.general_cancel();
                for i in 0..TREMULANTS {
                    self.set_tremulant(i, false);
                }
            }
            Action::Combination { bank, combination } => {
                let tremulants = self.console.recall(&self.preset, bank, combination);
                for (i, t) in tremulants.into_iter().enumerate() {
                    if let Some(on) = t {
                        self.set_tremulant(i, on);
                    }
                }
            }
            Action::Sustain { value } => {
                self.console.keys.set_sustain(value);
                self.console.refresh();
            }
            Action::Sostenuto { value } => {
                self.console.keys.set_sostenuto(value);
                self.console.refresh();
            }
            Action::Hold { on } => {
                self.console.keys.set_hold(on);
                self.console.refresh();
            }
            Action::AllNotesOff => {
                self.console.keys.release_all();
                self.console.refresh();
            }
            Action::KeyboardOff { keyboard } => {
                self.console.keys.release_keyboard(keyboard, o);
                self.console.refresh();
            }
        }
        self.sync_pipes(offset, velocity);
        self.noises.sync(&self.console, offset);
    }

    /// A tremulant's own switch (event 0x10, combinations, general
    /// cancel).
    fn set_tremulant(&mut self, index: usize, on: bool) {
        if index >= TREMULANTS {
            return;
        }
        self.tremulant_drawn[index].switch = on;
        self.apply_tremulant(index);
    }

    /// Starts or stops a tremulant's LFO as it is now drawn; the pipes
    /// that read it see that at their next block.
    fn apply_tremulant(&mut self, index: usize) {
        self.tremulants.set_on(index, self.tremulant_drawn[index].on());
    }

    /// One internal block. While the engine is silent only the keys' clock
    /// moves: the output keeps its last block, which is below
    /// [`SILENCE_PEAK`].
    fn render_block(&mut self) {
        if !self.silent {
            self.voices.begin_block();
            self.tremulants.render();
            for &i in &self.voices.active {
                let pipe = &mut self.voices.pipes[i];
                if let Some(t) = pipe.tremulant {
                    pipe.generator.tremulant.data.copy_from_slice(self.tremulants.channel(t));
                    pipe.generator.tremulant_on = self.tremulant_drawn[t].on();
                }
            }
            self.render_pipes();
            if let Some(lines) = &mut self.divisions.noise {
                self.noises.render(lines);
            }
            self.divisions.render(&mut self.voices);
            self.voices.end_block();
            self.noises.end_block();
            self.output.render(&self.divisions);
            if !self.sounding() && self.output.peak < SILENCE_PEAK {
                self.silent = true;
            }
        }
        self.console.keys.clock = self.console.keys.clock.wrapping_add(BLOCK as i32);
    }

    /// Renders one host block of `left.len()` frames (a multiple of
    /// [`Self::block`]), handling `events` (sorted by frame, in host
    /// frames) that fall in them at their sample offsets. Any event ends a
    /// silence. The output's meter starts over after the call. Returns how
    /// many events were used.
    pub fn render(&mut self, events: &[Event], left: &mut [f32], right: &mut [f32]) -> usize {
        let block = self.block();
        debug_assert!(left.len().is_multiple_of(block) && left.len() == right.len(), "whole blocks, both sides alike");
        let mut used = 0;
        for (l, r) in left.chunks_mut(block).zip(right.chunks_mut(block)) {
            let end = self.clock + block as u64;
            while used < events.len() && events[used].frame < end {
                let offset = events[used].frame.saturating_sub(self.clock) / u64::from(self.upsampling);
                self.silent = false;
                self.handle(events[used].action, offset.min(BLOCK as u64 - 1) as u32);
                used += 1;
            }
            self.render_block();
            l.copy_from_slice(&self.output.out[0][..l.len()]);
            r.copy_from_slice(&self.output.out[1][..r.len()]);
            self.clock = end;
        }
        self.output.reset_meter();
        used
    }
}

/// A pedal's place as the console takes it: 0 to 1, and 0 for a NaN.
fn pedal(value: f32) -> f32 {
    value.max(0.0).min(1.0)
}

/// A pipe's swell filter for expression box `swell_box`
/// (configured with the box's settings, then
/// setValue at the pedal's position).
fn swell_filter(
    params: &library::preset::organ::ExpressionBox,
    swell_box: usize,
    channels: usize,
    sample_rate: f32,
    pedal: f32,
) -> SwellFilter {
    let period = 1.0 / sample_rate;
    let omega = ((period as f64) * std::f64::consts::TAU * (params.shelf_hz as f64)) as f32;
    let (sine, cosine) = omega.sin_cos();
    let mut filter = SwellFilter {
        states: vec![[0.0; 4]; channels],
        swell_box: swell_box as u64,
        sample_rate,
        sample_period: period,
        gain_closed: db_to_gain(params.gain_closed_db),
        gain_open: db_to_gain(params.gain_open_db),
        shelf_closed: db_to_gain(params.shelf_gain_closed_db),
        shelf_open: db_to_gain(params.shelf_gain_open_db),
        shelf_target: 0.0,
        shelf_aimed: 0.0,
        shelf: Exp::new(1.0),
        gain_target: 0.0,
        gain_aimed: 0.0,
        gain: Exp::new(1.0),
        glide_time: 1.0 / 12.0,
        coefficients: [0.0; 5],
        alpha: sine / params.shelf_q,
        cosine,
        sine,
        q: params.shelf_q,
    };
    filter.set_value(pedal, false);
    filter
}
