//! A pipe organ's physical model: its stop library (each stop a rank of
//! flue or reed pipes), the stop styles a console draws them by, its
//! action noises and the constants every pipe shares. Presets
//! ([`crate::preset::organ`]) place styles on keyboards and register them.
//!
//! Conventions, beyond the library's:
//! - A curve "over the key" is read at the pipe's *evaluation pitch*: the
//!   pipe's sounding pitch as a fractional MIDI number relative to the
//!   stop's [`Stop::reference_hz`], clamped to [`Stop::curve_range`]. A field
//!   whose doc says *integer key* is read at the pipe's key folded into the
//!   compass, and the slot settings at the played key.
//! - Pressures are in the model's own units: they are only compared with
//!   each other (the pressure map runs through the low, nominal and high
//!   pressures).
//! - "Inferred" in a doc means the role is read from where the value goes
//!   but its physical name or unit is a guess; "untraced" means no reader
//!   has been followed and the name only describes the values.
use crate::instrument::Identity;
use crate::{Curve, KeyedTable};
use serde::{Deserialize, Serialize};

mod flue;
mod noise;
mod reed;

pub use flue::{
    Chiff, Flue, FlueBrightness, FlueEnvelope, FlueGeometry, FlueOutput, FlueWind, Jet, JetModel, JetNoise, PipeForm,
    Regime, StartState,
};
pub use noise::{AmbientNoise, NoiseBank, NoiseModel, NoiseVoice, OrganNoises, RangedBand};
pub use reed::{
    Aux, AuxMode, Bore, FlowFilter, FlowNoise, GrainSpectrum, ModeCorrections, NoiseColour, Reed, ReedBrightness,
    ReedEnvelope, ReedWind, Shallot, Tongue, TongueModel, TongueModel1,
};

/// One organ's physical model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Organ {
    pub identity: Identity,
    /// The name a console shows, e.g. `Church Organ`.
    pub display_name: String,
    pub description: String,
    /// The stop library, in the source's order. Presets reach a stop
    /// through a style's members.
    pub stops: Vec<Stop>,
    /// What a preset's slot names: each style draws one or more library
    /// stops (a mixture draws several).
    pub styles: Vec<StopStyle>,
    pub noises: OrganNoises,
    /// Constants of the pipe models that every stop shares.
    pub pipes: PipeConstants,
    /// How the tremulants' periods vary.
    pub tremulant_jitter: TremulantJitter,
    /// Where the divisions, listeners and ambient sources stand.
    pub placement: OrganPlacement,
    pub diffuser: OrganDiffuser,
    pub case: OrganCase,
    pub master: OrganMaster,
    /// Values the source stores whose readers are not traced yet.
    pub untraced: UntracedGlobals,
}

impl Organ {
    /// The library stop with `code`.
    pub fn stop(&self, code: &str) -> Option<&Stop> {
        self.stops.iter().find(|s| s.code == code)
    }

    /// The style with `code` (what a preset's slot names).
    pub fn style(&self, code: &str) -> Option<&StopStyle> {
        self.styles.iter().find(|s| s.code == code)
    }
}

/// One stop of the library: a rank of pipes over its compass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stop {
    /// e.g. `Montre 8'`.
    pub name: String,
    /// The library code styles name it by, e.g. `F8Pcpl`.
    pub code: String,
    /// The keys it has pipes for.
    pub compass: KeyRange,
    /// The key range its curves cover: the evaluation pitch is clamped to
    /// it, and a rank clipped to a division must stay inside it. Reeds have
    /// wider ones than their compass (34..=98 for 36..=96).
    pub curve_range: KeyRange,
    pub section: Section,
    /// The pitch its curves are keyed at, Hz (440 or 432): a 432 Hz stop
    /// reads its curves a third of a semitone higher.
    pub reference_hz: f32,
    /// Pitch ratio to the key's tuned frequency (the footage: 1 for 8',
    /// 0.5 for 16', 0.25 for 32'), over the integer key.
    pub footage_ratio: Curve,
    /// The stop's level, dB; with [`Self::level_per_key_db`], −0.5 dB and
    /// the slot's volume it sets the pipe's output gain.
    pub level_db: f32,
    /// The level over the key, dB.
    pub level_per_key_db: Curve,
    pub pipe: Pipe,
}

/// A range of MIDI keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyRange {
    pub low: u32,
    pub high: u32,
    /// The range is switched off: a stop with a disabled compass makes no
    /// rank.
    pub disabled: bool,
}

/// The pipe's cross-section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Section {
    /// Circular: area πr². The only one the flue setup implements.
    Circular,
}

/// The pipe model of a stop's ranks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Pipe {
    Flue(Box<Flue>),
    Reed(Box<Reed>),
}

/// A pipe's frequency: f₀ = tuned key frequency · footage ratio · random
/// detune + offset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pitch {
    /// Added to f₀, Hz, at the integer key.
    pub frequency_offset_hz: Curve,
    /// Width of the per-pipe random detune, cents: f₀ is scaled by
    /// 2^((u − ½)·spread/1200), u uniform in [0, 1).
    pub detune_spread_cents: f32,
    /// Seed of the detune draw: an LCG (×0x41c64e6d + 0x3039) seeds a
    /// xorshift128 advanced once per key above the compass's lowest.
    pub detune_seed: u32,
}

/// The slow turbulence bank that modulates the wind: 16 oscillators
/// spread between two frequencies, weighted by a spectrum.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Turbulence {
    /// The lowest and highest oscillator, Hz.
    pub low_hz: f32,
    pub high_hz: f32,
    /// Oscillator weight over the frequency (Hz).
    pub spectrum: Curve,
}

/// A filter section whose gain, frequency and Q are curves over the key.
/// The section is present only where the gain is not 0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BandCurves {
    pub gain_db: Curve,
    pub frequency_hz: Curve,
    pub q: Curve,
}

/// The pipe's output equaliser: a peak per harmonic, then a low shelf, a
/// high shelf and three peaks, designed at the host rate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputEq {
    /// Gain per harmonic, dB, by key (knots: harmonic n − 1). Each becomes
    /// a peak at n·f₀ clamped to ±20 dB with a bandwidth of 0.4/n octaves,
    /// for the first 32 harmonics below the band limit.
    pub harmonic_db: KeyedTable,
    pub low_shelf: BandCurves,
    pub high_shelf: BandCurves,
    pub peaks: Vec<BandCurves>,
}

/// The noise radiated with the pipe's output (noise path B): white noise
/// through a high shelf and five peaks, whose curves are read at the
/// integer key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadiatedNoise {
    /// Its level, dB (at the evaluation pitch); the slot's air noise is
    /// added.
    pub level_db: Curve,
    pub shelf: BandCurves,
    pub formants: Vec<BandCurves>,
}

/// How a console draws library stops: a slot naming the style's code
/// sounds every member stop, each its own rank.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StopStyle {
    /// The building tradition the style belongs to: an id (`fre:rom`) and
    /// its name (`French Romantic`).
    pub period: String,
    pub period_name: String,
    /// The console's labels: footage (`8'`, `III`), family (`Principal`)
    /// and short label (`P8`).
    pub footage: String,
    pub family: String,
    pub label: String,
    /// The code preset slots name it by.
    pub code: String,
    /// The library stops it draws: one for a plain stop, several for a
    /// mixture (there is no break table; each member's compass covers its
    /// part of the keyboard).
    pub members: Vec<String>,
    /// How its pipes get their wind: 0 the pipe's own pressure schedule,
    /// 1 the wind controller, 2 the wind controller with the tongue
    /// frequency following the pressure.
    pub wind_source: u32,
}

/// Constants of the pipe models, the same for every stop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipeConstants {
    /// The flue's mouth low-pass: 1 is a first-order Butterworth.
    pub mouth_filter_kind: u32,
    /// The flue's band limit, Hz: modes above it are dropped and it caps
    /// the mouth filter and the harmonic equaliser.
    pub flue_band_limit_hz: f32,
    /// The reed's band limit, Hz, for its mode set and filter design.
    pub reed_band_limit_hz: f32,
    pub windway_jet: WindwayJet,
}

/// The constants of the flue's windway jet ([`JetModel::Windway`]).
/// Inferred: they fill the slots the model-1 jet reads, in order.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindwayJet {
    /// A jet velocity factor.
    pub velocity_factor: f32,
    /// The exponent of the jet's spreading, e^(x·h/w) over the cut-up h
    /// and mouth width w; the slot's brightness adds to it.
    pub spreading: f32,
    /// The section S of the Bernoulli loss β = ρ/(2S²).
    pub bernoulli_section: f32,
}

/// The random variation of the tremulants, drawn every period.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TremulantJitter {
    /// Relative amplitude variation.
    pub amplitude: f32,
    /// Relative rate variation.
    pub rate: f32,
}

/// Where the organ's divisions and listeners stand, and the ambient
/// sources the noises come from. Positions are (x, y, z) in metres.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrganPlacement {
    /// The ambient sources' level, dB (−100 in the church organ; they are
    /// on from −90).
    pub ambient_source_level_db: f32,
    /// The ambient sources' positions, a mirrored pair: (−4, −2, 1) and
    /// (4, −2, 1).
    pub ambient_source_positions_m: Vec<[f32; 3]>,
    /// Each division's position.
    pub division_positions_m: Vec<[f32; 3]>,
    /// The length along y over which a division's pipes spread, m.
    pub division_widths_m: Vec<f32>,
    /// The gap between the two halves its pipes spread from, m.
    pub division_gaps_m: Vec<f32>,
    /// Whether a division's distances to the listeners run from its
    /// position (`true`) or from its +y end, position plus half its width.
    pub division_centred: Vec<bool>,
    /// Each division's weight in the stereo pan law.
    pub division_pan_weights: Vec<f32>,
    /// The stereo pair's listening points (modes 1 and 5); the preset's
    /// mic spacing moves them apart along y.
    pub listening_points_m: Vec<[f32; 3]>,
    /// The mono listening point (output mode 2, which the organ refuses).
    pub mono_listening_point_m: [f32; 3],
}

/// The spatial diffuser on the division buses: a lattice of rotations per
/// bus channel (`DiffuserStyle` names its design).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrganDiffuser {
    pub on: bool,
    /// The named style the design starts from: 1 default, 2 dry, 3 heavy,
    /// 4 ultra (anything else designs as default).
    pub style: u32,
    /// The style's jitter, replacing the named style's own.
    pub jitter: f32,
    /// How much of the diffuser each division gets, before the preset's
    /// mic spacing is applied through [`Self::response`].
    pub division_amounts: Vec<f32>,
    /// One design seed per bus channel (division-major): 319..=324, 327, 328.
    pub seeds: Vec<u32>,
    /// The diffuser's amount over the preset's mic spacing (0..1 to 0..1).
    pub response: Curve,
}

/// The case resonance of every division channel: three feedback combs per
/// division, whose times and feedback the organ stores per division.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrganCase {
    /// The three combs' delays per division, ms. The first two are scaled
    /// by the preset's box factor.
    pub comb_times_ms: [Vec<f32>; 3],
    /// The combs' feedback gain per division (clamped to 0..0.999).
    pub feedback: Vec<f32>,
}

/// The organ's level stages after the divisions are summed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrganMaster {
    /// The organ's master level, dB (−32 in the church organ); the
    /// preset's volume is added.
    pub level_db: f32,
    /// The mixer's level per output mode, dB (0 in each).
    pub mixer_levels_db: [f32; 3],
    /// The peak limiter's detector shelf, dB (−90).
    pub limiter_shelf_db: f32,
    /// The peak limiter's detector order (2).
    pub limiter_order: u32,
}

/// Instrument values whose readers are not traced. The names describe the
/// values only; each doc gives the factory value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UntracedGlobals {
    /// A vector (empty) and six values (40, 2, 6, 2400, 0.18, 0.45).
    pub shape_values: Vec<f32>,
    pub shape: [f32; 6],
    /// Two vectors of angle-like values: (−225, 0, −225, 0) and (−225, 0).
    pub angles_deg: [Vec<f32>; 2],
    /// Two words (0, 0).
    pub words: [u32; 2],
}
