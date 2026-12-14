//! The keys the preset plays, and the harpsichord registers.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Keys {
    /// The lowest and highest MIDI key that play.
    pub lowest: u32,
    pub highest: u32,
    /// Keyboard range: only the instrument's own key list plays (and the
    /// guitar's capo keys work).
    pub keyboard_range: bool,
}

/// The harpsichord's registers, one entry each (empty for an instrument
/// without registers).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Registers {
    pub on: Vec<bool>,
    /// Each register's level, dB.
    pub levels_db: Vec<f32>,
    /// Whether each register's voices follow the buff stop (the lute);
    /// empty when every register does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buff: Vec<bool>,
}
