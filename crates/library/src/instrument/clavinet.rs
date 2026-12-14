//! The Clavinet's two pickups.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clavinet {
    /// Pickup mode: non-zero applies the pickup weights (and lifts the
    /// dampers of held keys), above 1 selects a single pickup.
    pub pickup_mode: u32,
    /// Weight of the low pickup.
    pub pickup_low: Curve,
    /// Weight of the high pickup.
    pub pickup_high: Curve,
    /// Pickup floor.
    pub pickup_floor: Curve,
    /// Pickup tilt.
    pub pickup_tilt: Curve,
}
