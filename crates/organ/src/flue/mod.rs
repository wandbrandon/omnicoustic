//! The flue pipe: a jet-drive model with a modal resonator.
//!
//! Per internal sample the pipe
//!
//! 1. steps its output gains and its regime controller, and arms any
//!    transient jet due at this sample;
//! 2. advances each mode's y state, y′ = G·(a·y + c·x);
//! 3. drives the jet with the pressure P = pressure·wind: a gate γ that
//!    opens between the onset and full pressures, a delay of K/P − 1
//!    samples on the mouth velocity, and the flow Q = P·tanh(v·G_j/P − y₀)
//!    whose change drives the modes; turbulence noise rides on the gate;
//! 4. adds the Bernoulli loss β·v|v|;
//! 5. advances each mode's x state, x′ = d·((F + f·γD) + e·x − c·y′), and
//!    reads the radiated pressure, the second channel and the mouth
//!    velocity out of the modes;
//! 6. writes the time derivative of the radiated flow, plus noise and the
//!    transient jets, through the onset fade and the output gains.
//!
//! [`FlueVoice`] holds the whole state as plain fields, so a setup port or a
//! converter can fill it.

mod block;
mod envelope;
mod jet;
mod output;
mod regime;
mod render;
mod reset;
mod resonator;
mod ring;
pub mod setup;
mod transient;
mod wind;

pub(crate) use envelope::NoteSchedule;
pub(crate) use envelope::take_pending;
pub use envelope::{PressureEnvelope, PressureMap, Segment, SegmentKind, Shape, TransientArming};
pub use regime::{ModeCoefficients, Regime, RegimeController};
pub use ring::Ring;
pub use wind::LinearUpsampler;
pub(crate) use wind::map_pressure;

use crate::audio::AudioBuf;
use crate::decimator::{Decimator2, Decimator4};
use crate::filter_bank::FilterBank;
use crate::ramp::OutputGains;
use crate::table::LinearTable;
use dsp::signal::one_pole::OnePole;

/// A direct-form biquad with its denominator stored negated:
/// y = b0·x + b1·x₁ + b2·x₂ + a1·y₁ + a2·y₂.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Biquad {
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
    /// x₁, x₂, y₁, y₂.
    pub state: [f32; 4],
}

impl Biquad {
    /// One sample, as the scalar fused chain the original compiles:
    /// ((((b1·x₁) + b0·x) + b2·x₂) + a1·y₁) + a2·y₂.
    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let [x1, x2, y1, y2] = self.state;
        let mut y = self.b1 * x1;
        y = self.b0.mul_add(x, y);
        y = self.b2.mul_add(x2, y);
        y = self.a1.mul_add(y1, y);
        y = self.a2.mul_add(y2, y);
        self.state = [x, x1, y, y1];
        y
    }
}

/// The air column as a set of two-state modes, stored in 4-lane groups
/// (vectors padded to a multiple of four).
///
/// Per sample: y′ = G·(a·y + c·x), then x′ = d·((F + f·γD) + e·x − c·y′).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Resonator {
    /// x(n), x(n+1), y(n), y(n+1).
    pub x: Vec<f32>,
    pub x_next: Vec<f32>,
    pub y: Vec<f32>,
    pub y_next: Vec<f32>,
    /// G, d: the overall scale of the y and x updates.
    pub y_scale: Vec<f32>,
    pub x_scale: Vec<f32>,
    /// a, e: each state's own feedback.
    pub y_feedback: Vec<f32>,
    pub x_feedback: Vec<f32>,
    /// c: the coupling between the two states.
    pub coupling: Vec<f32>,
    /// f: how strongly the jet drive reaches each mode.
    pub jet_weight: Vec<f32>,
    /// A, B: the radiated pressure, A·x′ + B·(y′ + y) (B stored halved).
    pub radiation_x: Vec<f32>,
    pub radiation_y: Vec<f32>,
    /// C, D: the second output channel, read the same way.
    pub side_x: Vec<f32>,
    pub side_y: Vec<f32>,
    /// W: each mode's share of the mouth velocity.
    pub mouth_weight: Vec<f32>,
}

/// Time in internal samples. The pipe sounds from `start` (the note-on's
/// offset in the first block); `on` and `off` are the note's times.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Clock {
    pub start: u64,
    pub now: u64,
    pub on: u64,
    pub off: u64,
}

/// The note's attack and release, in internal samples.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Timing {
    pub attack: u64,
    pub release: u64,
    /// How long a released pipe keeps sounding past its release.
    pub tail: u64,
    pub attack_inverse: f32,
    pub release_inverse: f32,
}

/// Where a pipe's blowing pressure comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WindSource {
    /// The pipe's own pressure schedule, from its note-on and note-off.
    #[default]
    Schedule,
    /// The wind controller's buffer.
    Controller,
    /// The wind controller's buffer, with (in a reed) the tongue's
    /// frequency, opening gain, coupling, Q and softness following the
    /// pressure.
    ControllerTuned,
}

impl WindSource {
    /// The source a style's wind-source number names.
    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Schedule),
            1 => Some(Self::Controller),
            2 => Some(Self::ControllerTuned),
            _ => None,
        }
    }

    /// The style's wind-source number.
    pub fn code(self) -> u32 {
        self as u32
    }
}

/// Which jet a flue pipe blows (the library's `JetModel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JetKind {
    /// The jet thickness from the windway.
    #[default]
    Windway,
    /// The drive scale, gain and loss curves.
    Scaled,
    /// The table-driven jet.
    Table,
}

impl JetKind {
    /// The model number the original's autotune takes (1 to 3).
    pub fn code(self) -> u32 {
        self as u32 + 1
    }
}

/// How many times the pipe's block is oversampled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Oversampling {
    #[default]
    X1,
    X2,
    X4,
}

impl Oversampling {
    pub fn from_factor(factor: u32) -> Option<Self> {
        match factor {
            1 => Some(Self::X1),
            2 => Some(Self::X2),
            4 => Some(Self::X4),
            _ => None,
        }
    }

    pub fn factor(self) -> u32 {
        match self {
            Self::X1 => 1,
            Self::X2 => 2,
            Self::X4 => 4,
        }
    }
}

/// The jet's parameters, set at configure.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct JetParams {
    pub model: JetKind,
    /// Pressure at which the gate starts to open, where it is fully open,
    /// and 1/(full − onset).
    pub onset_pressure: f32,
    pub full_pressure: f32,
    pub onset_width_inverse: f32,
    /// K: the delay is K/P − 1 samples.
    pub delay_coefficient: f32,
    /// The pressure the delay rests at while no jet blows.
    pub resting_pressure: f32,
    /// G_j and y₀ in Q = P·tanh(v·G_j/P − y₀).
    pub gain: f32,
    pub offset: f32,
    /// κ: drive = κ·(Q − Q_prev).
    pub drive_scale: f32,
    /// The table jet's offset and argument scale on its dv/dt path.
    pub table_offset: f32,
    pub table_argument_scale: f32,
    /// Model 3 reads dv/dt (and not the flow) when set.
    pub uses_velocity_derivative: bool,
    /// Model 3's delay moves at most this much per sample (≤ 0: unlimited).
    pub delay_slew: f32,
    /// Model 3's delay, flow gain and flow scale over the envelope.
    pub delay_table: LinearTable,
    pub gain_table: LinearTable,
    pub flow_table: LinearTable,
    /// The gate's fade after note-off, per sample (≤ 0: none).
    pub release_fade_rate: f32,
    /// β in the Bernoulli loss β·v|v|.
    pub bernoulli: f32,
}

/// The jet's state.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct JetState {
    /// P: pressure times wind at this sample.
    pub pressure: f32,
    pub flow_previous: f32,
    pub flow: f32,
    /// γ, D, N, B: gate, jet drive, noise drive, Bernoulli term.
    pub gate: f32,
    pub drive: f32,
    pub noise_drive: f32,
    pub bernoulli: f32,
    /// τ: this sample's delay and the last one.
    pub delay: f32,
    pub delay_previous: f32,
    /// Mouth velocity v(n−1), v(n), and the rings of v and fs·dv.
    pub velocity_previous: f32,
    pub velocity: f32,
    pub velocity_ring: Ring,
    pub derivative_ring: Ring,
}

/// The turbulence noise's level: E₁ drives the jet's noise, E₂ the noise
/// radiated at the mouth.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NoiseLevels {
    /// The attack's peak and the sustained level of E₁.
    pub attack_peak: f32,
    pub sustain: f32,
    /// 1/attack, the attack and the hold in samples.
    pub attack_inverse: f32,
    pub attack: u64,
    pub hold: u64,
    /// E₂'s sustained level and channel 1's share of it.
    pub radiated_level: f32,
    pub side_ratio: f32,
    /// This sample's E₁ and E₂.
    pub jet_level: f32,
    pub radiated: f32,
}

/// Where a transient jet is: free, waiting for its sample, or sounding.
///
/// A fresh jet, as a configure leaves it and the original's zeroed memory
/// has it, is armed for sample 0; a reset (which every pipe gets before its
/// first note) frees it, and a pipe without a chiff never reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JetPhase {
    Idle,
    /// Takes its start state at sample `at` of the block.
    Armed {
        at: u32,
    },
    /// Running, until its level has faded or its duration is over.
    Active,
}

/// One transient jet's state: a single extra mode with its own jet, armed
/// at a sample index in the block.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TransientJet {
    pub phase: JetPhase,
    pub velocity_ring: Ring,
    /// Its pressure input, per sample of the block.
    pub pressure_input: Vec<f32>,
    pub pressure: f32,
    pub gate: f32,
    pub flow: f32,
    pub flow_previous: f32,
    pub drive: f32,
    pub bernoulli: f32,
    /// y(n+1), y(n), x(n+1), x(n) of its mode.
    pub y_next: f32,
    pub y: f32,
    pub x_next: f32,
    pub x: f32,
    pub velocity: f32,
    pub velocity_previous: f32,
    /// Its output level, and the time it started (t_on, as a float).
    pub level: dsp::signal::ramp::Linear,
    pub onset_time: f32,
}

/// The transient jets' shared parameters.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChiffParams {
    pub offset: f32,
    pub gain: f32,
    pub coupling: f32,
    pub y_feedback: f32,
    pub x_feedback: f32,
    pub y_scale: f32,
    pub x_scale: f32,
    pub radiation_x: f32,
    pub radiation_y: f32,
    pub onset_width: f32,
    pub onset_pressure: f32,
    pub onset_width_inverse: f32,
    /// How long a transient jet sounds, in samples.
    pub duration: f32,
    pub delay_coefficient: f32,
}

/// A voice state set up at configure: the state a reset returns to, and
/// the state a transient jet starts from.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VoiceSnapshot {
    /// The modes' y and x.
    pub y: Vec<f32>,
    pub x: Vec<f32>,
    pub velocity_ring: Ring,
    pub derivative_ring: Ring,
    pub flow: f32,
    pub velocity: f32,
}

/// The state configure builds for a reset to return to: the modes, rings
/// and jet of the steady oscillation, the mouth filter's and the energy
/// tracker's states and the tracked energy.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StartSnapshot {
    pub state: VoiceSnapshot,
    pub mouth_state: [f32; 4],
    pub tracker_state: [f32; 4],
    pub energy: f32,
    /// The radiated and second-channel outputs M and N₂ at the start.
    pub radiated: f32,
    pub side: f32,
}

/// Whether the trial's demo mute applies (see [`FlueVoice::demo_mute`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DemoMute(pub bool);

impl Default for DemoMute {
    fn default() -> Self {
        Self(true)
    }
}

/// The two transient jets.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Chiff {
    pub enabled: bool,
    pub params: ChiffParams,
    pub jets: [TransientJet; 2],
    /// The state an armed jet starts from (its mode 0 and its ring).
    pub seed: VoiceSnapshot,
}

/// The energy tracker on the fundamental: E = y₀² + x₀² through a biquad.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AmplitudeTracker {
    pub filter: Biquad,
    pub estimate: f32,
}

/// The per-sample inputs a block's render prepares.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Drive {
    /// Pressure, envelope and wind factor per internal sample. The wind
    /// factor holds the envelope until the render modulates and filters it.
    pub pressure: Vec<f32>,
    pub envelope: Vec<f32>,
    pub wind_factor: Vec<f32>,
}

/// The slow turbulence that modulates the wind: a bank of rotating
/// phasors, Σ w·im summed every `period` samples and interpolated linearly
/// in between. Stored in 4-lane groups.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TurbulenceBank {
    pub weights: Vec<f32>,
    pub cos: Vec<f32>,
    pub sin: Vec<f32>,
    pub real: Vec<f32>,
    pub imaginary: Vec<f32>,
    pub period: u32,
    pub count: u32,
    pub value: f32,
    pub slope: f32,
    /// The generator a reset draws new phases from.
    pub phase_generator: dsp::rng::Xorshift128,
}

/// How the tremulant and the turbulence modulate the wind.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WindModulation {
    /// The turbulence's depth.
    pub turbulence_depth: f32,
    /// The tremulant's gain when on, the frames its gain ramps over, the
    /// gain, and the energy below which a tracked pipe drops it.
    pub tremulant_depth: f32,
    pub tremulant_frames: u32,
    pub tremulant_gain: dsp::signal::ramp::Linear,
    pub tremulant_threshold: f32,
    /// The wind factor's one-pole smoothing.
    pub filter: OnePole,
    pub bank: TurbulenceBank,
    /// The previous block's last gained tremulant sample, and the
    /// tremulant brought up to the internal rate.
    pub last_tremulant: f32,
    pub tremulant_upsampled: AudioBuf,
}

/// A biquad that also runs in the block form: four samples at a time
/// through a 4×8 matrix over the four inputs and the state. Both forms
/// share the four state words, each with its own layout.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BlockBiquad {
    pub filter: Biquad,
    pub matrix: [f32; 32],
}

/// The turbulence noise: white noise from two xorshift128 generators (the
/// second mixed in during the attack), coloured into the jet's noise
/// (path A: the biquads, then a filter bank) and the radiated noise
/// (path B: a filter bank), per host sample and, when oversampled,
/// interpolated up.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Noise {
    pub generator: dsp::rng::Xorshift128,
    pub attack_generator: dsp::rng::Xorshift128,
    /// The attack generator's seed: a reset restarts it from here.
    pub attack_seed: u32,
    /// Host samples after note-on during which the attack generator mixes
    /// in, with weight c; the main generator then weighs √(1 − c²).
    pub attack_length: i32,
    pub attack_weight: f32,
    pub main_weight: f32,
    pub biquads: Vec<BlockBiquad>,
    pub jet_filter: FilterBank,
    pub radiated_filter: FilterBank,
    /// η_A and η_B per host sample, and per internal sample when oversampled.
    pub jet: AudioBuf,
    pub radiated: AudioBuf,
    pub jet_upsampled: AudioBuf,
    pub radiated_upsampled: AudioBuf,
    /// The last host sample of each before this block, for the interpolation.
    pub jet_history: f32,
    pub radiated_history: f32,
}

/// The output stage.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Output {
    pub gains: OutputGains,
    /// The onset fade: 1/length and its length in samples.
    pub onset_fade_inverse: f32,
    pub onset_fade_length: u32,
    /// 1 or 2 output channels.
    pub channels: u32,
    /// M and N₂ (radiated and second channel), previous and current.
    pub radiated_previous: f32,
    pub radiated: f32,
    pub side_previous: f32,
    pub side: f32,
}

impl Default for JetPhase {
    fn default() -> Self {
        Self::Armed { at: 0 }
    }
}

impl TransientJet {
    #[inline]
    pub fn is_active(&self) -> bool {
        self.phase == JetPhase::Active
    }
}

impl FlueVoice {
    /// The jet's noise at internal sample n.
    #[inline]
    pub fn jet_noise(&self, n: usize) -> f32 {
        if self.oversampling == Oversampling::X1 { self.noise.jet.data[n] } else { self.noise.jet_upsampled.data[n] }
    }

    /// The radiated noise at internal sample n.
    #[inline]
    pub fn radiated_noise(&self, n: usize) -> f32 {
        if self.oversampling == Oversampling::X1 {
            self.noise.radiated.data[n]
        } else {
            self.noise.radiated_upsampled.data[n]
        }
    }
}

/// A flue pipe voice (the trial's `FlueSynthesis`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FlueVoice {
    /// The MIDI key.
    pub key: i32,
    /// Where the pressure comes from.
    pub wind_source: WindSource,
    /// Blew up: silenced for good.
    pub dead: bool,
    /// Host frames per block, the oversampling factor and its inverse, and
    /// internal frames per block (host frames × oversampling).
    pub host_frames: u32,
    pub oversampling: Oversampling,
    pub oversampling_inverse: f32,
    pub frames: u32,
    /// The division and stop whose wind the pipe takes.
    pub division: u32,
    pub stop: u32,
    /// fs, the internal sample rate, its period, and the sample index n
    /// in the block.
    pub sample_rate: f32,
    pub sample_period: f32,
    pub frame: u32,
    pub fundamental: f32,
    pub clock: Clock,
    pub timing: Timing,
    pub resonator: Resonator,
    pub mouth: Biquad,
    pub jet: JetParams,
    pub jet_state: JetState,
    pub noise_levels: NoiseLevels,
    pub chiff: Chiff,
    pub tracker: AmplitudeTracker,
    pub regime: RegimeController,
    pub drive: Drive,
    pub wind: WindModulation,
    pub noise: Noise,
    pub output: Output,
    /// The note's pressure schedule (note-on, note-off and the envelope).
    pub envelope: PressureEnvelope,
    /// The table jet's wind, brought up to the internal rate.
    pub wind_upsampler: LinearUpsampler,
    /// The output filter, per channel.
    pub output_filter: FilterBank,
    /// The block at the internal rate when oversampled, and the
    /// decimators that bring it down by 2 and by 4.
    pub oversampled: AudioBuf,
    pub decimator2: Decimator2,
    pub decimator4: Decimator4,
    /// The trial's demo silences keys 42, 44, 46, 85, 87, 90, 92 and 94.
    /// On in a default voice, so the trial's fixtures replay as recorded;
    /// a voice built from the library ([`setup`]) turns it off.
    pub demo_mute: DemoMute,
    /// What a reset restores (set up at configure).
    pub start: StartSnapshot,
    /// The modes' coefficients at configure, which a reset restores.
    pub initial_coefficients: ModeCoefficients,
}
