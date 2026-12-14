//! A [`Score`] of timed notes and pedals, note names, and Standard MIDI
//! Files read ([`MidiFile`], [`Score::from_midi`]) and written
//! ([`Score::to_midi`]).
use crate::{Error, MidiMessage, Result};
use engine::{Event, PedalInput};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Action {
    // Declared in the order simultaneous events are applied: releases
    // before strikes, so a repeated note re-strikes cleanly.
    /// Key, release velocity (0 when none was given) and channel.
    NoteOff(u8, u8, u8),
    Pedal(PedalInput, f32),
    /// A channel's bend wheel (−1..1).
    PitchBend(u8, f32),
    /// Key, velocity and channel.
    NoteOn(u8, u8, u8),
    /// Any other message, as it was read: a controller, a program change
    /// or a pressure for the instrument that plays it, and one none plays.
    Other(MidiMessage),
}

/// MIDI channel 10, General MIDI's percussion: a keyed instrument plays
/// nothing a file sends on it, notes or pedals, as the trial does (9.2.5,
/// measured 2026-11-23: a note on channel 10 renders silence with
/// `--midi-channel all` and with `--midi-channel 10`, and a sustain pedal
/// sent on it holds nothing).
pub const PERCUSSION_CHANNEL: u8 = 9;

/// Timed notes and pedal changes. Positions are in beats at a fixed tempo;
/// the `_at` variants take seconds.
#[derive(Debug, Clone)]
pub struct Score {
    bpm: f64,
    tail: f64,
    events: Vec<(f64, Action)>,
    /// The MIDI file's end-of-track time ([`Score::from_midi`]).
    end: Option<f64>,
    /// Simultaneous events play in the order given (a MIDI file's, as the
    /// trial's player does: a chord struck under the glissando pedal with
    /// the held note released at the same tick glides from it); otherwise
    /// releases, then pedals, then strikes.
    in_order: bool,
}

impl Score {
    /// `bpm` beats per minute; the default release tail is 3 s.
    pub fn new(bpm: f64) -> Self {
        Self { bpm, tail: 3.0, events: Vec::new(), end: None, in_order: false }
    }

    pub fn seconds_per_beat(&self) -> f64 {
        60.0 / self.bpm
    }

    /// Seconds rendered after the last event.
    pub fn tail(mut self, seconds: f64) -> Self {
        self.tail = seconds.max(0.0);
        self
    }

    /// A note at `beat` lasting `beats`; `note` is a name such as `"D#5"`.
    ///
    /// # Errors
    ///
    /// A note name that does not read ([`midi_note`]), or as [`Self::note_at`].
    pub fn note(self, beat: f64, beats: f64, note: &str, velocity: u8) -> Result<Self> {
        let spb = self.seconds_per_beat();
        self.note_at(beat * spb, beats * spb, midi_note(note)?, velocity)
    }

    /// A note by MIDI number, timed in seconds.
    ///
    /// # Errors
    ///
    /// [`Error::Velocity`] for a key above 127 or a velocity outside 1..=127, and
    /// [`Error::NoteTime`] for a negative or non-finite start or a duration that is not positive.
    pub fn note_at(mut self, start: f64, duration: f64, key: u8, velocity: u8) -> Result<Self> {
        if key > 127 || !(1..=127).contains(&velocity) {
            return Err(Error::Velocity { key, velocity });
        }
        if !(start >= 0.0 && duration > 0.0) {
            return Err(Error::NoteTime { key, start, duration });
        }
        self.events.push((start, Action::NoteOn(key, velocity, 0)));
        self.events.push((start + duration, Action::NoteOff(key, 0, 0)));
        Ok(self)
    }

    /// The pedal on CC 64 (a piano's sustain pedal) down from `beat` to
    /// `until` (beats).
    pub fn pedal(self, beat: f64, until: f64) -> Self {
        let spb = self.seconds_per_beat();
        self.pedal_at(beat * spb, until * spb)
    }

    pub fn pedal_at(mut self, start: f64, end: f64) -> Self {
        self.events.push((start.max(0.0), Action::Pedal(PedalInput::Cc64, 1.0)));
        self.events.push((end.max(start), Action::Pedal(PedalInput::Cc64, 0.0)));
        self
    }

    /// The pedal on CC 67 (a piano's soft pedal) down from `start` to `end`
    /// (seconds).
    pub fn soft_at(mut self, start: f64, end: f64) -> Self {
        self.events.push((start.max(0.0), Action::Pedal(PedalInput::Cc67, 1.0)));
        self.events.push((end.max(start), Action::Pedal(PedalInput::Cc67, 0.0)));
        self
    }

    /// Seconds from the start to the last event (without the tail).
    pub fn duration(&self) -> f64 {
        self.events.iter().map(|(t, _)| *t).fold(0.0, f64::max)
    }

    /// Reads a Standard MIDI File (type 0 or 1, the channels merged but
    /// for [`PERCUSSION_CHANNEL`]): note on/off, the pedals on controllers
    /// 64, 66, 67 and 69, tempo changes. Other events are ignored; the tail
    /// runs to the end-of-track time, at least 1 s past the last event.
    ///
    /// # Errors
    ///
    /// [`Error::Midi`] for bytes that are not a Standard MIDI File of type 0 or 1.
    pub fn from_midi(bytes: &[u8]) -> Result<Self> {
        Ok(Self::from_file(&MidiFile::parse(bytes)?))
    }

    /// [`Self::from_midi`] of a file already read.
    pub fn from_file(file: &MidiFile) -> Self {
        let played = |m: &[u8]| MidiMessage::channel(m) != Some(PERCUSSION_CHANNEL);
        let (events, end) = file.timed(|m| match MidiMessage::parse(m).filter(|_| played(m))? {
            MidiMessage::NoteOn { channel, key, velocity } => Some(Action::NoteOn(key, velocity, channel)),
            MidiMessage::NoteOff { channel, key, velocity } => Some(Action::NoteOff(key, velocity, channel)),
            MidiMessage::Pedal(input, value) => Some(Action::Pedal(input, value)),
            MidiMessage::PitchBend { channel, value } => Some(Action::PitchBend(channel, value)),
            other @ (MidiMessage::Controller { .. }
            | MidiMessage::Program { .. }
            | MidiMessage::Pressure { .. }
            | MidiMessage::Tuning { .. }
            | MidiMessage::Unplayed) => Some(Action::Other(other)),
            MidiMessage::AllOff | MidiMessage::Control { .. } => None,
        });
        let mut score = Score::new(120.0);
        score.events = events;
        let last = score.duration();
        score.end = Some(end);
        score.in_order = true;
        score.tail((end - last).max(1.0))
    }

    /// The score as a type-0 Standard MIDI File (channel 1, 960 ticks per
    /// beat, the score's tempo; the pedal inputs as controllers 64, 66, 67
    /// and 69), for
    /// playing the same input through another engine.
    pub fn to_midi(&self) -> Vec<u8> {
        const PPQ: f64 = 960.0;
        let ticks = |t: f64| (t * PPQ * self.bpm / 60.0).round() as u64;
        let mut events: Vec<(u64, Action)> = self.events.iter().map(|(t, a)| (ticks(*t), *a)).collect();
        events.sort_by(|(ta, a), (tb, b)| ta.cmp(tb).then(rank(*a).cmp(&rank(*b))));
        let mut track = Vec::new();
        let vlq = |out: &mut Vec<u8>, mut v: u64| {
            let mut bytes = vec![(v & 0x7f) as u8];
            v >>= 7;
            while v > 0 {
                bytes.push(0x80 | (v & 0x7f) as u8);
                v >>= 7;
            }
            out.extend(bytes.iter().rev());
        };
        let tempo = (60_000_000.0 / self.bpm).round() as u32;
        track.extend_from_slice(&[0x00, 0xff, 0x51, 0x03]);
        track.extend_from_slice(&tempo.to_be_bytes()[1..]);
        let mut last = 0;
        // The other messages are not written.
        for (t, a) in events.iter().filter(|(_, a)| !matches!(a, Action::Other(_))) {
            vlq(&mut track, t - last);
            last = *t;
            match *a {
                Action::NoteOn(k, v, c) => track.extend_from_slice(&[0x90 | c, k, v]),
                Action::NoteOff(k, v, c) => track.extend_from_slice(&[0x80 | c, k, v]),
                Action::Pedal(input, v) => {
                    track.extend_from_slice(&[0xb0, input.cc(), (v.clamp(0.0, 1.0) * 127.0).round() as u8]);
                }
                Action::PitchBend(c, v) => {
                    let raw = ((v.clamp(-1.0, 1.0) * 8192.0).round() as i32 + 8192).clamp(0, 16383) as u16;
                    track.extend_from_slice(&[0xe0 | c, (raw & 0x7f) as u8, (raw >> 7) as u8]);
                }
                Action::Other(_) => {}
            }
        }
        // End of track after the release tail.
        vlq(&mut track, ticks(self.tail));
        track.extend_from_slice(&[0xff, 0x2f, 0x00]);
        let mut out = b"MThd".to_vec();
        out.extend_from_slice(&6u32.to_be_bytes());
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&(PPQ as u16).to_be_bytes());
        out.extend_from_slice(b"MTrk");
        out.extend_from_slice(&(track.len() as u32).to_be_bytes());
        out.extend(track);
        out
    }

    /// The score with every note moved by `semitones` (notes leaving the
    /// MIDI range are dropped).
    pub(crate) fn transposed(&self, semitones: i32) -> Score {
        if semitones == 0 {
            return self.clone();
        }
        let shift = |k: u8| u8::try_from(k as i32 + semitones).ok().filter(|k| *k < 128);
        let events = self
            .events
            .iter()
            .filter_map(|(t, a)| match *a {
                Action::NoteOn(k, v, c) => shift(k).map(|k| (*t, Action::NoteOn(k, v, c))),
                Action::NoteOff(k, v, c) => shift(k).map(|k| (*t, Action::NoteOff(k, v, c))),
                other => Some((*t, other)),
            })
            .collect();
        Score { bpm: self.bpm, tail: self.tail, events, end: self.end, in_order: self.in_order }
    }

    pub(crate) fn length_frames(&self, sample_rate: u32) -> usize {
        ((self.duration() + self.tail) * sample_rate as f64).ceil() as usize
    }

    /// The events by frame, ending with the trial player's stop
    /// ([`Event::Stop`]): at the first 256-frame boundary after the end of
    /// track plus 0.2 s (the MIDI file's end, else the last event plus the
    /// tail, where [`Score::to_midi`] puts it). Hooked at 48 kHz for ends at
    /// 2.0, 2.37, 2.3712 and 3.0 s: frames 105728, 123392, 123648, 153856.
    pub(crate) fn frames(&self, sample_rate: u32) -> Vec<(usize, Event)> {
        let rate = sample_rate as f64;
        let end = self.end.unwrap_or(self.duration() + self.tail);
        let stop = (((end * rate).round() + (0.2 * rate).round()) as usize / 256 + 1) * 256;
        self.messages(sample_rate)
            .into_iter()
            .filter_map(|(frame, message)| Some((frame, crate::stream::keyed_event(message, 0)?)))
            .chain(std::iter::once((stop, Event::Stop)))
            .collect()
    }

    /// The notes, pedals and bends by frame, in the order they play, on
    /// their MIDI channels.
    pub(crate) fn messages(&self, sample_rate: u32) -> Vec<(usize, MidiMessage)> {
        let rate = sample_rate as f64;
        let mut events: Vec<(usize, Action)> =
            self.events.iter().map(|(t, a)| ((t * rate).round() as usize, *a)).collect();
        let in_order = self.in_order;
        events.sort_by(|(fa, a), (fb, b)| {
            fa.cmp(fb).then(if in_order { std::cmp::Ordering::Equal } else { rank(*a).cmp(&rank(*b)) })
        });
        events
            .into_iter()
            .map(|(frame, action)| {
                let message = match action {
                    Action::NoteOff(key, velocity, channel) => MidiMessage::NoteOff { channel, key, velocity },
                    Action::Pedal(input, value) => MidiMessage::Pedal(input, value),
                    Action::PitchBend(channel, value) => MidiMessage::PitchBend { channel, value },
                    Action::NoteOn(key, velocity, channel) => MidiMessage::NoteOn { channel, key, velocity },
                    Action::Other(message) => message,
                };
                (frame, message)
            })
            .collect()
    }
}

fn rank(a: Action) -> u8 {
    match a {
        Action::NoteOff(..) => 0,
        Action::Pedal(..) | Action::PitchBend(..) | Action::Other(_) => 1,
        Action::NoteOn(..) => 2,
    }
}

/// MIDI note number of a name like `"C4"` (60), `"A4"` (69), `"D#5"` or
/// `"Eb3"`. Octaves follow scientific pitch notation.
///
/// # Errors
///
/// [`Error::NoteName`] for a name that is not a letter A to G, an optional sharp or flat,
/// and an octave that lands on a MIDI key.
pub fn midi_note(name: &str) -> Result<u8> {
    let bad = || Error::NoteName(name.to_owned());
    let mut chars = name.chars();
    let letter = chars.next().ok_or_else(bad)?;
    let mut pc: i32 = match letter.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return Err(bad()),
    };
    let rest: String = chars.collect();
    let octave = match rest.as_bytes().first() {
        Some(b'#') => {
            pc += 1;
            &rest[1..]
        }
        Some(b'b') => {
            pc -= 1;
            &rest[1..]
        }
        _ => &rest[..],
    };
    let octave: i32 = octave.parse().map_err(|_| bad())?;
    u8::try_from((octave + 1) * 12 + pc).ok().filter(|k| *k < 128).ok_or_else(bad)
}

/// A Standard MIDI File (type 0 or 1, ticks per beat) read whole: every
/// channel message of every track and the tempo changes, merged in tick
/// order (a tick's events in file order, track by track).
#[derive(Debug, Clone)]
pub struct MidiFile {
    /// Ticks per beat.
    division: u32,
    events: Vec<(u64, FileEvent)>,
    /// The last track's end, in ticks.
    end: u64,
}

/// What a track holds at a tick.
#[derive(Debug, Clone, Copy)]
enum FileEvent {
    /// A channel message: its status byte, then `len` data bytes.
    Channel {
        bytes: [u8; 3],
        len: u8,
    },
    Tempo {
        micros_per_beat: u32,
    },
}

/// A track's bytes, read front to back; every read refuses to run past
/// the end.
struct Track<'a> {
    body: &'a [u8],
    at: usize,
}

impl<'a> Track<'a> {
    fn byte(&mut self, what: &'static str) -> Result<u8> {
        let b = *self.body.get(self.at).ok_or(Error::Midi(what))?;
        self.at += 1;
        Ok(b)
    }

    fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8]> {
        let end = self.at.checked_add(n).ok_or(Error::Midi(what))?;
        let bytes = self.body.get(self.at..end).ok_or(Error::Midi(what))?;
        self.at = end;
        Ok(bytes)
    }

    /// A variable-length quantity: at most four bytes of seven bits.
    fn quantity(&mut self, what: &'static str) -> Result<u32> {
        let mut v = 0u32;
        for _ in 0..4 {
            let b = self.byte(what)?;
            v = (v << 7) | u32::from(b & 0x7f);
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(Error::Midi("a variable-length quantity longer than four bytes"))
    }
}

impl MidiFile {
    /// Reads the file's tracks; meta events other than tempo, and sysex,
    /// are read past.
    ///
    /// # Errors
    ///
    /// [`Error::Midi`] for a file without its header, with SMPTE time, or
    /// with a chunk, an event or a length that runs past the end.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let be = |b: &[u8]| b.iter().fold(0u32, |a, &x| (a << 8) | u32::from(x));
        let Some((b"MThd", [l0, l1, l2, l3, _, _, _, _, d0, d1, ..])) = bytes.split_first_chunk::<4>() else {
            return Err(Error::Midi("no MThd header"));
        };
        let division = be(&[*d0, *d1]);
        if division & 0x8000 != 0 || division == 0 {
            return Err(Error::Midi("SMPTE time division is not supported"));
        }
        let header = usize::try_from(be(&[*l0, *l1, *l2, *l3])).map_err(|_| Error::Midi("truncated chunk"))?;
        let mut rest = bytes.get(8..).and_then(|b| b.get(header..)).unwrap_or_default();
        let mut events = Vec::new();
        let mut end = 0u64;
        while let Some((name, after)) = rest.split_first_chunk::<4>() {
            let Some((len, after)) = after.split_first_chunk::<4>() else { break };
            let len = usize::try_from(u32::from_be_bytes(*len)).map_err(|_| Error::Midi("truncated chunk"))?;
            let (body, after) = after.split_at_checked(len).ok_or(Error::Midi("truncated chunk"))?;
            rest = after;
            if name != b"MTrk" {
                continue;
            }
            let mut track = Track { body, at: 0 };
            let (mut tick, mut status) = (0u64, 0u8);
            while track.at < body.len() {
                tick += u64::from(track.quantity("truncated delta time")?);
                let first = *body.get(track.at).ok_or(Error::Midi("truncated event"))?;
                let b = if first & 0x80 != 0 {
                    track.at += 1;
                    if first < 0xf0 {
                        status = first;
                    }
                    first
                } else {
                    status
                };
                match b {
                    0xff => {
                        let kind = track.byte("truncated meta event")?;
                        let n = track.quantity("truncated meta event")? as usize;
                        let data = track.take(n, "truncated meta event")?;
                        if kind == 0x51 && n == 3 {
                            events.push((tick, FileEvent::Tempo { micros_per_beat: be(data) }));
                        }
                    }
                    0xf0 | 0xf7 => {
                        let n = track.quantity("truncated sysex")? as usize;
                        track.take(n, "truncated sysex")?;
                    }
                    _ => {
                        let n = if matches!(b & 0xf0, 0xc0 | 0xd0) { 1 } else { 2 };
                        let data = track.take(n, "truncated channel event")?;
                        let mut bytes = [b, 0, 0];
                        bytes[1..=n].copy_from_slice(data);
                        events.push((tick, FileEvent::Channel { bytes, len: n as u8 }));
                    }
                }
            }
            end = end.max(tick);
        }
        events.sort_by_key(|(t, _)| *t);
        Ok(MidiFile { division, events, end })
    }

    /// The messages `keep` takes, as it maps them, with their times in
    /// seconds through the tempo map, and the end of the file in seconds.
    /// Times are summed from one kept message (or tempo change) to the
    /// next, so a message `keep` passes over doesn't move the others'.
    pub fn timed<T>(&self, keep: impl FnMut(&[u8]) -> Option<T>) -> (Vec<(f64, T)>, f64) {
        let (mut seconds, division) = (0.0f64, f64::from(self.division));
        self.walk(keep, |ticks, tempo| {
            seconds += ticks as f64 * f64::from(tempo) / 1e6 / division;
            seconds
        })
    }

    /// The messages `keep` takes with the sample frame each falls on at
    /// `sample_rate`, the frame of the file's end, the tempo map applied in
    /// exact integer arithmetic: a time that is a whole number of frames
    /// (every tick is 50 frames at 120 beats per minute, 480 ticks per beat
    /// and 48 kHz) lands on it, which summing seconds in floating point does
    /// not always.
    pub fn timed_frames<T>(&self, sample_rate: u32, keep: impl FnMut(&[u8]) -> Option<T>) -> (Vec<(u64, T)>, u64) {
        let mut frames = FrameClock::new(self.division, sample_rate);
        self.walk(keep, |ticks, tempo| frames.advance(ticks, tempo))
    }

    /// [`timed_frames`](Self::timed_frames) with the end of the file in
    /// seconds ([`timed`](Self::timed)'s) instead of frames, from one walk.
    pub fn timed_frames_to_end<T>(
        &self,
        sample_rate: u32,
        keep: impl FnMut(&[u8]) -> Option<T>,
    ) -> (Vec<(u64, T)>, f64) {
        let (mut seconds, division) = (0.0f64, f64::from(self.division));
        let mut frames = FrameClock::new(self.division, sample_rate);
        let (messages, (_, end)) = self.walk(keep, |ticks, tempo| {
            seconds += ticks as f64 * f64::from(tempo) / 1e6 / division;
            (frames.advance(ticks, tempo), seconds)
        });
        (messages.into_iter().map(|((frame, _), kept)| (frame, kept)).collect(), end)
    }

    /// The tempo-map walk: the messages `keep` takes, each with the time
    /// `advance(ticks since the previous message or tempo change, the tempo
    /// in force)` gives, and the time of the file's end.
    fn walk<T, N>(
        &self,
        mut keep: impl FnMut(&[u8]) -> Option<T>,
        mut advance: impl FnMut(u64, u32) -> N,
    ) -> (Vec<(N, T)>, N) {
        let (mut tempo, mut last) = (500_000u32, 0u64);
        let mut to_time = |tick: u64, tempo: u32| {
            let time = advance(tick - last, tempo);
            last = tick;
            time
        };
        let mut out = Vec::new();
        for (tick, e) in &self.events {
            match e {
                FileEvent::Channel { bytes, len } => {
                    if let Some(kept) = keep(&bytes[..=usize::from(*len)]) {
                        out.push((to_time(*tick, tempo), kept));
                    }
                }
                FileEvent::Tempo { micros_per_beat } => {
                    to_time(*tick, tempo);
                    tempo = *micros_per_beat;
                }
            }
        }
        let end = to_time(self.end, tempo);
        (out, end)
    }
}

/// The sample frame a tick count reaches, summed in integers.
struct FrameClock {
    micro_ticks: u128,
    scale: u128,
    sample_rate: u128,
}

impl FrameClock {
    fn new(division: u32, sample_rate: u32) -> Self {
        Self { micro_ticks: 0, scale: u128::from(division) * 1_000_000, sample_rate: u128::from(sample_rate) }
    }

    /// The frame `ticks` further on at `tempo` (microseconds per beat).
    fn advance(&mut self, ticks: u64, tempo: u32) -> u64 {
        self.micro_ticks += u128::from(ticks) * u128::from(tempo);
        (self.micro_ticks * self.sample_rate / self.scale) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file's channel 10 is left out, notes and pedals; the others play.
    #[test]
    fn a_file_plays_every_channel_but_the_tenth() {
        // One track: a note on channels 9, 10 and 11 and the sustain pedal
        // on 10 and 11, a tick apart.
        let mut track = Vec::new();
        for channel in [8u8, 9, 10] {
            track.extend([1, 0x90 | channel, 60, 90, 1, 0xb0 | channel, 64, 127, 1, 0x80 | channel, 60, 0]);
        }
        track.extend([0, 0xff, 0x2f, 0]);
        let mut bytes = b"MThd\0\0\0\x06\0\0\0\x01\x01\xe0MTrk".to_vec();
        bytes.extend((track.len() as u32).to_be_bytes());
        bytes.extend(track);
        let score = Score::from_midi(&bytes).unwrap();
        let channels: Vec<u8> = score
            .events
            .iter()
            .filter_map(|(_, action)| match action {
                Action::NoteOn(_, _, channel) => Some(*channel),
                _ => None,
            })
            .collect();
        assert_eq!(channels, [8, 10]);
        let pedals = score.events.iter().filter(|(_, action)| matches!(action, Action::Pedal(..))).count();
        assert_eq!(pedals, 2, "the pedal sent on channel 10 is left out");
    }

    #[test]
    fn note_names() {
        assert_eq!(midi_note("C4").ok(), Some(60));
        assert_eq!(midi_note("A4").ok(), Some(69));
        assert_eq!(midi_note("D#5").ok(), Some(75));
        assert_eq!(midi_note("Eb5").ok(), Some(75));
        assert_eq!(midi_note("A0").ok(), Some(21));
        assert_eq!(midi_note("C8").ok(), Some(108));
        assert_eq!(midi_note("C-1").ok(), Some(0));
        assert!(midi_note("H4").is_err());
        assert!(midi_note("C").is_err());
        assert_eq!(midi_note("G9").ok(), Some(127));
        assert!(midi_note("G#9").is_err());
    }

    #[test]
    fn score_orders_releases_before_strikes() {
        let s = Score::new(60.0).note(0.0, 1.0, "C4", 64).unwrap().note(1.0, 1.0, "C4", 64).unwrap();
        let f = s.frames(1000);
        let kinds: Vec<_> = f.iter().map(|(t, e)| (*t, matches!(e, Event::NoteOn { .. }))).collect();
        assert_eq!(kinds, vec![(0, true), (1000, false), (1000, true), (2000, false), (5376, false)]);
        assert!(matches!(f.last(), Some((_, Event::Stop))));
        assert_eq!(s.length_frames(1000), 5000);
    }

    /// A file of one track holding `body`.
    fn one_track(body: &[u8]) -> Vec<u8> {
        let mut file = b"MThd\0\0\0\x06\0\0\0\x01\x03\xc0MTrk".to_vec();
        file.extend_from_slice(&(body.len() as u32).to_be_bytes());
        file.extend_from_slice(body);
        file
    }

    #[test]
    fn damaged_midi_files_are_refused() {
        let refused = |body: &[u8]| matches!(MidiFile::parse(&one_track(body)), Err(Error::Midi(_)));
        // A meta event and a sysex whose lengths run past the track.
        assert!(refused(&[0x00, 0xff, 0x01, 0xff, 0xff, 0xff, 0x7f]));
        assert!(refused(&[0x00, 0xf0, 0xff, 0xff, 0xff, 0x7f, 0x01]));
        // A delta time of more than four bytes, and a note cut short.
        assert!(refused(&[0xff, 0xff, 0xff, 0xff, 0x7f, 0x90, 60, 64]));
        assert!(refused(&[0x00, 0x90, 60]));
        // A chunk longer than the file, and no header at all.
        assert!(MidiFile::parse(&one_track(&[0x00, 0x90, 60, 64])[..24]).is_err());
        assert!(MidiFile::parse(b"RIFF").is_err());
        assert!(MidiFile::parse(&one_track(&[0x00, 0x90, 60, 64, 0x10, 0x80, 60, 0])).is_ok());
    }

    #[test]
    fn midi_file_keeps_every_message() {
        let s = Score::new(60.0).note(0.0, 1.0, "C4", 64).unwrap().pedal(0.5, 1.5);
        let (messages, end) = MidiFile::parse(&s.to_midi()).unwrap().timed(|m| Some(m.to_vec()));
        let heard: Vec<(f64, u8)> = messages.iter().map(|(t, m)| (*t, m[0])).collect();
        assert_eq!(heard, vec![(0.0, 0x90), (0.5, 0xb0), (1.0, 0x80), (1.5, 0xb0)]);
        assert_eq!(end, 4.5);
    }

    #[test]
    fn midi_frames_are_exact() {
        // 480 ticks per beat at the default 120 bpm, 48 kHz: 50 frames a tick.
        const DELTAS: [u32; 8] = [16_752, 864, 240, 864, 1_651, 0, 2_400, 11_021];
        let mut body = Vec::new();
        let mut tick = 0u64;
        for delta in DELTAS {
            let mut groups = vec![(delta & 0x7f) as u8];
            let mut rest = delta >> 7;
            while rest != 0 {
                groups.push(0x80 | (rest & 0x7f) as u8);
                rest >>= 7;
            }
            groups.reverse();
            body.extend_from_slice(&groups);
            body.extend_from_slice(&[0x90, 60, 64]);
            tick += u64::from(delta);
        }
        let mut file = b"MThd\0\0\0\x06\0\0\0\x01\x01\xe0MTrk".to_vec();
        file.extend_from_slice(&(body.len() as u32).to_be_bytes());
        file.extend_from_slice(&body);
        let (frames, end) = MidiFile::parse(&file).unwrap().timed_frames(48_000, |m| Some(m[0]));
        let mut at = 0u64;
        for ((frame, _), delta) in frames.iter().zip(DELTAS) {
            at += u64::from(delta);
            assert_eq!(*frame, at * 50);
        }
        assert_eq!(end, tick * 50);
    }

    #[test]
    fn score_rejects_bad_notes() {
        assert!(Score::new(60.0).note(0.0, 1.0, "C4", 0).is_err());
        assert!(Score::new(60.0).note(-1.0, 1.0, "C4", 64).is_err());
        assert!(Score::new(60.0).note(0.0, 0.0, "C4", 64).is_err());
    }
}
