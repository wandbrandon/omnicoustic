//! Blooming: energy flowing into the partials after the strike.
use super::Variation;
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bloom {
    /// Blooming energy, 0..6 with its per-key curve added.
    pub energy: f32,
    pub energy_per_key: Curve,
    pub energy_variation: Variation,
    /// Blooming inertia, s (0.05..30 with its per-key curve added).
    pub inertia: f32,
    pub inertia_per_key: Curve,
    pub inertia_variation: Variation,
}
