//! The organ's action noises. None plays a sample: each voice is white
//! noise through an equaliser, times a click envelope (one to four
//! exponentially decaying clicks with smoothstep onsets and an optional end
//! fade). A voice's parameters are drawn once, when the organ is prepared,
//! from the ranges below.
use crate::{Curve, EqBand};
use serde::{Deserialize, Serialize};

/// The key, stop and coupler noises, and the ambient noise.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrganNoises {
    /// Played by each key on press and release.
    pub key: NoiseModel,
    /// Played by a stop switched on or off (the same sound both ways, at
    /// key 60).
    pub stop: NoiseModel,
    /// Played by a coupler switched on or off.
    pub coupler: NoiseModel,
    pub ambient: AmbientNoise,
}

/// One kind of action noise.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoiseModel {
    /// The seed of the parameter draws: a xorshift128 started from the
    /// seed and three LCG steps (×0x41c64e6d + 0x3039), shared in order by
    /// every voice of this kind.
    pub seed: u32,
    /// Its level, dB, plus the level over the key (dB, at the key).
    pub level_db: f32,
    pub level_per_key_db: Curve,
    /// The voices a press plays, and those a release plays (only the key
    /// noise uses the release).
    pub press: NoiseBank,
    pub release: NoiseBank,
}

/// The voices one event plays, each to its own channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoiseBank {
    /// Added to the level, dB.
    pub gain_db: f32,
    pub voices: Vec<NoiseVoice>,
}

/// One noise voice. Every value is a range drawn uniformly: `[low, high]`,
/// a single value `[v]`, or empty when the part is absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoiseVoice {
    /// Peaks (present where the gain is not 0).
    pub peaks: Vec<RangedBand>,
    /// A low shelf and a high shelf (present where the gain is not 0) and a
    /// low-pass (always, scaled by its gain).
    pub low_shelf: RangedBand,
    pub high_shelf: RangedBand,
    pub low_pass: RangedBand,
    /// The onset and end-fade length, s.
    pub fade_s: Vec<f32>,
    /// The first click's onset, s.
    pub onset_s: Vec<f32>,
    /// The first click's gain, dB.
    pub click_db: Vec<f32>,
    /// The clicks' decay time constant, s.
    pub decay_s: Vec<f32>,
    /// Where the end fade starts, s (one value, not drawn).
    pub end_fade_s: Vec<f32>,
    /// The further clicks' gain relative to the first, dB; present, it
    /// draws one to four clicks 70–90, 40–60 and 10–30 ms apart.
    pub extra_click_db: Vec<f32>,
}

/// A filter section whose parameters are ranges.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RangedBand {
    pub frequency_hz: Vec<f32>,
    pub gain_db: Vec<f32>,
    pub q: Vec<f32>,
}

/// A free-running noise (uniform, not centred) through an equaliser, in
/// every division.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AmbientNoise {
    pub eq: Vec<EqBand>,
}
