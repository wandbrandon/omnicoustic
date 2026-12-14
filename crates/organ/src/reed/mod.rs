//! The reed pipe: a beating tongue coupled to a modal bore, ported from
//! the 2.1.2 trial and checked against the original machine code
//! (research/organ/notes/reed-port.md).
//!
//! Per internal sample the pipe
//!
//! 1. adds the pressure modulation to the mouth pressure and reads the
//!    bore's pressure at the reed from its modes;
//! 2. solves the flow through the tongue's gap against the bore's load
//!    (an implicit Bernoulli equation, r² + b·r = |X|, F = −sgn(X)·r²);
//! 3. advances the tongue (a mass–spring–damper driven by the flow: model
//!    2 a bilinear recursion, model 3 a trapezoidal one) and the flow
//!    through the shallot filter;
//! 4. drives each bore mode (a damped complex one-pole) with the flow and
//!    reads the radiated pressure out of them;
//! 5. retriggers the closure grain at each rising zero crossing of the
//!    opening, through a bank of resonances whose gains drift;
//! 6. writes the output through the onset fade and the gain envelope.
//!
//! Per block the wind (`ReedVoice::set_wind`) and the excitation
//! (`ReedVoice::render`) prepare the pressure, its modulation and the
//! noises. [`ReedVoice`] holds the whole state as plain fields, so the
//! set-up ([`setup`]) fills it.

mod bank;
mod envelope;
mod grains;
mod output;
mod render;
mod reset;
pub mod setup;
mod wind;

pub use bank::OscillatorBank;
pub use grains::{AuxMode, CROSSFADE_RATE, ClosureGrains};
pub use wind::PressureCurve;

use dsp::signal::one_pole::OnePole;
use dsp::signal::ramp::{Exp, Linear};

use crate::audio::AudioBuf;
use crate::decimator::{Decimator2, Decimator4};
use crate::filter_bank::FilterBank;
use crate::flue::{BlockBiquad, Clock, DemoMute, LinearUpsampler, Oversampling, Segment, Timing, WindSource};

/// The tongue models the output handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TongueModel {
    /// A recursion on the opening that needs no flow filter.
    #[default]
    First = 1,
    /// A bilinear three-level recursion.
    Bilinear = 2,
    /// A trapezoidal (position, velocity/ω) recursion whose parameters may
    /// follow the pressure.
    Trapezoidal = 3,
}

/// What the bore's modes are driven and read through. Every vector has
/// one entry per mode.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Bore {
    /// Each mode is a damped complex one-pole, c + i·s = r·e^{iθ}.
    pub rotation_cos: Vec<f32>,
    pub rotation_sin: Vec<f32>,
    /// How strongly the flow drives each mode's x and y.
    pub drive_x: Vec<f32>,
    pub drive_y: Vec<f32>,
    /// The bore's pressure at the reed, Σ tongue_y·y + tongue_x·x.
    pub tongue_y: Vec<f32>,
    pub tongue_x: Vec<f32>,
    /// The first tongue model's radiation (the derivative of the sum).
    pub monopole_y: Vec<f32>,
    pub monopole_x: Vec<f32>,
    /// The radiated pressure, Σ radiation_x·x + radiation_y·y.
    pub radiation_y: Vec<f32>,
    pub radiation_x: Vec<f32>,
    /// The modes' state: x(n), y(n) and the next sample's.
    pub x: Vec<f32>,
    pub y: Vec<f32>,
    pub x_next: Vec<f32>,
    pub y_next: Vec<f32>,
    /// The bore's characteristic impedance as the flow sees it, and the
    /// feed-through of the flow into the radiated pressure.
    pub impedance: f32,
    pub feed_through: f32,
}

/// The tongue's constants, set at configure.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Tongue {
    pub model: TongueModel,
    /// The tongue's angular frequency ω and quality factor Q.
    pub omega: f32,
    pub q: f32,
    /// The opening at rest.
    pub rest_opening: f32,
    /// ε of the soft-positive opening ½(h + √(h² + ε)).
    pub softness: f32,
    /// √(ω·coupling), the pressure scale of the trapezoidal model.
    pub coupling_root: f32,
    /// The tongue's coupling to the flow and the opening's gain.
    pub coupling: f32,
    pub opening_gain: f32,
    /// 1/Z (twice that in the first model).
    pub inverse_impedance: f32,
    /// The force the flow puts on the tongue.
    pub force_coupling: f32,
    /// The bilinear transform's gain.
    pub bilinear_gain: f32,
    /// The opening's scale in the implicit solve.
    pub opening_scale: f32,
    /// The rest term of the implicit solve.
    pub rest_coupling: f32,
    /// The implicit solve's gain k (the trapezoidal model rewrites it each
    /// sample).
    pub implicit_gain: f32,
    /// The bilinear recursion's two coefficients and the rest force.
    pub bilinear_a: f32,
    pub bilinear_b: f32,
    pub rest_force: f32,
}

/// The tongue's state.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TongueState {
    /// The first model's previous filtered reed term and radiation sum.
    pub previous_filtered: f32,
    pub previous_radiation: f32,
    /// The bilinear model's opening, previous and current (the trapezoidal
    /// model keeps its opening in `opening` too).
    pub opening_previous: f32,
    pub opening: f32,
    /// The trapezoidal model's position, its previous value and its
    /// velocity over ω.
    pub position: f32,
    pub position_previous: f32,
    pub velocity: f32,
}

/// The tongue's parameters per sample, which follow the pressure when the
/// wind source is `wind_source::CONTROLLER_TUNED`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TongueCurves {
    pub omega: Vec<f32>,
    pub opening_gain: Vec<f32>,
    pub coupling: Vec<f32>,
    pub q: Vec<f32>,
    pub softness: Vec<f32>,
}

/// The pressure map: low at wind 0, nominal at ½, high at 1.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PressureMap {
    pub low: f32,
    pub nominal: f32,
    pub nominal_inverse: f32,
    pub high: f32,
}

/// The note's pressure schedule: segments on the internal-sample clock
/// (see [`crate::flue::PressureEnvelope`] for their kinds).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Schedule {
    pub segments: Vec<Segment>,
    /// 1/crossfade length and the length in samples.
    pub crossfade_inverse: f32,
    pub crossfade_length: u64,
    /// A note event's pending offset into the next block, for the models
    /// whose events the wind applies.
    pub pending_on: Option<u32>,
    pub pending_off: Option<u32>,
    /// The note-off time while no release is scheduled.
    pub unreleased_off: u64,
}

/// The gain envelope's events in this block: the sample at which the
/// output gain ramps up (note-on) or down (note-off), and the ramps' lengths.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GainEvents {
    pub attack_frames: u32,
    pub release_frames: u32,
    /// The sample index in the block, if one is due.
    pub attack_at: Option<u32>,
    pub release_at: Option<u32>,
}

/// How the tremulant and the turbulence modulate the pressure.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WindModulation {
    /// The turbulence's depth.
    pub turbulence_depth: f32,
    /// The tremulant's depth, the frames its gain ramps over and the gain.
    pub tremulant_depth: f32,
    pub tremulant_frames: u32,
    pub tremulant_gain: Linear,
    /// The 700 Hz low-pass on the modulation.
    pub filter: OnePole,
    pub bank: OscillatorBank,
    /// The previous block's last gained tremulant sample, and the
    /// tremulant brought up to the internal rate.
    pub last_tremulant: f32,
    pub tremulant_upsampled: AudioBuf,
}

/// The noise added to the flow (A) and to the output (B): white noise
/// from one xorshift128, coloured, per host sample and, when oversampled,
/// interpolated up.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReedNoise {
    pub generator: dsp::rng::Xorshift128,
    /// The levels of A and B.
    pub flow_gain: f32,
    pub output_gain: f32,
    /// A's colouring before its filter bank: the biquad list.
    pub biquads: Vec<BlockBiquad>,
    pub flow_filter: FilterBank,
    pub output_filter: FilterBank,
    /// A and B per host sample, and per internal sample when oversampled.
    pub flow: AudioBuf,
    pub output: AudioBuf,
    pub flow_upsampled: AudioBuf,
    pub output_upsampled: AudioBuf,
    /// The last host sample of each before this block.
    pub flow_history: f32,
    pub output_history: f32,
}

/// A reed pipe voice (the trial's `ReedSynthesis`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReedVoice {
    /// The MIDI key.
    pub key: i32,
    /// The division and stop whose wind the pipe takes.
    pub division: u32,
    pub stop: u32,
    /// Where the pressure comes from.
    pub wind_source: WindSource,
    pub dead: bool,
    /// Host frames per block, the oversampling factor and its inverse, and
    /// internal frames per block.
    pub host_frames: u32,
    pub oversampling: Oversampling,
    pub oversampling_inverse: f32,
    pub frames: u32,
    /// fs, the internal sample rate, its square, the period and its square.
    pub sample_rate: f32,
    pub sample_rate_squared: f32,
    pub sample_period: f32,
    pub sample_period_squared: f32,
    pub fundamental: f32,
    /// The sample index n in the block.
    pub frame: u32,
    pub bore: Bore,
    pub tongue: Tongue,
    pub tongue_state: TongueState,
    pub tongue_curves: TongueCurves,
    /// The shallot's filter on the flow.
    pub flow_filter: BlockBiquad,
    /// The main and the grains' output gains.
    pub output_gain: f64,
    pub grain_output_gain: f64,
    /// The onset fade: 1/length and its length in samples.
    pub onset_fade_inverse: f32,
    pub onset_fade_length: u32,
    pub clock: Clock,
    pub timing: Timing,
    pub schedule: Schedule,
    /// The output gain's envelope.
    pub gain_envelope: Exp,
    pub gain_events: GainEvents,
    pub pressure_map: PressureMap,
    /// The pressure curve the controller-tuned wind follows.
    pub pressure_curve: PressureCurve,
    /// The wind upsampler (a controller wind source at an oversampled rate).
    pub wind_upsampler: LinearUpsampler,
    /// The mouth pressure and its modulation, per internal sample.
    pub pressure: Vec<f32>,
    pub modulation: Vec<f32>,
    pub wind: WindModulation,
    pub noise: ReedNoise,
    pub grains: ClosureGrains,
    /// The output filter, and the block at the internal rate when
    /// oversampled with the decimators that bring it down.
    pub output_filter: FilterBank,
    pub oversampled: AudioBuf,
    pub decimator2: Decimator2,
    pub decimator4: Decimator4,
    /// The trial's demo silences keys 42, 44, 46, 85, 87, 90, 92 and 94
    /// (see [`crate::flue::FlueVoice::demo_mute`]).
    pub demo_mute: DemoMute,
}

impl ReedVoice {
    /// The flow noise at internal sample n.
    #[inline]
    pub fn flow_noise(&self, n: usize) -> f32 {
        if self.oversampling == Oversampling::X1 { self.noise.flow.data[n] } else { self.noise.flow_upsampled.data[n] }
    }

    /// The output noise at internal sample n.
    #[inline]
    pub fn output_noise(&self, n: usize) -> f32 {
        if self.oversampling == Oversampling::X1 {
            self.noise.output.data[n]
        } else {
            self.noise.output_upsampled.data[n]
        }
    }

    /// The segment schedule's fields a note event edits.
    pub(crate) fn note_schedule(&mut self) -> crate::flue::NoteSchedule<'_> {
        let e = &mut self.schedule;
        crate::flue::NoteSchedule {
            segments: &mut e.segments,
            crossfade_length: e.crossfade_length,
            attack: self.timing.attack,
            release: self.timing.release,
            oversampling: self.oversampling.factor(),
            clock: &mut self.clock,
            pending_on: &mut e.pending_on,
            pending_off: &mut e.pending_off,
            timed: self.wind_source != WindSource::Schedule && self.tongue.model == TongueModel::Trapezoidal,
            key: self.key,
            demo_mute: self.demo_mute.0,
        }
    }
}
