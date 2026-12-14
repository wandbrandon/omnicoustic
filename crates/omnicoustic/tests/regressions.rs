//! Property tests of bugs the history fixed, over omnicoustic's public API.
use omnicoustic::{MidiFile, MidiMessage, Score};
use proptest::prelude::*;

/// A one-track file with `division` ticks per beat holding `body`.
fn one_track(division: u16, body: &[u8]) -> Vec<u8> {
    let mut file = b"MThd\0\0\0\x06\0\x01\0\x01".to_vec();
    file.extend(division.to_be_bytes());
    file.extend(b"MTrk");
    file.extend((body.len() as u32).to_be_bytes());
    file.extend(body);
    file
}

/// Track bodies of every kind of event, valid or not: mostly bytes that look like MIDI.
fn track_bytes() -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(
        prop_oneof![
            4 => any::<u8>(),
            2 => prop_oneof![Just(0x90u8), Just(0x80), Just(0xb0), Just(0xe0), Just(0xc0)],
            2 => prop_oneof![Just(0xffu8), Just(0xf0), Just(0xf7), Just(0x7f), Just(0x80 | 0x7f)],
            2 => 0u8..0x80,
        ],
        0..80,
    )
}

/// Every way a file can be read: whatever the parse gives must be usable.
fn use_every_way(file: &MidiFile) {
    let (kept, end) = file.timed(|m| Some(m.to_vec()));
    assert!(end.is_finite() && end >= 0.0);
    assert!(kept.windows(2).all(|p| p[0].0 <= p[1].0), "messages in time order");
    let (frames, _) = file.timed_frames(48_000, |m| Some(m[0]));
    assert_eq!(frames.len(), kept.len());
    assert!(frames.windows(2).all(|p| p[0].0 <= p[1].0), "frames in time order");
    let score = Score::from_file(file);
    let _ = score.duration();
    let _ = score.to_midi();
}

proptest! {
    /// a6304f2, 7ba522d: the MIDI reader checks every length it reads, so any bytes are a file or an error, never a panic.
    #[test]
    fn any_bytes_are_a_midi_file_or_an_error(bytes in proptest::collection::vec(any::<u8>(), 0..120)) {
        if let Ok(file) = MidiFile::parse(&bytes) {
            use_every_way(&file);
        }
        let _ = Score::from_midi(&bytes);
    }

    /// a6304f2: a file with a good header and any track body is a file or an error; a file that reads can be played every way.
    #[test]
    fn any_track_body_is_read_or_refused(division in 1u16..0x8000, body in track_bytes()) {
        if let Ok(file) = MidiFile::parse(&one_track(division, &body)) {
            use_every_way(&file);
        }
    }

    /// a6304f2: a track that claims more than it holds is refused or read to its end, wherever it is cut.
    #[test]
    fn a_file_cut_anywhere_is_read_or_refused(
        notes in proptest::collection::vec((0.0f64..10.0, 0.05f64..2.0, 0u8..128, 1u8..128), 1..8),
        cut in 0usize..400,
    ) {
        let mut score = Score::new(120.0);
        for (start, length, key, velocity) in notes {
            score = score.note_at(start, length, key, velocity).expect("a valid note");
        }
        let bytes = score.to_midi();
        let cut = cut % (bytes.len() + 1);
        if let Ok(file) = MidiFile::parse(&bytes[..cut]) {
            use_every_way(&file);
        }
        // One byte of the whole file changed.
        for at in [cut % bytes.len(), (cut * 7) % bytes.len()] {
            let mut damaged = bytes.clone();
            damaged[at] ^= 0xff;
            if let Ok(file) = MidiFile::parse(&damaged) {
                use_every_way(&file);
            }
        }
    }

    /// a6304f2: what a score writes, the reader reads back as the same notes, each a note-on and a note-off, within a tick.
    #[test]
    fn a_written_score_reads_back_as_its_notes(
        notes in proptest::collection::vec((0.0f64..10.0, 0.05f64..2.0, 0u8..128, 1u8..128), 1..10),
    ) {
        let mut score = Score::new(120.0);
        for &(start, length, key, velocity) in &notes {
            score = score.note_at(start, length, key, velocity).expect("a valid note");
        }
        let file = MidiFile::parse(&score.to_midi()).expect("a written file reads");
        let (messages, _) = file.timed(|m| Some(m.to_vec()));
        let mut on: Vec<(u8, u8)> = messages.iter().filter(|(_, m)| m[0] & 0xf0 == 0x90).map(|(_, m)| (m[1], m[2])).collect();
        let off = messages.iter().filter(|(_, m)| m[0] & 0xf0 == 0x80).count();
        let mut want: Vec<(u8, u8)> = notes.iter().map(|&(_, _, key, velocity)| (key, velocity)).collect();
        on.sort_unstable();
        want.sort_unstable();
        prop_assert_eq!(on, want);
        prop_assert_eq!(off, notes.len());
        for &(start, _, key, _) in &notes {
            prop_assert!(
                messages.iter().any(|(t, m)| m[0] & 0xf0 == 0x90 && m[1] == key && (t - start).abs() < 0.0025),
                "note {key} at {start}"
            );
        }
    }
}

proptest! {
    /// 918d899: a message read from a device's bytes never carries a key or velocity past 127, a channel past 15, a bend outside the wheel's
    /// range or a pedal outside 0..=1, whatever the bytes (data bytes with their top bit set included).
    #[test]
    fn a_message_read_from_any_bytes_is_in_range(bytes in proptest::collection::vec(any::<u8>(), 0..5)) {
        match MidiMessage::parse(&bytes) {
            Some(MidiMessage::NoteOn { channel, key, velocity } | MidiMessage::NoteOff { channel, key, velocity }) => {
                prop_assert!(channel < 16 && key < 128 && velocity < 128);
            }
            Some(MidiMessage::PitchBend { channel, value }) => {
                prop_assert!(channel < 16 && (-1.0..1.0).contains(&value), "{value}");
            }
            Some(MidiMessage::Pedal(_, value)) => prop_assert!((0.0..=1.0).contains(&value), "{value}"),
            Some(MidiMessage::Controller { channel, number, value }) => {
                prop_assert!(channel < 16 && number < 128 && value < 128);
            }
            _ => {}
        }
    }
}

/// a6304f2, the original failing inputs: lengths that run past their track, and a delta time of more than four bytes.
#[test]
fn lengths_past_the_track_are_refused() {
    for body in [
        vec![0x00, 0xff, 0x01, 0xff, 0xff, 0xff, 0x7f],
        vec![0x00, 0xf0, 0xff, 0xff, 0xff, 0x7f, 0x01],
        vec![0xff, 0xff, 0xff, 0xff, 0x7f, 0x90, 60, 64],
        vec![0x00, 0x90, 60],
    ] {
        assert!(MidiFile::parse(&one_track(480, &body)).is_err(), "{body:?}");
    }
}
