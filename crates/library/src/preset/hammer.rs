//! Voicing: the hammer's hardness, its noise and tone, where it strikes,
//! and the spectrum profile.
use super::Variation;
use crate::{Curve, KeyedTable};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hammer {
    /// Hammer hardness: the shape between the piano, mezzo and forte
    /// hardness, −1..1 with its per-key curve added.
    pub hardness: f32,
    pub hardness_per_key: Curve,
    /// Hardness at piano, mezzo and forte.
    pub hardness_piano: f32,
    pub hardness_piano_per_key: Curve,
    pub hardness_mezzo: f32,
    pub hardness_mezzo_per_key: Curve,
    pub hardness_forte: f32,
    pub hardness_forte_per_key: Curve,
    /// The variations drawn on the hardness at each strike.
    pub hardness_variations: [Variation; 3],
    /// Character: scales the instrument's hardness curve, with its per-key
    /// curve.
    pub character: f32,
    pub character_per_key: Curve,
    /// Hammer noise: the percussion's level, linear.
    pub noise: f32,
    pub noise_per_key: Curve,
    /// The percussion level's variation.
    pub noise_variation: Variation,
    /// Hammer tone: the percussion's tilt, −1..1 with its per-key curve
    /// added.
    pub tone: f32,
    pub tone_per_key: Curve,
    /// Strike point: scales the per-key curve, a share of the string length
    /// (folded into 0.001..0.5).
    pub strike_point: f32,
    pub strike_point_per_key: Curve,
    pub strike_point_variation: Variation,
    /// Spectrum profile: dB of the first partials (8 bands; empty: none).
    pub spectrum_profile: Vec<f32>,
    /// The spectrum profile's fine edit: dB per partial index, by key.
    pub spectrum_profile_per_key: KeyedTable,
    /// The equalizer: dB over the frequency, Hz.
    pub equalizer: Curve,
    pub equalizer_on: bool,
}
