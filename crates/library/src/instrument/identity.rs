//! Which instrument this is, as its presets name it.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    /// The instrument's name (`steinwayny`, `ruckers`): a preset names the
    /// instrument it plays by it, and a harpsichord's registers share it.
    pub name: String,
    /// The variant of the name (`a`, `hands`); empty for most.
    pub variant: String,
}
