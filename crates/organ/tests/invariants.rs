//! Implicit invariants of the organ's MIDI mapping. (The engine as a whole
//! is exercised through the player in `crates/omnicoustic/tests/invariants.rs`,
//! which plays random streams on the church organ.)
use organ::engine::Action;
use organ::engine::midi::{events, events_at_frames, four_keyboards};

// INVARIANT: the "Four keyboards" mapping is total over every channel message
// (status 0x00..=0xff, data bytes 0..=255, also short messages) and its
// actions carry what the console indexes with: a keyboard 0..4 (keyboard.rs
// `COMPASS.get(keyboard)` guards the rest), velocities in 0..=2 (bytes up
// to 255 divided by 127 are only meant to be 0..=1), a combination with
// `combination < 10`, a crescendo/expression value in 0..=1 for data bytes
// below 128. Exhaustive over 256^3 messages. PROVED for data bytes < 128; for
// bytes above, the values reach 255/127 = 2.0 (a controller value is not a MIDI
// data byte there), which the engine then clamps or ignores.
#[test]
fn the_four_keyboards_mapping_is_total_and_in_range() {
    for status in 0..=255u8 {
        let _ = four_keyboards(&[]);
        let _ = four_keyboards(&[status]);
        let _ = four_keyboards(&[status, 1]);
        for a in 0..=255u8 {
            for b in 0..=255u8 {
                let Some(action) = four_keyboards(&[status, a, b]) else { continue };
                let valid = a < 128 && b < 128;
                match action {
                    Action::NoteOn { keyboard, key, velocity } => {
                        assert!(keyboard < 4 && key == u32::from(a) && velocity > 0.0);
                        if valid {
                            assert!(velocity <= 1.0);
                        }
                    }
                    Action::NoteOff { keyboard, key } => assert!(keyboard < 4 && key == u32::from(a)),
                    Action::Combination { bank, combination } => {
                        assert!(combination < 10 && bank * 10 + combination == usize::from(a));
                    }
                    Action::Crescendo { value } | Action::Expression { value, .. } => {
                        assert!(value >= 0.0);
                        if valid {
                            assert!(value <= 1.0);
                        }
                    }
                    Action::KeyboardOff { keyboard } => assert!(keyboard < 4),
                    other => panic!("unexpected action {other:?}"),
                }
            }
        }
    }
}

// INVARIANT broken: the mapping answers a note-on of velocity 0 as a
// note-off (midi.rs:46 `velocity != 0`) with the key as sent; for a velocity byte of 128..=255
// (not MIDI) it plays the note at velocity 128/127 > 1 (above full), where the
// wire protocol has 7-bit velocities: a corrupt stream plays louder than
// a full-velocity note. Who controls it: MIDI bytes. COUNTEREXAMPLE.
#[test]
#[ignore = "counterexample: four_keyboards(&[0x91, 60, 255]) is a note-on of velocity 2.0 (255/127)"]
fn a_velocity_byte_above_127_is_not_louder_than_full() {
    let Some(Action::NoteOn { velocity, .. }) = four_keyboards(&[0x91, 60, 255]) else { panic!("no note-on") };
    assert!(velocity <= 1.0, "velocity {velocity}");
}

// INVARIANT: converting times to frames never panics or wraps for any time
// that is a number: negative, NaN, infinite and huge times saturate at
// the float-to-integer cast (0 for negative and NaN, u64::MAX for huge), and the
// events keep the order given. PROVED by the saturating `as u64` cast semantic
// (Rust reference) and checked over a list of awkward times.
#[test]
fn event_times_saturate_instead_of_wrapping() {
    let on = vec![0x91u8, 60, 100];
    let times = [0.0, 1e-9, 0.5, 1e12, 1e30, f64::INFINITY, f64::NEG_INFINITY, f64::NAN, -3.0];
    let messages: Vec<(f64, Vec<u8>)> = times.iter().map(|t| (*t, on.clone())).collect();
    let list = events(&messages, 48_000.0);
    assert_eq!(list.len(), times.len());
    assert_eq!(list[4].frame, u64::MAX);
    assert_eq!(list[5].frame, u64::MAX);
    assert_eq!(list[6].frame, 0);
    assert_eq!(list[7].frame, 0);
    assert_eq!(list[8].frame, 0);
    let frames: Vec<(u64, Vec<u8>)> = vec![(u64::MAX, on)];
    assert_eq!(events_at_frames(&frames).len(), 1);
}
