//! The instrument's output stage: its gain and the peak limiter's shelf.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Output {
    /// Output gain, dB, by the preset's output mode (the two the mode
    /// selects between).
    pub gain_db: [f32; 2],
    /// The peak limiter's shelf.
    pub limiter_shelf: f32,
    /// The peak limiter's order.
    pub limiter_order: u32,
}
