//! The notes of a standard MIDI file (format 0 or 1, ticks per quarter),
//! with times in seconds through its tempo map. The file is read by
//! [`omnicoustic::MidiFile`], the reader the renders themselves use.
use crate::Error;
use omnicoustic::MidiFile;

/// One played note.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Note {
    pub key: u8,
    pub on: f64,
    pub off: f64,
    /// The pitch wheel rests at centre from the note's start to its end.
    /// A note the wheel moves has no one frequency per partial to compare.
    pub steady: bool,
}

/// What the note list reads from the file: a key going down or up, or the
/// pitch wheel moving (to centre or away from it).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Message {
    Up(u8),
    Wheel { centred: bool },
    Down(u8),
}

/// Note-ons (velocity > 0) paired with their note-offs, in onset order.
/// At one time a key's note-off is taken before its note-on. A note still
/// held at the end closes at the last note event.
pub(crate) fn notes(path: &str) -> Result<Vec<Note>, Error> {
    let bytes = std::fs::read(path).map_err(|source| Error::ReadMidi { path: path.to_owned(), source })?;
    let file = MidiFile::parse(&bytes).map_err(|source| Error::Midi { path: path.to_owned(), source })?;
    let (mut events, _) = file.timed(|m| match (m[0] & 0xf0, m.get(1), m.get(2)) {
        (0x90, Some(&key), Some(&velocity)) if velocity > 0 => Some(Message::Down(key)),
        (0x80 | 0x90, Some(&key), _) => Some(Message::Up(key)),
        // 14 bits, centre 8192.
        (0xe0, Some(&low), Some(&high)) => Some(Message::Wheel { centred: (low, high) == (0, 64) }),
        _ => None,
    });
    events.sort_by(|(ta, a), (tb, b)| ta.total_cmp(tb).then(a.cmp(b)));
    let last = events.iter().rev().find(|(_, m)| !matches!(m, Message::Wheel { .. })).map_or(0.0, |(time, _)| *time);
    // (key, onset, steady so far), and whether the wheel is off centre.
    let mut held: Vec<(u8, f64, bool)> = Vec::new();
    let mut bent = false;
    let mut out = Vec::new();
    for (time, message) in events {
        match message {
            Message::Down(key) => held.push((key, time, !bent)),
            Message::Up(key) => {
                if let Some(i) = held.iter().position(|h| h.0 == key) {
                    let (key, on, steady) = held.remove(i);
                    out.push(Note { key, on, off: time, steady });
                }
            }
            Message::Wheel { centred } => {
                // A message that leaves the wheel at centre moves nothing.
                if bent || !centred {
                    for h in &mut held {
                        h.2 = false;
                    }
                }
                bent = !centred;
            }
        }
    }
    out.extend(held.into_iter().map(|(key, on, steady)| Note { key, on, off: last, steady }));
    out.sort_by(|a, b| a.on.total_cmp(&b.on));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_pair_and_a_damaged_file_is_an_error() {
        let dir = std::env::temp_dir().join(format!("compare-midi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary folder");
        let path = dir.join("a.mid");
        let score = omnicoustic::Score::new(60.0)
            .note(0.0, 1.0, "C4", 64)
            .and_then(|s| s.note(1.0, 0.5, "C4", 64))
            .expect("two notes");
        std::fs::write(&path, score.to_midi()).expect("the file is written");
        let found = notes(path.to_str().expect("a UTF-8 path")).expect("the file reads");
        assert_eq!(
            found.iter().map(|n| (n.key, n.on, n.off, n.steady)).collect::<Vec<_>>(),
            vec![(60, 0.0, 1.0, true), (60, 1.0, 1.5, true)]
        );
        // Cut inside the track: an error, not a panic.
        let bytes = score.to_midi();
        std::fs::write(&path, &bytes[..bytes.len() - 5]).expect("the file is written");
        assert!(matches!(notes(path.to_str().expect("a UTF-8 path")), Err(Error::Midi { .. })));
        std::fs::remove_dir_all(&dir).expect("the folder is removed");
    }
}
