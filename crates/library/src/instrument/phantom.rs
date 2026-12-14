//! Phantom partials: the sum and difference tones of the strings'
//! longitudinal coupling.
use crate::{Curve, CurveFamily};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Phantom {
    /// Band of the phantom partials, Hz.
    pub band: f32,
    /// Quadratic term of the bus output over the plane.
    pub quadratic: f32,
    pub count: u32,
    /// First row.
    pub start: u32,
    /// Damping curves by pitch.
    pub damping: CurveFamily,
    /// Level curves by pitch.
    pub level: CurveFamily,
    pub mix: f32,
    pub morph: f32,
    /// Velocity dependence, dB.
    pub velocity_db: Curve,
}
