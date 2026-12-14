//! Extra partials: two groups of partials added to the mode table (body
//! resonances, longitudinal modes).
use crate::{Curve, CurveFamily};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtraPartials {
    /// How the first group is placed on the mode table.
    pub placement: ExtraPlacement,
    pub first: ExtraGroup,
    /// The second group, which sounds only within the knots of its
    /// positions curve.
    pub second: ExtraGroup,
    /// Pole data of [`ExtraPlacement::ScaledByStringLength`].
    pub scale_by_length: CurveFamily,
}

/// One group of extra partials; every curve has a component per partial.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtraGroup {
    /// Positions (frequency relative to the fundamental).
    pub positions: Curve,
    /// Levels A.
    pub level_a: Curve,
    /// Levels B.
    pub level_b: Curve,
    /// Damping.
    pub damping: Curve,
    /// Scale of the frequency offsets.
    pub offset_scale: Curve,
    /// Frequency offsets.
    pub offsets: Vec<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ExtraPlacement {
    /// Matched to the table's modes from the reference row's frequencies.
    #[default]
    MatchedToModes,
    /// The positions, rounded and at least 1, are the table's rows.
    PositionsAreRows,
    /// Matched to the modes, with the fundamentals at f₀ over the tuning
    /// ratio plus the offsets, and the levels and dampings scaled by the
    /// string length.
    ScaledByStringLength,
}
