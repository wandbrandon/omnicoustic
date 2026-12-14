//! How what MIDI devices send plays an instrument's keyboards. An organ's
//! keyboards are channels to its engine (0 the pedalboard, then the
//! manuals); a device sends on whichever channel it is set to, so its
//! messages are routed by a [`Mapping`] first. A keyed instrument takes
//! them as sent.
//!
//! The three mappings are the trial's built-in ones, measured on the 2.1.2
//! trial on 2026-11-27 (a note on each of the 16 channels and at keys 24 to
//! 96 under each, against "Four keyboards" by render hash):
//! * "One keyboard simple", what it starts with whatever the preset names:
//!   every channel plays the second manual, each key as it is;
//! * "One keyboard split": on every channel, the keys below 48 play the
//!   pedalboard an octave higher and the keys from 48 on play the second
//!   manual an octave lower;
//! * "Four keyboards": channels 1 to 4 play the pedalboard and the three
//!   manuals, and the other channels nothing.
//!
//! The crescendo (controller 1) and the first expression pedal (11) answer
//! on every channel under all three; only "Four keyboards" takes a program
//! change, as a combination.
use crate::MidiMessage;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};

/// The keyboard an organ's one-keyboard mappings play at first: its second manual.
pub const MAIN_KEYBOARD: u8 = 2;
/// The pedalboard, among an organ's keyboards.
const PEDALBOARD: u8 = 0;
/// The first key of the manual's half under [`Mapping::Split`].
const SPLIT_KEY: u8 = 48;
const OCTAVE: u8 = 12;
/// A mapping as one number: its kind times this, plus its keyboard.
const KINDS: u16 = 256;

/// How a device's channel messages play the instrument.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mapping {
    /// As sent: a keyed instrument's way, and an organ's "Four keyboards".
    #[default]
    Channels,
    /// Every channel plays `keyboard` ("One keyboard simple").
    One { keyboard: u8 },
    /// Every channel plays the pedalboard with its low keys and `keyboard`
    /// with the others ("One keyboard split").
    Split { keyboard: u8 },
}

impl Mapping {
    /// The keyboard one-keyboard mappings play; none when the channels choose.
    pub fn keyboard(self) -> Option<u8> {
        match self {
            Mapping::Channels => None,
            Mapping::One { keyboard } | Mapping::Split { keyboard } => Some(keyboard),
        }
    }

    /// The same mapping playing `keyboard`; channels go on choosing theirs.
    #[must_use]
    pub fn on(self, keyboard: u8) -> Self {
        match self {
            Mapping::Channels => Mapping::Channels,
            Mapping::One { .. } => Mapping::One { keyboard },
            Mapping::Split { .. } => Mapping::Split { keyboard },
        }
    }

    /// Where a key sent on `channel` plays: the keyboard's channel and the
    /// key there.
    fn key(self, channel: u8, key: u8) -> (u8, u8) {
        match self {
            Mapping::Channels => (channel, key),
            Mapping::One { keyboard } => (keyboard, key),
            Mapping::Split { .. } if key < SPLIT_KEY => (PEDALBOARD, key + OCTAVE),
            Mapping::Split { keyboard } => (keyboard, key - OCTAVE),
        }
    }

    /// `message` as the instrument takes it.
    pub fn route(self, message: MidiMessage) -> MidiMessage {
        match message {
            MidiMessage::NoteOn { channel, key, velocity } => {
                let (channel, key) = self.key(channel, key);
                MidiMessage::NoteOn { channel, key, velocity }
            }
            MidiMessage::NoteOff { channel, key, velocity } => {
                let (channel, key) = self.key(channel, key);
                MidiMessage::NoteOff { channel, key, velocity }
            }
            // Only channels that are keyboards recall combinations.
            MidiMessage::Program { .. } if self != Mapping::Channels => MidiMessage::Unplayed,
            other => other,
        }
    }

    fn code(self) -> u16 {
        match self {
            Mapping::Channels => 0,
            Mapping::One { keyboard } => KINDS + u16::from(keyboard),
            Mapping::Split { keyboard } => 2 * KINDS + u16::from(keyboard),
        }
    }

    fn from_code(code: u16) -> Self {
        let keyboard = (code % KINDS) as u8;
        match code / KINDS {
            1 => Mapping::One { keyboard },
            2 => Mapping::Split { keyboard },
            _ => Mapping::Channels,
        }
    }
}

/// The mapping in force, shared by whoever chooses it (the session, as an
/// instrument comes in; a window) and the threads the devices' messages
/// arrive on, which never wait for it. Clones share it.
#[derive(Clone, Debug, Default)]
pub struct Keyboards(Arc<AtomicU16>);

impl Keyboards {
    pub fn mapping(&self) -> Mapping {
        Mapping::from_code(self.0.load(Ordering::Relaxed))
    }

    pub fn set(&self, mapping: Mapping) {
        self.0.store(mapping.code(), Ordering::Relaxed);
    }

    /// `message` from a device, as the instrument takes it now.
    pub fn route(&self, message: MidiMessage) -> MidiMessage {
        self.mapping().route(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(channel: u8, key: u8) -> MidiMessage {
        MidiMessage::NoteOn { channel, key, velocity: 90 }
    }

    #[test]
    fn one_keyboard_takes_every_channel() {
        let one = Mapping::One { keyboard: MAIN_KEYBOARD };
        for channel in 0..16 {
            assert_eq!(one.route(on(channel, 60)), on(2, 60));
        }
        assert_eq!(one.on(0).route(on(5, 40)), on(0, 40));
        let program = MidiMessage::Program { channel: 0, program: 3 };
        assert_eq!(one.route(program), MidiMessage::Unplayed);
        assert_eq!(Mapping::Channels.route(program), program);
    }

    #[test]
    fn the_split_gives_the_low_keys_to_the_pedalboard() {
        let split = Mapping::Split { keyboard: MAIN_KEYBOARD };
        assert_eq!(split.route(on(7, 24)), on(0, 36));
        assert_eq!(split.route(on(7, 47)), on(0, 59));
        assert_eq!(split.route(on(7, 48)), on(2, 36));
        let off = MidiMessage::NoteOff { channel: 3, key: 72, velocity: 0 };
        assert_eq!(split.route(off), MidiMessage::NoteOff { channel: 2, key: 60, velocity: 0 });
    }

    #[test]
    fn the_shared_mapping_is_the_one_set_last() {
        let keyboards = Keyboards::default();
        assert_eq!(keyboards.route(on(4, 60)), on(4, 60));
        let other = keyboards.clone();
        other.set(Mapping::Split { keyboard: 3 });
        assert_eq!(keyboards.mapping(), Mapping::Split { keyboard: 3 });
        assert_eq!(keyboards.route(on(4, 60)), on(3, 48));
    }
}
