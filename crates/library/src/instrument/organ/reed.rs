//! The reed pipe: a beating tongue coupled to a modal bore. The mouth
//! pressure drives the flow through the tongue's gap (an implicit
//! Bernoulli solve); the tongue is a mass–spring–damper driven by that
//! flow; the flow, through the shallot filter, drives the bore's modes,
//! whose radiated pressure is the output, with optional closure grains.
//!
//! Every curve is over the evaluation pitch unless its doc says otherwise
//! ([`super`]).
use super::{OutputEq, Pitch, RadiatedNoise, Turbulence};
use crate::{Curve, EqBand, KeyedTable};
use serde::{Deserialize, Serialize};

/// A reed stop's pipe model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reed {
    pub pitch: Pitch,
    /// Keys from which the pipe runs oversampled: at or above `[0]` ×2, at
    /// or above `[1]` ×4.
    pub oversampling_keys: Vec<u32>,
    pub bore: Bore,
    pub tongue: Tongue,
    pub aux: Aux,
    pub brightness: ReedBrightness,
    pub wind: ReedWind,
    pub envelope: ReedEnvelope,
    pub turbulence: Turbulence,
    pub flow_noise: FlowNoise,
    pub radiated_noise: RadiatedNoise,
    pub output: OutputEq,
}

/// The resonator: a bore of nine radii and eight section lengths, solved
/// for its modes with visco-thermal losses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bore {
    /// The radii at the sections' ends, m (inferred unit), from the
    /// shallot up; unused ones are 0.
    pub radii_m: Vec<Curve>,
    /// The sections' lengths, m (inferred unit).
    pub lengths_m: Vec<Curve>,
    pub shallot: Shallot,
    /// A loss factor for the solver (0.48..1). Inferred.
    pub loss_factor: Curve,
    /// The bore solver: 0 or 1 the first, 2 and above the second. Inferred
    /// name.
    pub solver: u32,
    /// The solver's option (0, 1 or 2). Inferred.
    pub solver_option: u32,
    /// The most modes kept (read rounded to a whole number).
    pub max_modes: Curve,
    /// Per-mode corrections applied to the solved modes.
    pub mode_corrections: ModeCorrections,
}

/// Scales on the first section, the shallot (inferred name: section 0 is
/// short and narrow).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shallot {
    /// The first two radii are scaled by 1 + value·profile.
    pub radius_scale: f32,
    pub radius_scale_by_key: Curve,
    /// The first length is scaled by 1 + value·profile.
    pub length_scale: f32,
    pub length_scale_by_key: Curve,
}

/// Corrections to the solved modes, by key (read at the key nearest the
/// pipe's pitch); knots: mode index from 0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModeCorrections {
    /// Added to each mode's frequency, Hz (inferred unit).
    pub frequency_hz: KeyedTable,
    /// Added to each mode's Q.
    pub q: KeyedTable,
    /// Each mode's gain, dB: residues ×g², coefficients ×g.
    pub gain_db: KeyedTable,
}

/// The beating tongue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tongue {
    pub model: TongueModel,
    /// The tongue's quality factor Q (30 → 20); the release tail is
    /// 2Q/ω times the tail constant. Inferred name.
    pub q: Curve,
    /// The gain of the opening h, and the flow coefficient of the gap
    /// (3.2 in the bass → 0.47 in the treble). Inferred name.
    pub opening_gain: Curve,
    /// The tongue's coupling to the flow (0.0115 → 0.35). Inferred name.
    pub coupling: Curve,
    /// Per-key corrections: the coupling is scaled by
    /// 1 + coupling_correction·coupling_correction_scale, the opening gain
    /// by 1 + opening_correction·opening_correction_scale (at the integer
    /// key).
    pub coupling_correction_scale: f32,
    pub opening_correction_scale: f32,
    pub coupling_correction: Curve,
    pub opening_correction: Curve,
    /// The shallot's flow filter between the gap and the bore.
    pub flow_filter: FlowFilter,
    /// The first tongue model's coefficients (no factory stop uses it).
    pub model1: TongueModel1,
}

/// The tongue's recursion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TongueModel {
    /// Model 1 (no factory stop uses it).
    Model1,
    /// Model 2: a bilinear three-level recursion.
    Bilinear,
    /// Model 3: a trapezoidal (x, v/ω) form.
    Trapezoidal,
}

/// The filter on the flow between the tongue's gap and the bore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlowFilter {
    /// No filter.
    None,
    /// A first-order low-pass.
    LowPass,
}

/// The first tongue model's coefficient curves (inferred: model 1 reads
/// them, scaled by the correction curves like the others).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TongueModel1 {
    pub a: Curve,
    pub b: Curve,
    pub c: Curve,
    pub d: Curve,
}

/// The reed's auxiliary excitation: closure grains, retriggered at each
/// rising zero crossing of the opening, through five resonances whose gains
/// drift.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Aux {
    pub mode: AuxMode,
    /// The five resonances lie between these, Hz (geometric with closure
    /// grains; with a mode extension the low one is a mode ratio).
    /// Inferred names.
    pub band_low_hz: Curve,
    pub band_high_hz: Curve,
    /// A mode extension's top frequency, Hz.
    pub extension_max_hz: Curve,
    /// The grains' gain, dB; the brightness offset is added.
    pub level_db: Curve,
    /// A mode extension's slope, a flow tap's shelf gain, dB.
    pub slope_db: Curve,
    /// One seed per pipe, from the compass's lowest key: they draw the
    /// resonance frequencies.
    pub pipe_seeds: Vec<u32>,
    /// How the closure grain's noise spectrum places its three bumps.
    pub grain_spectrum: GrainSpectrum,
    /// The grains' modulation depth (6 in every reed).
    pub modulation_depth: f32,
}

/// How a closure grain's noise spectrum places its +8 dB bumps (the
/// stop's word after the pipe seeds).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrainSpectrum {
    /// Three of the harmonics of f₀ near its tenth, the first spread by a
    /// random draw (15 of the 42 reeds).
    Harmonic,
    /// Three of ten geometric steps between the band's ends, 180 Hz in
    /// (27 of the 42 reeds).
    Geometric,
}

/// Which auxiliary excitation the reed has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuxMode {
    None,
    /// Synthetic modes above the solved ones (no factory stop).
    ModeExtension,
    /// A tap of the flow (no factory stop).
    FlowTap,
    /// Closure grains (38 of the 42 reeds).
    ClosureGrains,
}

/// The slot's brightness b sets the softness ε of the opening
/// ½(h + √(h² + ε)) through a map over b: the dark value at 0, the default
/// at [`Self::default`], the bright value at 1; and shifts the grains'
/// level by an offset between `noise_db_dark` and `noise_db_bright`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReedBrightness {
    /// The brightness the slot defaults to for this stop, 0..1.
    pub default: f32,
    /// The softness map's values (inferred names).
    pub softness_default: Curve,
    pub softness_dark: Curve,
    pub softness_bright: Curve,
    /// The grains' level offset at brightness 0 and 1, dB.
    pub noise_db_dark: f32,
    pub noise_db_bright: f32,
}

/// The wind: the pressure map, its turbulence and the tremulant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReedWind {
    /// The pressure at wind 0.5, the middle of the map from 0.1 to 3; the
    /// noises scale with p/p_nominal.
    pub pressure_nominal: Curve,
    /// The turbulence depth at the default Wind Jitter, capped by
    /// [`Self::jitter_max`].
    pub jitter_depth: Curve,
    /// The turbulence depth at Wind Jitter 1.
    pub jitter_max: f32,
    /// The tremulant's depth, times the slot's tremulant.
    pub tremulant_depth: Curve,
}

/// The note's envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReedEnvelope {
    /// Pressure attack and release, s.
    pub attack_s: Curve,
    pub release_s: Curve,
    /// The release tail in time constants of the tongue: 2Q/ω·N (read as a
    /// whole number).
    pub tail_time_constants: Curve,
    /// The output's onset fade, in periods of f₀.
    pub onset_fade_periods: Curve,
    /// The output gain's ramp to 1 at the note-on and to 0 at the note-off,
    /// s.
    pub gain_attack_s: Curve,
    pub gain_release_s: Curve,
}

/// The noise added to the flow (noise path A).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowNoise {
    /// What the level is relative to: 0 the solver's normaliser, 1 the
    /// tongue model's own.
    pub level_reference: u32,
    pub colour: NoiseColour,
    /// Its level, dB; the slot's air noise is added.
    pub level_db: Curve,
    /// Its equaliser.
    pub eq: Vec<EqBand>,
}

/// The flow noise's source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoiseColour {
    /// Integrated white noise through a 20 Hz high-pass.
    Integrated,
    White,
}
