//! Microphone model ids.

/// A mic model as presets store it. Ids below 1000 are microphones with a
/// response table; 10001 and 10002 are an instrument's two pickups (its
/// line outputs) and 10010 / 10011 the Binaural pair's left and right ears.
/// The id itself feeds the mic's seed and its table lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct MicModel(pub u32);

impl MicModel {
    pub const PICKUP_1: MicModel = MicModel(10001);
    pub const PICKUP_2: MicModel = MicModel(10002);
    pub const LEFT_EAR: MicModel = MicModel(10010);
    pub const RIGHT_EAR: MicModel = MicModel(10011);

    /// One of the instrument's two pickups.
    pub fn is_pickup(self) -> bool {
        self == MicModel::PICKUP_1 || self == MicModel::PICKUP_2
    }

    /// One of the Binaural pair's ears.
    pub fn is_ear(self) -> bool {
        self == MicModel::LEFT_EAR || self == MicModel::RIGHT_EAR
    }

    /// Whether the model renders: a table microphone (below 1000) or one of
    /// the special ids 10001..=10011.
    pub fn renders(self) -> bool {
        self.0 < 1000 || (10001..=10011).contains(&self.0)
    }
}

impl std::fmt::Display for MicModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
