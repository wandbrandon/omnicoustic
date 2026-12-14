//! The synthesised percussion: the hammer knock the percussion players play
//! with every strike and the onset player's samples, both made at load from
//! noise recipes, and how the players shape them per key.
use super::SampleSlice;
use crate::{Curve, EqBand};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Percussion {
    /// The hammer knocks' recipes.
    pub knock: SampleRecipes,
    /// The onset player's recipes.
    pub onset: SampleRecipes,
    /// The slices of its sample the onset player plays.
    pub onset_slices: Vec<SampleSlice>,
    /// Random variation of the onset player's level, when it has one.
    pub onset_level_variation: Option<LevelVariation>,
    /// Low corner as a multiple of the fundamental.
    pub corner_ratio: f32,
    /// Second shelf frequency, Hz.
    pub second_shelf_hz: f32,
    /// Level slope against the voice's level drive.
    pub level_slope: f32,
    /// Low-pass reference, Hz.
    pub lowpass_hz: f32,
    /// Position jitter amount (with the variation on).
    pub jitter: f32,
    /// Scale of the jitter against the celeste.
    pub jitter_scale: f32,
    pub corner_softening: f32,
    /// Level per MIDI key (index key − 1).
    pub key_level: Vec<f32>,
    /// Level (linear).
    pub level: Curve,
    /// Low shelf: its frequency (Hz) and its gain (dB) at hardness 0, 0.25,
    /// … 2 (10 components).
    pub shelf: Curve,
    /// Corner frequencies, Hz: at slope 0, at full level drive and for
    /// positive slopes (3 components).
    pub corners: Curve,
    /// The cut's reference, Hz.
    pub cut_reference: Curve,
    /// Level exponent.
    pub exponent: Curve,
    /// Level factor under the pinch-harmonic pedal.
    pub pinch_level: Curve,
    /// Level factor under the glissando pedal; it also scales the sampled
    /// excitation.
    pub glissando_level: Curve,
    /// The players' start delay, s, over the strike value; none when it has
    /// no knots.
    pub delay: Curve,
    /// Relative jitter of the start delay (with the variation on).
    pub delay_jitter: f32,
}

/// The recipes of one kind of synthesised sample.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SampleRecipes {
    /// The keys with a sample, each made by the recipe for the key.
    pub keys: Vec<u32>,
    /// Variants per key, the seed raised by one for each.
    pub variants: u32,
    pub recipes: Vec<NoiseRecipe>,
}

/// One sample as coloured noise: an inverse wavelet transform whose detail
/// bands are decaying, filtered noise, then equalised, faded and peak
/// normalised.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoiseRecipe {
    /// The key it makes the sample of.
    pub key: u32,
    /// Share of each band's decay applied before its filter.
    pub pre_decay: f32,
    /// Value of each band's first noise sample.
    pub impulse: f32,
    pub seed: u32,
    /// Band gains, dB, finest band first.
    pub gains: Vec<f32>,
    /// Sample rate, Hz.
    pub rate: f32,
    pub equalizer: Vec<EqBand>,
    /// Length, s.
    pub duration: f32,
    /// Peak level.
    pub peak: f32,
    pub bands: Vec<NoiseBand>,
}

/// One detail band of a [`NoiseRecipe`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoiseBand {
    /// Exponential decay per sample.
    pub decay: f32,
    /// IIR denominator, a₀ first.
    pub denominator: Vec<f32>,
    /// IIR numerator.
    pub numerator: Vec<f32>,
    /// RMS norm after filtering.
    pub energy: f32,
}

/// A random variation drawn per strike.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LevelVariation {
    pub kind: VariationKind,
    /// The range drawn from, dB.
    pub low: f32,
    pub high: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VariationKind {
    /// Added to the value.
    Offset,
    /// Scales the value.
    Scale,
    /// No variation.
    Off,
}
