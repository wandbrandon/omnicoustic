//! An instrument's physical model, grouped by the physics each part
//! describes. Keys are internal keys (the MIDI note for every factory
//! instrument); a curve "over the keyboard" is read at the key's pitch.
use crate::Sample;
use serde::{Deserialize, Serialize};

mod bloom;
mod boundary;
mod carry;
mod celeste;
mod clavinet;
mod dampers;
mod diffusion;
mod extra_partials;
mod guitar;
mod hammer;
mod harp_reverb;
mod identity;
mod keys;
mod level;
mod mics;
mod modes;
mod noises;
pub mod organ;
mod output;
mod percussion;
mod phantom;
mod pickup;
mod pinch;
mod planes;
mod rattle;
mod rows;
mod second_source;
mod soundboard;
mod strike;
mod string_network;
mod strings;
mod tuning;
mod wah;
mod woosh;

pub use bloom::Bloom;
pub use boundary::{ModeBoundary, SecondArray};
pub use carry::Carry;
pub use celeste::Celeste;
pub use clavinet::Clavinet;
pub use dampers::{DamperBand, DamperCoupling, DamperNoise, Dampers};
pub use diffusion::Diffusion;
pub use extra_partials::{ExtraGroup, ExtraPartials, ExtraPlacement};
pub use guitar::{Guitar, HandNoise, HandNoises, LegatoNote};
pub use hammer::{Hammer, HardnessTable};
pub use harp_reverb::HarpReverb;
pub use identity::Identity;
pub use keys::{KeyPartials, Keys};
pub use level::Level;
pub use mics::Mics;
pub use modes::{Modes, PhaseOffsets};
pub use noises::{Noises, SampleSlice};
pub use output::Output;
pub use percussion::{LevelVariation, NoiseBand, NoiseRecipe, Percussion, SampleRecipes, VariationKind};
pub use phantom::Phantom;
pub use pickup::{Pickup, Preamp};
pub use pinch::Pinch;
pub use planes::{PlaneDelay, Planes};
pub use rattle::Rattle;
pub use rows::Rows;
pub use second_source::SecondSource;
pub use soundboard::{PickupReverb, Plate, Soundboard, StringGroup};
pub use strike::Strike;
pub use string_network::StringNetwork;
pub use strings::Strings;
pub use tuning::Tuning;
pub use wah::Wah;
pub use woosh::Woosh;

/// One instrument's physical model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Instrument {
    pub identity: Identity,
    /// Its recorded samples (action noises, the K2's excitation, the rattle
    /// grain, the binaural head). Stored beside `instrument.ron`, as WAV
    /// files ([`crate::files`]), not in it.
    #[serde(skip)]
    pub samples: Vec<Sample>,
    pub kind: InstrumentKind,
    pub keys: Keys,
    pub tuning: Tuning,
    pub strings: Strings,
    pub hammer: Hammer,
    pub strike: Strike,
    pub level: Level,
    pub dampers: Dampers,
    pub modes: Modes,
    pub boundary: ModeBoundary,
    pub rows: Rows,
    pub extra_partials: ExtraPartials,
    pub phantom: Phantom,
    pub planes: Planes,
    pub pickup: Pickup,
    pub clavinet: Clavinet,
    pub pinch: Pinch,
    pub celeste: Celeste,
    pub bloom: Bloom,
    pub guitar: Guitar,
    pub carry: Carry,
    pub string_network: StringNetwork,
    pub soundboard: Soundboard,
    pub percussion: Percussion,
    pub second_source: SecondSource,
    pub noises: Noises,
    pub rattle: Rattle,
    pub woosh: Woosh,
    pub harp_reverb: HarpReverb,
    pub diffusion: Diffusion,
    pub mics: Mics,
    pub output: Output,
    pub wah: Wah,
}

/// What kind of sound source the instrument is, which selects parts of the
/// engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstrumentKind {
    /// Strings over a soundboard (pianos, harpsichords, virginal, the synth).
    /// Condition mutates the string offsets and glides decay exponentially.
    Strings,
    /// Electric piano with pickups (Electra, Pianets, Vintage Tines MKI,
    /// Vintage Reeds W1). No damper noise; the damper drop is a row of
    /// partials.
    PickupElectricPiano,
    /// Struck bars, plates and pans (celesta, vibraphone, marimba, steel
    /// drum). Condition does not detune them and sympathetic resonance is
    /// weaker.
    StruckBars,
    /// Clavinet D6. Pole data for the extra partials, pickup weights and a
    /// held-key lift when the pickup mode is set.
    Clavinet,
    /// Harp. Restrike fade, pedals, glissando and a pedal floor held at 1.
    Harp,
    /// Vintage Tines MKII. Behaves like the pickup electric piano, but the
    /// partial levels come from the spectrum-profile equaliser after the
    /// pickups.
    SpectrumEqElectricPiano,
    /// Classical guitar. Chromatic glissando, phase-flipped strings and the
    /// Guitar Body curve on the extra partials.
    Guitar,
    /// A guitar without the body curve.
    GuitarWithoutBodyCurve,
}

impl InstrumentKind {
    pub fn is_guitar(self) -> bool {
        matches!(self, Self::Guitar | Self::GuitarWithoutBodyCurve)
    }

    /// Either pickup electric piano: these have no damper noise, and their
    /// damper drop is a row of partials.
    pub fn is_electric_piano(self) -> bool {
        matches!(self, Self::PickupElectricPiano | Self::SpectrumEqElectricPiano)
    }
}
