//! A preset: the settings that configure an instrument, grouped as on
//! the trial's panels. Curves "per key" are the Fine curves of the value
//! they belong to, over the pitch (the MIDI key) unless their doc says
//! otherwise.
use serde::{Deserialize, Serialize};

mod bloom;
mod bounce;
mod dampers;
mod dynamics;
mod effects;
mod guitar;
mod hammer;
mod keys;
mod mics;
mod noises;
mod note_effects;
pub mod organ;
mod output;
mod pedals;
mod pickups;
mod reverb;
mod soundboard;
mod strings;
mod tuning;

pub use crate::instrument::VariationKind;
pub use bloom::Bloom;
pub use bounce::Bounce;
pub use dampers::Dampers;
pub use dynamics::Dynamics;
pub use effects::{
    Amp, Chorus, Compressor, Compressor2, Delay, Effect, EffectSlot, Equalizer, EqualizerBand, Flanger, Fuzz, Phaser,
    Tremolo, Wah,
};
pub use guitar::{DiatonicSwitch, Guitar, GuitarLegato};
pub use hammer::Hammer;
pub use keys::{Keys, Registers};
pub use mics::{BinauralHead, Bus, MicSend, Microphone, Microphones, OutputMode};
pub use noises::Noises;
pub use note_effects::NoteEffects;
pub use output::{LevelMode, Limiter, Output};
pub use pedals::{Pedal, Pedals};
pub use pickups::Pickups;
pub use reverb::Reverb;
pub use soundboard::Soundboard;
pub use strings::Strings;
pub use tuning::Tuning;

/// One preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub identity: Identity,
    pub tuning: Tuning,
    pub keys: Keys,
    pub registers: Registers,
    pub hammer: Hammer,
    pub dynamics: Dynamics,
    pub strings: Strings,
    pub soundboard: Soundboard,
    pub dampers: Dampers,
    pub noises: Noises,
    pub pedals: Pedals,
    pub celeste: Celeste,
    pub bloom: Bloom,
    pub bounce: Bounce,
    pub pickups: Pickups,
    pub guitar: Guitar,
    pub condition: Condition,
    pub note_effects: NoteEffects,
    pub microphones: Microphones,
    /// The effect rack's three slots, in signal order.
    pub effects: [EffectSlot; 3],
    pub reverb: Reverb,
    pub output: Output,
    /// A layered preset's parts, each its own engine, summed; empty for a
    /// plain preset.
    pub layers: Vec<Layer>,
}

/// The preset's name and the instrument it plays.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub name: String,
    pub description: String,
    /// The instrument's name (`steinwayny`); with `variant`, the instrument
    /// whose identity matches both plays the preset.
    pub instrument: String,
    /// The instrument's variant (`a`, `hands`); often empty.
    pub variant: String,
    /// A third name: without an exact match, the instrument whose name
    /// starts any of the three plays.
    pub extra: String,
}

impl Identity {
    /// Which of `instruments` plays the preset: with one, it plays every
    /// preset; otherwise the one whose identity matches the preset's: an
    /// exact name and variant pair, else the longest name that prefixes one
    /// of the preset identity's parts (`d4` for `d4v80`). *Inferred* from
    /// the shared names: the original loader's selection code is not traced.
    pub fn instrument_in(&self, instruments: &[crate::instrument::Identity]) -> Option<usize> {
        if instruments.len() == 1 {
            return Some(0);
        }
        let id = [&self.instrument, &self.variant, &self.extra];
        if let Some(i) = instruments.iter().position(|m| !m.name.is_empty() && *id[0] == m.name && *id[1] == m.variant)
        {
            return Some(i);
        }
        let mut matching: Vec<usize> = (0..instruments.len())
            .filter(|&i| !instruments[i].name.is_empty() && id.iter().any(|p| p.starts_with(&instruments[i].name)))
            .collect();
        matching.sort_by_key(|&i| std::cmp::Reverse(instruments[i].name.len()));
        matching.first().copied()
    }
}

/// A random variation of a value, drawn at each strike.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Variation {
    pub on: bool,
    pub kind: VariationKind,
    /// The range drawn from, in the value's units (an offset) or as a factor.
    pub low: f32,
    pub high: f32,
}

/// The instrument's state of wear (the trial's Condition, Mint to Worn): it
/// mistunes, mutates the strings and boundaries, varies the pickups, the
/// resonance sends and the damper noise.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Condition {
    /// 0 (mint) to 10 (worn).
    pub amount: f32,
    /// The seed of its random draws.
    pub seed: u32,
}

/// The celeste (felt between hammers and strings).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Celeste {
    /// Reversed Celeste, 0..1: the felt is in with the celeste pedal up.
    pub reversed: f32,
    /// Felt thickness, 0..1.
    pub felt_thickness: f32,
}

/// One part of a layered preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub name: String,
    /// Linear gain of the part's engine (ahead of its limiter).
    pub level: f32,
    /// Semitones.
    pub transpose: i32,
    /// The part's own preset; `None` plays the enclosing preset.
    pub preset: Option<Box<Preset>>,
}

impl Preset {
    /// A layered preset's parts, each as a preset of its own with its layer
    /// (empty for a plain preset). A layer without its own preset plays the
    /// enclosing one; a part is named "preset / layer" and keeps its own
    /// room, effect and limiter switches (each layer is its own engine).
    pub fn parts(&self) -> Vec<(Preset, &Layer)> {
        self.layers
            .iter()
            .map(|layer| {
                let mut part = layer.preset.as_deref().cloned().unwrap_or_else(|| self.clone());
                part.layers.clear();
                part.identity.name = format!("{} / {}", self.identity.name, layer.name);
                part.identity.description.clear();
                (part, layer)
            })
            .collect()
    }
}
