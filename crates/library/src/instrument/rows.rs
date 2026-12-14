//! Level shaping of the mode table's rows.
use crate::{Curve, CurveFamily};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rows {
    /// Frequencies (Hz) the row-level curves are given at.
    pub level_knots: Vec<f32>,
    /// Row levels below the knots, dB (one component per knot).
    pub level_below: Curve,
    /// Row levels above the knots, dB (one component per knot).
    pub level_above: Curve,
    /// dB by partial index under the soft pedal, by pitch.
    pub soft_pedal_db: CurveFamily,
    /// dB by partial index of the strike, by pitch.
    pub strike_db: CurveFamily,
    /// Row floor, dB.
    pub floor_db: Curve,
}
