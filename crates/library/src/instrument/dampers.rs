//! The dampers: which keys have one, how they fall, and their noise.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dampers {
    /// The highest key with a damper (used when the preset's Last Damper is
    /// −1).
    pub last_damper: u32,
    /// The buff stop's reach.
    pub buff_offset: Curve,
    /// Shortest damper fall time, s.
    pub fall_min: Curve,
    /// Longest damper fall time, s.
    pub fall_max: Curve,
    /// Level dependence of the fall time.
    pub level_shape: Curve,
    /// The damper governor's lift polynomial.
    pub lift_polynomial: [f32; 4],
    /// Damping time per key, s (index round(pitch) − 1); also the harp's
    /// restrike fade.
    pub key_damping_time: Vec<f32>,
    /// Longest voice duration at keys 21 and 108, s; the voice fades after
    /// three times it.
    pub max_voice_seconds: [f32; 2],
    pub noise: DamperNoise,
    /// The preset's Mute is reduced by this share: the dampers' mute is
    /// (Mute + the key's Mute curve)·(1 − this).
    pub mute_reduction: f32,
    /// Frequency scale of the damper drop (the partials a falling damper
    /// takes down).
    pub drop_frequency_scale: f32,
    /// Time scale of the damper drop.
    pub drop_time_scale: f32,
    /// The released key's damper band.
    pub band: DamperBand,
    /// How a released key's damper couples to its string.
    pub coupling: DamperCoupling,
    /// The dampers see the sustain pedal as a switch: down past half
    /// (its response above 0.5) they are all up, else all down; there is no
    /// half pedal. The Clavinet D6 alone of the trial's instruments.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_off_sustain: bool,
}

/// The band of partials a released key's damper acts on; none at a key
/// where the weight is 1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DamperBand {
    pub threshold: Curve,
    pub weight: Curve,
    /// Lower edge (capped at 0.99 times the upper).
    pub low: Curve,
    /// Upper edge.
    pub high: Curve,
}

/// A released key's damper on its string.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DamperCoupling {
    /// Where the damper touches the string (a share of its length), used
    /// when the preset's Damper Position is 0.
    pub position: Curve,
    /// Roll-off frequency, Hz.
    pub rolloff: Curve,
    /// Coupling of the damper's lift.
    pub lift_coupling: Curve,
    /// Damping over the damper position (up to its first eight knots).
    pub low_position: Curve,
}

/// The noise a damper makes falling on its strings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DamperNoise {
    /// Level (linear gain).
    pub level: Curve,
    /// Knee.
    pub knee: Curve,
    /// Equaliser: a high-pass, a low shelf and a high shelf, each (Hz, dB,
    /// Q) (9 components).
    pub equalizer: Curve,
}
