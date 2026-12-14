//! The keyboard: which keys play, and the grid keys per-key tables are
//! given at.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Keys {
    /// The keys the instrument plays; empty for every key of its key range.
    pub playable: Vec<u32>,
    /// The grid keys, strictly increasing: tables "per grid key" hold one
    /// value per entry here, interpolated between them by key.
    pub grid: Vec<u32>,
    /// One entry per internal key from key 1: the key's partials.
    pub partials: Vec<KeyPartials>,
    /// The harpsichord registers' jack offsets, one per register; empty
    /// without registers.
    pub register_offsets: Vec<f32>,
}

/// The partials the instrument gives one key: one row of the mode table each.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct KeyPartials {
    /// Partial index of each row (1 the fundamental).
    pub indices: Vec<f32>,
    /// The stored spectrum, one level per row (the mode weights' input).
    pub spectrum: Vec<f32>,
    /// The key's first partial index.
    pub first_index: f32,
    /// The rows were rebuilt from the neighbouring keys (a key the demo
    /// instruments mute).
    pub rebuilt: bool,
}

impl KeyPartials {
    /// Whether the instrument stores this key's partials (not empty, not
    /// rebuilt).
    pub fn stored(&self) -> bool {
        !self.rebuilt && !self.spectrum.is_empty()
    }
}
