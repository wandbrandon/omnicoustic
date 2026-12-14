//! Blooming: energy moving between a struck note's partials over time.
use crate::{Curve, CurveFamily, KeyedTable};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bloom {
    /// Weights at strike values 0, 0.5 and 1 (3 components).
    pub strike_weights: Curve,
    /// (c0, c1) of the fade factor min(c0 + c1·input·energy, 0.98) (2
    /// components).
    pub fade: Curve,
    /// Envelopes over normalised time, by key.
    pub envelope: CurveFamily,
    /// Mode profiles over the frequency ratio to the reference row, by key.
    pub profile: CurveFamily,
    /// dB per partial index, by key.
    pub row_db: KeyedTable,
}
