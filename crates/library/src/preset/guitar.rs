//! The guitar's and harp's playing: keyswitches, pedals, legato and
//! fingering.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Guitar {
    pub diatonic_switch: DiatonicSwitch,
    /// The diatonic mode: with the keyswitches on, where the harp's key
    /// list extends down to (2..=11).
    pub diatonic_mode: u32,
    /// Easy fingering: the strings take their wide ranges.
    pub easy_fingering: bool,
    pub legato: GuitarLegato,
    /// Virtuosity, 0..1: the string event's chance and the fret detune
    /// (1 − virtuosity).
    pub virtuosity: f32,
    /// Guitar body: shifts the body resonances (0..1 over the body curve).
    pub body: f32,
    /// The articulations that act only while their key is held, one bit
    /// per articulation code.
    pub momentary_articulations: u32,
    /// Pinch harmonic point, with its per-key curve.
    pub pinch_harmonic_point: f32,
    pub pinch_harmonic_point_per_key: Curve,
}

/// The Diatonic Mode switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiatonicSwitch {
    /// Guitars take the wide string ranges.
    Off,
    /// The harp's pedals set each string's accidental (the Diatonic harps).
    Pedals,
    /// The guitars' keyswitches, hand and string mutes; harps glide
    /// chromatically, arm the string event and extend the key list below
    /// the instrument's range; the condition leaves the impedance and the
    /// tuning as they are.
    Keyswitches,
}

/// Guitar Legato: which neighbouring notes on a string play legato.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuitarLegato {
    Off,
    /// Within 3 semitones.
    Near,
    /// Within 100 semitones, with tapping.
    Tapping,
}

impl GuitarLegato {
    /// The largest key distance that plays legato.
    pub fn span(self) -> Option<f32> {
        match self {
            GuitarLegato::Off => None,
            GuitarLegato::Near => Some(3.0),
            GuitarLegato::Tapping => Some(100.0),
        }
    }
}
