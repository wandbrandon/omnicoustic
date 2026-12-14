//! The flue pipe: a jet-drive model with a modal resonator. A pressure-gated
//! jet, delayed by K/P − 1 samples, drives one two-state mode per resonance
//! of the air column through a `tanh` flow with a Bernoulli loss and
//! turbulence noise; the radiated pressure is read out through the mouth
//! filter and the output equaliser.
//!
//! Every curve is over the evaluation pitch unless its doc says otherwise
//! ([`super`]); "geometric" curves interpolate their values geometrically
//! and extrapolate geometrically past their ends.
use super::{OutputEq, Pitch, RadiatedNoise, Turbulence};
use crate::{Curve, CurveFamily, EqBand, KeyedTable};
use serde::{Deserialize, Serialize};

/// A flue stop's pipe model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Flue {
    pub form: PipeForm,
    pub pitch: Pitch,
    /// Keys from which the pipe runs oversampled: at or above `[0]` ×2, at
    /// or above `[1]` ×4 (one or two entries), compared with the integer
    /// key.
    pub oversampling_keys: Vec<u32>,
    pub geometry: FlueGeometry,
    pub jet: Jet,
    /// Each mode's share of the mouth velocity, dB, by key (knots: mode
    /// index from 0); 0 dB is weight 1.
    pub mode_mouth_weight_db: KeyedTable,
    pub brightness: FlueBrightness,
    pub wind: FlueWind,
    pub envelope: FlueEnvelope,
    pub turbulence: Turbulence,
    pub jet_noise: JetNoise,
    pub radiated_noise: RadiatedNoise,
    pub regime: Regime,
    pub start: StartState,
    pub chiff: Chiff,
    pub output: FlueOutput,
}

/// The air column's end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PipeForm {
    /// Open: length c/(2f₀) − 0.6r, harmonic modes (20), two output channels
    /// (mouth and open end).
    Open,
    /// Stopped: length c/(4f₀), odd modes (10), one output channel.
    Stopped,
}

/// The pipe's dimensions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlueGeometry {
    /// Bore radius r, m (geometric).
    pub radius_m: Curve,
    /// The radius's random variation: r is scaled by
    /// 2^(octaves · [`Self::radius_random_by_key`]).
    pub radius_random_octaves: f32,
    /// The per-key random values (±0.5) of that variation.
    pub radius_random_by_key: Curve,
    /// The mouth's cut-up h, m (geometric). The mouth's area is h·w.
    pub mouth_cutup_m: Curve,
    /// The circumference over the mouth width: w = 2πr / value.
    pub mouth_width_ratio: Curve,
    /// The cut-up over the windway (jet thickness), for the windway jet only
    /// (geometric). Inferred name.
    pub cutup_to_windway_ratio: Curve,
}

/// The jet: delay K/P − 1 samples, flow Q = P·tanh(v·G_j/P − y₀), drive
/// κ·ΔQ, Bernoulli loss β·v|v|, gated open between the onset pressure and
/// the onset pressure plus the onset width.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Jet {
    pub model: JetModel,
    /// The jet's offset y₀ (dimensionless), before its random part.
    pub offset: Curve,
    /// The scale of [`Self::offset_random_by_key`] added to the offset.
    pub offset_random: f32,
    /// Per-key random values (±0.5) of the offset.
    pub offset_random_by_key: Curve,
    /// The jet speed coefficient: K = fs/(value · jet scale). A pipe whose
    /// delay at the nominal pressure is one sample or less is invalid.
    /// Inferred unit 1/(s·pressure).
    pub speed: Curve,
    /// The drive scale (scaled jet): κ = value/(jet scale)·fs, and the gain
    /// is divided by it.
    pub drive_scale: Curve,
    /// The Bernoulli loss coefficient (scaled jet; the windway jet takes
    /// ρ/(2S²)); β = −value, at least 0.
    pub bernoulli_loss: Curve,
    /// The jet gain (scaled jet): G_j = value/[`Self::drive_scale`],
    /// scaled by the slot's brightness.
    pub gain: Curve,
    /// The pressure at which the gate starts to open.
    pub onset_pressure: Curve,
    /// The pressure span over which the gate opens (a smoothstep).
    pub onset_width: Curve,
    /// The table jet's delay, gain and flow tables over the envelope;
    /// unused by the other models.
    pub delay_table: CurveFamily,
    pub gain_table: CurveFamily,
    pub flow_table: CurveFamily,
}

/// Which jet the pipe blows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JetModel {
    /// Model 1: the jet thickness from the windway, the Bernoulli loss
    /// from ρ/(2S²) and the instrument's [`super::WindwayJet`] constants.
    Windway,
    /// Model 2: the drive scale, gain and loss curves.
    Scaled,
    /// Model 3: the table jet (no factory stop uses it).
    Table,
}

/// The slot's brightness b (0.5 neutral) changes the jet gain by
/// `dark_db`·(1 − 2b) below neutral and `bright_db`·2(b − ½) above.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlueBrightness {
    pub dark_db: Curve,
    pub bright_db: Curve,
}

/// The wind: the pressure map, its turbulence and the tremulant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlueWind {
    /// The pressure at wind 0 (the map's low point; the jet's resting
    /// pressure).
    pub pressure_low: Curve,
    /// The pressure at wind 0.5 (the map's middle; the autotune's and the
    /// chiff jets' pressure). The map's top, at wind 1, is 20.
    pub pressure_nominal: Curve,
    /// The turbulence depth at the default Wind Jitter 0.3 (one tenth of it
    /// at jitter 0, never above [`Self::jitter_depth_max`]).
    pub jitter_depth: Curve,
    /// The turbulence depth at Wind Jitter 1.
    pub jitter_depth_max: Curve,
    /// The tremulant's depth, times the slot's tremulant.
    pub tremulant_depth: Curve,
}

/// The note's envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlueEnvelope {
    /// Pressure attack and release, s.
    pub attack_s: Curve,
    pub release_s: Curve,
    /// How long a released pipe rings, in time constants of mode 0:
    /// N·Q₀/(π f₀) (read as a whole number).
    pub tail_time_constants: Curve,
    /// The output's onset fade, in periods of f₀.
    pub onset_fade_periods: Curve,
    /// The gate's fade after the release, in periods of f₀.
    pub release_fade_periods: Curve,
}

/// The turbulence noise driving the jet (noise path A).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JetNoise {
    /// The attack noise's correlation with the sustained noise, 0..1.
    pub attack_correlation: f32,
    /// The attack noise's duration, s.
    pub attack_s: Curve,
    /// The attack noise's peak, dB; the slot's chiff is added.
    pub attack_db: Curve,
    /// The sustained noise, dB; the slot's air noise is added.
    pub sustain_db: Curve,
    /// The noise is filtered by [`Self::custom_bands`] instead of the
    /// built-in brown noise, high-pass and −30 dB shelf.
    pub custom_filter: bool,
    /// The custom filter's sections.
    pub custom_bands: Vec<EqBand>,
    /// When not 0, a high shelf of this gain (dB, Q 0.5) at
    /// min(30·f₀, 13 kHz) follows.
    pub shelf_db: f32,
}

/// The regime controller: how the modes' coupling changes with the
/// oscillation's margin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Regime {
    /// The control law, 0..=3 (2 when the pipe runs oversampled).
    pub law: u32,
    /// Per mode, × f₀: the input gain change (laws 1 and 2), by key.
    pub gain_by_mode: KeyedTable,
    /// Per mode: the damping change per unit margin, by key.
    pub damping_by_mode: KeyedTable,
    /// Per mode, dB: the coupling factor φ = 10^(dB/20) − 1 (law 3; −49.5
    /// dB and below is −1). Mode 0 takes the brightness cut, the others the
    /// chiff when it is below 0 dB.
    pub coupling_db_by_mode: KeyedTable,
}

/// The state the pipe starts from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartState {
    /// Each harmonic's start level, dB, by key (−500 past the data).
    pub harmonic_db: KeyedTable,
    /// How the start state maps modes to harmonics, 1 or 2.
    pub harmonic_mode: u32,
}

/// The chiff: a transient jet on one mode at the attack. Read at the
/// evaluation pitch rounded to a key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chiff {
    /// The mode it drives, numbered from 1 (0: none; read as a whole
    /// number). Off when the slot's chiff is −50 dB or its delay is under
    /// one sample.
    pub mode: Curve,
    /// Its duration T, s: attack 0.4T, release 0.2T.
    pub duration_s: Curve,
    /// Its jet gain, divided by the drive scale.
    pub jet_gain: Curve,
    /// The gain of its prototype state, dB.
    pub prototype_db: Curve,
    /// Its level, dB, the centre of a random gain; the slot's chiff is
    /// added.
    pub level_db: Curve,
    /// The random gain's spread, dB.
    pub level_spread_db: Curve,
}

/// The output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlueOutput {
    pub eq: OutputEq,
    /// Off: every mode shape is normalised by the mouth area and both
    /// channels' gains by the louder steady level. On: the open-end shapes
    /// by the bore area πr² and the gains per form, with
    /// [`Self::mouth_end_balance_db`]. Inferred name.
    pub end_output_by_bore_area: bool,
    /// Open pipes with the bore-area output: above 0 cuts the mouth channel
    /// by that many dB, below 0 the open end.
    pub mouth_end_balance_db: f32,
}
