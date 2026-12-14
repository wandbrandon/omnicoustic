//! The hammer: its hardness over the keyboard and velocity, and the comb
//! its strike point makes.
use crate::{Curve, KeyedTable};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hammer {
    /// Hardness (times the preset's Character curve and value).
    pub hardness: Curve,
    /// Hardness over velocity, two tables.
    pub hardness_tables: [HardnessTable; 2],
    /// Strike position the comb filter is referred to.
    pub comb_reference: Curve,
    /// Scale of the comb's strike position.
    pub comb_scale: Curve,
    /// Weights of the comb.
    pub comb_weights: Vec<f32>,
    /// Voicing: dB per partial index by key.
    pub voicing: KeyedTable,
}

/// Hardness over velocity: five knots and the hardness at each, each a
/// curve over the keyboard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HardnessTable {
    /// The five velocity knots (5 components).
    pub velocity_knots: Curve,
    /// Hardness at each knot.
    pub hardness: [Curve; 5],
    /// The auxiliary value at each knot.
    pub auxiliary: [Curve; 5],
}
