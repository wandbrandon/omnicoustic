//! The guitar's strings and its legato (hammer-on and pull-off) notes.
use super::{LevelVariation, SampleRecipes};
use crate::{Curve, EqBand, KeyedTable};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Guitar {
    /// Damping factor of each string (5 components).
    pub string_damping: Curve,
    /// The strings' equaliser.
    pub string_equalizer: Vec<EqBand>,
    pub hammer_on: LegatoNote,
    pub pull_off: LegatoNote,
    /// The string table: per-string factors of the fret detune and the
    /// string event (36 values; the string event stays silent without them).
    pub string_factors: Vec<f32>,
    /// The strike value from which a string event can fire.
    pub string_event_threshold: f32,
    /// A string event's probability over the preset's Virtuosity.
    pub string_event_probability: Curve,
    /// The fretting hand's noises.
    pub hand_noises: HandNoises,
}

/// The fretting hand's noises: its slide along the strings when it moves to
/// another fret, and two sets of squeaks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HandNoises {
    /// One sample per string (keys 1 to 6), its level by string index.
    pub slide: HandNoise,
    /// Samples picked at random, their level by sample index.
    pub squeaks: [HandNoise; 2],
}

/// One kind of hand noise.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HandNoise {
    pub samples: SampleRecipes,
    /// Level, dB.
    pub level_db: Curve,
    /// Random variation of the level.
    pub level_variation: Option<LevelVariation>,
    /// Over the preset's Virtuosity: the chance that a hand move slides
    /// audibly, or a squeak's rate per second.
    pub rate: Curve,
}

/// How a legato note differs from a struck one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LegatoNote {
    /// Gain on the first generator plane, dB.
    pub plane_db: Curve,
    /// Gain on the second source, dB.
    pub second_source_db: Curve,
    /// Scale of the hammer hardness.
    pub hardness: Curve,
    /// dB per mode row, by key.
    pub row_db: KeyedTable,
}
