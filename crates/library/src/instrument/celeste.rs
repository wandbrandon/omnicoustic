//! The celeste (moderator) felt.
use crate::{Curve, EqBand, KeyedTable};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Celeste {
    /// x: with a celeste factor C the strike value is divided by
    /// (2/x − 2)·C + 1.
    pub strike: f32,
    /// Scale of the flight time.
    pub flight_scale: f32,
    /// Level, dB.
    pub level_db: f32,
    /// dB per partial index, by key.
    pub row_db: KeyedTable,
    pub equalizer: Vec<EqBand>,
    /// Gain on the first plane, dB.
    pub plane_db: Curve,
    /// Gain on the second source, dB.
    pub second_source_db: Curve,
    /// Gain on the noise buffer, dB.
    pub noise_db: Curve,
}
