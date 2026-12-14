//! The built-in MIDI mapping "Four keyboards": channel 1 plays the pedal,
//! channels 2–4 the three manuals; a program change recalls a
//! combination; the mod wheel is the crescendo pedal, the expression
//! controller the first box's pedal, and controller 123 lets go of its
//! channel's keyboard.
//!
//! Note-ons with velocity 0 are note-offs. A program change p recalls
//! combination p mod 10 of bank ⌊p/10⌋ [inferred: the combination system
//! counts ten combinations per bank].
//!
//! The controllers, measured on the 2.1.2 trial on 2026-11-23 and 24 (each
//! of the 128 over a held chord, at 127 on Baroque Cathedral I and at 0 on
//! Romantic Church - Crescendo, whose stops stand in boxes; then those
//! that changed the render on each of the 16 channels):
//! * 1, on any channel: the crescendo pedal at value/127 (ours with the
//!   preset's pedal set to it scores 0.07–0.25 against the trial at 1,
//!   32, 64 and 127);
//! * 11, on any channel: the first expression box's pedal at value/127
//!   (ours with the preset's pedal at 0 and at 0.5 scores 0.0 against the
//!   trial at 0 and 64; the other two boxes' pedals have no controller);
//! * 123, on channels 1–4: the keys of that channel's keyboard are let
//!   go, the others' sound on; on channels 5–16 nothing;
//! * 120, on any channel: the output is digital silence until the next
//!   note. Not mapped here: the engine has no such reset yet.
//!
//! Nothing else is mapped: not the sustain (64) or the sostenuto (66),
//! the volume (7), the bend wheel or the pressures.

use super::{Action, Event};

/// The controller of the crescendo pedal.
pub const MOD_WHEEL: u8 = 1;
/// The controller of the first expression box's pedal.
pub const EXPRESSION: u8 = 11;
const ALL_NOTES_OFF: u8 = 123;

/// The mapping of one channel message, or `None`.
pub fn four_keyboards(message: &[u8]) -> Option<Action> {
    let (&status, data) = message.split_first()?;
    let channel = usize::from(status & 0x0f);
    let kind = status & 0xf0;
    let keyboard = channel;
    match kind {
        0x90 | 0x80 if keyboard < 4 => {
            let key = u32::from(*data.first()?);
            // A data byte is seven bits.
            let velocity = *data.get(1)? & 0x7f;
            if kind == 0x90 && velocity != 0 {
                Some(Action::NoteOn { keyboard, key, velocity: f32::from(velocity) / 127.0 })
            } else {
                Some(Action::NoteOff { keyboard, key })
            }
        }
        0xc0 => {
            let program = usize::from(*data.first()?);
            Some(Action::Combination { bank: program / 10, combination: program % 10 })
        }
        0xb0 => match (*data.first()?, *data.get(1)? & 0x7f) {
            (MOD_WHEEL, value) => Some(Action::Crescendo { value: f32::from(value) / 127.0 }),
            (EXPRESSION, value) => Some(Action::Expression { swell_box: 0, value: f32::from(value) / 127.0 }),
            (ALL_NOTES_OFF, _) if keyboard < 4 => Some(Action::KeyboardOff { keyboard }),
            _ => None,
        },
        _ => None,
    }
}

/// Timed messages (seconds) as engine events at `sample_rate`: each at
/// ⌊t·rate⌋, in order. Times summed in floating point miss a whole frame by
/// one now and then; a file's messages belong on [`events_at_frames`].
pub fn events(messages: &[(f64, Vec<u8>)], sample_rate: f64) -> Vec<Event> {
    messages
        .iter()
        .filter_map(|(t, m)| four_keyboards(m).map(|action| Event { frame: (t * sample_rate).floor() as u64, action }))
        .collect()
}

/// Messages already placed on sample frames as engine events, in order.
pub fn events_at_frames(messages: &[(u64, Vec<u8>)]) -> Vec<Event> {
    messages.iter().filter_map(|(frame, m)| four_keyboards(m).map(|action| Event { frame: *frame, action })).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_controllers_four_keyboards_maps() {
        // The mod wheel is the crescendo pedal, on any channel.
        assert_eq!(four_keyboards(&[0xb0, 1, 127]), Some(Action::Crescendo { value: 1.0 }));
        assert_eq!(four_keyboards(&[0xb9, 1, 0]), Some(Action::Crescendo { value: 0.0 }));
        // All-notes-off lets go of its own channel's keyboard, and there are four.
        assert_eq!(four_keyboards(&[0xb2, 123, 0]), Some(Action::KeyboardOff { keyboard: 2 }));
        assert_eq!(four_keyboards(&[0xb4, 123, 0]), None);
        // The expression controller is the first box's pedal, on any channel.
        assert_eq!(four_keyboards(&[0xbf, 11, 0]), Some(Action::Expression { swell_box: 0, value: 0.0 }));
        // The sustain, the sostenuto, the volume and all-sound-off are not mapped.
        for controller in [64, 66, 7, 120] {
            assert_eq!(four_keyboards(&[0xb1, controller, 127]), None);
        }
    }
}
