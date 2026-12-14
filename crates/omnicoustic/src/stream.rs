//! A player's stream, for whatever pulls blocks from it (a device's
//! callback, a plugin host's): [`Controls`] take notes and pedals,
//! [`Renderer`] renders the blocks, and streams taking over ring on.
use crate::control::ControlId;
use engine::{Event, PedalInput};

/// The most frames [`Renderer::render`] takes per call (the engine's block limit).
pub const MAX_STREAM_BLOCK: usize = 2048;

/// What plays an instrument: notes on a MIDI channel (0..16; an organ's
/// keyboards are the channels, the pedalboard first, and the other
/// instruments take every channel alike), the pedal inputs (CC 64, 66, 67,
/// 69; what each plays is the preset's assignment), the other controllers
/// and program changes for an instrument that has a use for them, CC 120 /
/// 123 to silence everything, and the controls the instrument declares
/// ([`crate::Panel`]: an organ's stops, couplers, tremulants and pedals).
/// What a MIDI device sends goes through the mapping in force first
/// ([`crate::Keyboards`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MidiMessage {
    NoteOn {
        channel: u8,
        key: u8,
        velocity: u8,
    },
    /// `velocity` is the release velocity, 0 when the sender gave none.
    NoteOff {
        channel: u8,
        key: u8,
        velocity: u8,
    },
    Pedal(PedalInput, f32),
    /// The pitch bend wheel, −1..1 (centre 0).
    PitchBend {
        channel: u8,
        value: f32,
    },
    AllOff,
    /// A declared control goes to `value`; an instrument without it takes
    /// no notice.
    Control {
        id: ControlId,
        value: f32,
    },
    /// A controller that is no pedal input, at its 7-bit value: an
    /// instrument plays it on the control it declares for that controller
    /// ([`crate::Control::controller`]: an organ's crescendo and
    /// expression pedals), and takes no notice otherwise.
    Controller {
        channel: u8,
        number: u8,
        value: u8,
    },
    /// A program change: an organ whose channels are its keyboards recalls
    /// a combination.
    Program {
        channel: u8,
        program: u8,
    },
    /// A channel's pressure (aftertouch), at its 7-bit value: under MPE
    /// the pressure of the key on that channel, which a violin bows by.
    Pressure {
        channel: u8,
        value: u8,
    },
    /// A channel's tuning, in semitones from its keys' own pitch: a host's
    /// note expression, which names the interval itself where the wheel
    /// ([`Self::PitchBend`]) names a part of the preset's bend range. A
    /// violin's finger follows it, inside that range.
    Tuning {
        channel: u8,
        semitones: f32,
    },
    /// A channel message the instruments don't play (a key's own
    /// pressure). The keyed engine still counts it, as it does the
    /// others it does not play: any event keeps it awake
    /// ([`engine::Event::Wake`]).
    Unplayed,
}

impl MidiMessage {
    /// The channel (0..16) of a channel message's bytes; `None` for a
    /// system message or no status byte.
    pub fn channel(bytes: &[u8]) -> Option<u8> {
        bytes.first().filter(|status| (0x80..0xf0).contains(*status)).map(|status| status & 0x0f)
    }

    /// The message with its values inside their ranges (a pedal in 0..=1, the
    /// wheel in −1..=1), or `None` when one is not a number: a host or a
    /// caller can hand over what no MIDI byte can say.
    fn in_range(self) -> Option<Self> {
        Some(match self {
            Self::Pedal(_, value) if value.is_nan() => return None,
            Self::Pedal(input, value) => Self::Pedal(input, value.clamp(0.0, 1.0)),
            Self::PitchBend { value, .. } if value.is_nan() => return None,
            Self::PitchBend { channel, value } => Self::PitchBend { channel, value: value.clamp(-1.0, 1.0) },
            Self::Control { value, .. } if !value.is_finite() => return None,
            Self::Tuning { semitones, .. } if !semitones.is_finite() => return None,
            other => other,
        })
    }

    /// Reads one channel message; `None` for anything else (system
    /// messages, a truncated one).
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let channel = Self::channel(bytes)?;
        let &[status, a, ref rest @ ..] = bytes else { return None };
        // A data byte is seven bits: one with the high bit set is read by its low seven.
        let a = a & 0x7f;
        let b = match (status & 0xf0, rest.first()) {
            (0xc0, _) => return Some(Self::Program { channel, program: a }),
            (0xd0, _) => return Some(Self::Pressure { channel, value: a }),
            (_, Some(&b)) => b & 0x7f,
            (_, None) => return None,
        };
        match status & 0xf0 {
            0x90 if b > 0 => Some(Self::NoteOn { channel, key: a & 0x7f, velocity: b & 0x7f }),
            0x80 => Some(Self::NoteOff { channel, key: a & 0x7f, velocity: b & 0x7f }),
            0x90 => Some(Self::NoteOff { channel, key: a & 0x7f, velocity: 0 }),
            0xb0 => match a {
                120 | 123 => Some(Self::AllOff),
                number => Some(
                    PedalInput::from_cc(number)
                        .map_or(Self::Controller { channel, number: number & 0x7f, value: b & 0x7f }, |input| {
                            Self::Pedal(input, PedalInput::value(b))
                        }),
                ),
            },
            // 14 bits, centre 8192.
            0xe0 => Some(Self::PitchBend {
                channel,
                value: (((b as i32 & 0x7f) << 7 | (a as i32 & 0x7f)) - 8192) as f32 / 8192.0,
            }),
            0xa0 => Some(Self::Unplayed),
            _ => None,
        }
    }
}

/// One engine's side of a stream's [`Controls`]: it takes each message
/// `offset` frames into the next block its engine renders. A full queue
/// drops the message rather than block.
pub(crate) trait Sink: Send {
    fn send(&self, message: MidiMessage, offset: u32);
}

/// One engine's side of a stream's [`Renderer`].
pub(crate) trait Source: Send {
    /// Renders the next block (equal lengths, at most [`MAX_STREAM_BLOCK`]).
    fn process(&mut self, left: &mut [f32], right: &mut [f32]);
    /// Whether a voice is sounding (its room may ring on after).
    fn sounding(&self) -> bool;
}

/// A keyed engine's events, with the part's transposition.
pub(crate) struct KeyedSink {
    pub(crate) handle: engine::EngineHandle,
    pub(crate) transpose: i32,
}

/// The keyed engine's event for a note or a pedal, `offset` frames into
/// its next block.
pub(crate) fn keyed_event(message: MidiMessage, offset: u32) -> Option<Event> {
    match message {
        MidiMessage::NoteOn { channel, key, velocity } => Some(Event::NoteOn { key, velocity, channel, offset }),
        MidiMessage::NoteOff { key, velocity, .. } => Some(Event::NoteOff { key, velocity, offset }),
        MidiMessage::Pedal(input, value) => Some(Event::Pedal { input, value, offset }),
        MidiMessage::PitchBend { channel, value } => Some(Event::PitchBend { channel, value, offset }),
        MidiMessage::Controller { .. }
        | MidiMessage::Program { .. }
        | MidiMessage::Pressure { .. }
        | MidiMessage::Tuning { .. }
        | MidiMessage::Unplayed => Some(Event::Wake { offset }),
        MidiMessage::AllOff | MidiMessage::Control { .. } => None,
    }
}

impl KeyedSink {
    /// `message` with its key as this part plays it; none when the key
    /// leaves the MIDI range.
    fn transposed(&self, message: MidiMessage) -> Option<MidiMessage> {
        let shift = |key: u8| u8::try_from(i32::from(key) + self.transpose).ok().filter(|k| *k < 128);
        Some(match message {
            MidiMessage::NoteOn { channel, key, velocity } => {
                MidiMessage::NoteOn { channel, key: shift(key)?, velocity }
            }
            MidiMessage::NoteOff { channel, key, velocity } => {
                MidiMessage::NoteOff { channel, key: shift(key)?, velocity }
            }
            other => other,
        })
    }
}

impl Sink for KeyedSink {
    fn send(&self, message: MidiMessage, offset: u32) {
        if message == MidiMessage::AllOff {
            let _ = self.handle.send(Event::AllNotesOff);
            let _ = self.handle.send(Event::Stop);
        } else if let Some(event) = self.transposed(message).and_then(|m| keyed_event(m, offset)) {
            let _ = self.handle.send(event);
        }
    }
}

impl Source for engine::AudioEngine {
    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        engine::AudioEngine::process(self, left, right);
    }

    fn sounding(&self) -> bool {
        self.active_voices() > 0
    }
}

/// Notes and pedals for a [`Renderer`]: each takes effect `offset` frames
/// into the next block it renders. A full event queue drops the event
/// rather than blocking.
///
/// After [`Controls::take_over`], the streams it replaced keep ringing:
/// new notes and the declared controls go to the newest stream only, releases
/// and pedals to all, so a held note sounds on and stops when its key is
/// released.
pub struct Controls {
    /// The stream's parts (one unless the preset is layered).
    parts: Vec<Box<dyn Sink>>,
    /// The parts of the streams taken over from, oldest first.
    ringing: Vec<Vec<Box<dyn Sink>>>,
    /// Each pedal input as last sent (indexed by [`PedalInput`]), for a stream taking over.
    pedals: [std::cell::Cell<f32>; 4],
}

impl std::fmt::Debug for Controls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Controls").finish_non_exhaustive()
    }
}

impl Controls {
    /// The controls of a new stream's parts.
    pub(crate) fn new(parts: Vec<Box<dyn Sink>>) -> Self {
        Controls { parts, ringing: Vec::with_capacity(RINGING), pedals: Default::default() }
    }

    pub fn note_on(&self, channel: u8, key: u8, velocity: u8, offset: u32) {
        self.apply(MidiMessage::NoteOn { channel, key, velocity }, offset);
    }

    pub fn note_off(&self, channel: u8, key: u8, offset: u32) {
        self.apply(MidiMessage::NoteOff { channel, key, velocity: 0 }, offset);
    }

    /// The pedal input moved to `value`, 0..=1; what it plays is the
    /// preset's assignment.
    pub fn pedal(&self, input: PedalInput, value: f32, offset: u32) {
        self.apply(MidiMessage::Pedal(input, value), offset);
    }

    /// Releases every key and pedal (panic).
    pub fn all_notes_off(&self) {
        self.apply(MidiMessage::AllOff, 0);
    }

    /// Takes `message`, `offset` frames into the next block. A value that is
    /// not a number is dropped, and one outside its range is kept to it.
    pub fn apply(&self, message: MidiMessage, offset: u32) {
        let Some(message) = message.in_range() else { return };
        let newest_only = match message {
            // A controller plays a declared control, a program change recalls one.
            MidiMessage::NoteOn { .. }
            | MidiMessage::Control { .. }
            | MidiMessage::Controller { .. }
            | MidiMessage::Program { .. } => true,
            // The bend reaches the voices still ringing, as the pedals do.
            MidiMessage::NoteOff { .. }
            | MidiMessage::PitchBend { .. }
            | MidiMessage::Pressure { .. }
            | MidiMessage::Tuning { .. }
            | MidiMessage::Unplayed => false,
            MidiMessage::Pedal(input, value) => {
                self.pedals[input as usize].set(value);
                false
            }
            MidiMessage::AllOff => {
                for p in &self.pedals {
                    p.set(0.0);
                }
                false
            }
        };
        let older = if newest_only { &[] } else { &self.ringing[..] };
        for part in std::iter::once(&self.parts).chain(older).flatten() {
            part.send(message, offset);
        }
    }

    /// Makes `next` (another player's stream, whose [`Renderer`] goes to
    /// [`Renderer::take_over`]) the one new notes play, with the pedals as
    /// they are; this one rings on. Returns what is no longer needed (the
    /// oldest ringing stream's handles), to be dropped off the audio thread.
    pub fn take_over(&mut self, mut next: Controls) -> Controls {
        std::mem::swap(&mut self.parts, &mut next.parts);
        let previous = std::mem::take(&mut next.parts);
        if self.ringing.len() == RINGING {
            next.parts = self.ringing.remove(0);
        }
        self.ringing.push(previous);
        for part in &self.parts {
            for input in [PedalInput::Cc64, PedalInput::Cc67, PedalInput::Cc66, PedalInput::Cc69] {
                part.send(MidiMessage::Pedal(input, self.pedals[input as usize].get()), 0);
            }
        }
        next
    }
}

/// How many replaced streams ring on after a [`Controls::take_over`].
const RINGING: usize = 2;
/// A ringing stream leaves after this many frames with no voice sounding
/// and its output below [`QUIET_LEVEL`] (its reverb has died away).
const QUIET_FRAMES: usize = 4096;
const QUIET_LEVEL: f32 = 1e-5;
/// A ringing stream pushed out by a newer one fades over this many frames.
const FADE_FRAMES: f32 = 2048.0;

/// Renders a [`Player`](crate::Player)'s engines (every part of a layered preset, summed),
/// and the streams it took over from while they ring.
pub struct Renderer {
    sample_rate: u32,
    engines: Vec<Box<dyn Source>>,
    /// Replaced streams, oldest first.
    ringing: Vec<Ringing>,
    /// Streams done ringing, for [`Renderer::retired`].
    retired: Vec<Renderer>,
    /// One part's block before it is summed.
    part: (Vec<f32>, Vec<f32>),
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renderer").finish_non_exhaustive()
    }
}

/// A replaced stream playing out its notes and reverb.
struct Ringing {
    stream: Renderer,
    /// Frames it has been silent for.
    quiet: usize,
    /// Its level while it fades out after a newer stream pushed it out.
    fade: Option<f32>,
}

impl Renderer {
    /// A new stream's renderer of `engines`, at `sample_rate`.
    pub(crate) fn new(sample_rate: u32, engines: Vec<Box<dyn Source>>) -> Self {
        let max = MAX_STREAM_BLOCK;
        // Room for one more ringing stream while it fades out.
        Renderer {
            sample_rate,
            engines,
            ringing: Vec::with_capacity(RINGING + 1),
            retired: Vec::with_capacity(RINGING + 2),
            part: (vec![0.; max], vec![0.; max]),
        }
    }

    /// Renders the next frames into `left` and `right` (to the shorter of
    /// the two), clamped to the safe output range. More than
    /// [`MAX_STREAM_BLOCK`] frames are rendered as blocks of that length.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len());
        for (left, right) in left[..n].chunks_mut(MAX_STREAM_BLOCK).zip(right[..n].chunks_mut(MAX_STREAM_BLOCK)) {
            self.render_block(left, right);
        }
    }

    /// One block of at most [`MAX_STREAM_BLOCK`] frames.
    fn render_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len();
        left.fill(0.0);
        right.fill(0.0);
        self.add(left, right, None);
        for r in &mut self.ringing {
            let peak = r.stream.add(left, right, r.fade.as_mut());
            let sounding = r.stream.engines.iter().any(|e| e.sounding());
            r.quiet = if sounding || peak > QUIET_LEVEL { 0 } else { r.quiet + n };
        }
        // Finished streams leave while there is room to hand them back.
        while let Some(i) =
            self.ringing.iter().position(|r| r.quiet >= QUIET_FRAMES || r.fade.is_some_and(|g| g <= 0.0))
        {
            if self.retired.len() == self.retired.capacity() {
                break;
            }
            self.retired.push(self.ringing.remove(i).stream);
        }
        for v in left.iter_mut().chain(right.iter_mut()) {
            *v = prepare::safety_clamp(*v);
        }
    }

    /// Adds this stream's engines' next block to `left` and `right`, fading
    /// by `fade` (its level, stepped down per frame); returns the block's peak.
    fn add(&mut self, left: &mut [f32], right: &mut [f32], mut fade: Option<&mut f32>) -> f32 {
        let n = left.len();
        let (pl, pr) = (&mut self.part.0[..n], &mut self.part.1[..n]);
        let mut peak = 0f32;
        for engine in &mut self.engines {
            engine.process(pl, pr);
            peak = pl.iter().chain(pr.iter()).fold(peak, |m, v| m.max(v.abs()));
            let start = fade.as_deref().copied();
            for (i, ((ol, or), (vl, vr))) in
                left.iter_mut().zip(right.iter_mut()).zip(pl.iter().zip(pr.iter())).enumerate()
            {
                let gain = start.map_or(1.0, |g| (g - i as f32 / FADE_FRAMES).max(0.0));
                *ol += vl * gain;
                *or += vr * gain;
            }
        }
        if let Some(g) = fade.as_mut() {
            **g = (**g - n as f32 / FADE_FRAMES).max(0.0);
        }
        peak
    }

    /// Plays `next` (the renderer of the stream given to
    /// [`Controls::take_over`]) from the next block; this one's engines ring
    /// on until silent. With `RINGING` streams already ringing, the oldest
    /// fades out. Allocates nothing: it can run on the audio thread.
    pub fn take_over(&mut self, mut next: Renderer) {
        std::mem::swap(&mut self.engines, &mut next.engines);
        let pushed_out = self.ringing.iter_mut().rev().filter(|r| r.fade.is_none()).nth(RINGING - 1);
        if let Some(oldest) = pushed_out {
            oldest.fade = Some(1.0);
        }
        if self.ringing.len() == self.ringing.capacity() {
            // Swaps faster than streams can fade: the oldest stops at once.
            let gone = self.ringing.remove(0).stream;
            if self.retired.len() < self.retired.capacity() {
                self.retired.push(gone);
            }
        }
        self.ringing.push(Ringing { stream: next, quiet: 0, fade: None });
    }

    /// The rate the stream renders at (its player's).
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// A stream that has finished ringing, to be dropped off the audio
    /// thread (dropping frees its engines).
    pub fn retired(&mut self) -> Option<Renderer> {
        self.retired.pop()
    }
}

#[cfg(test)]
mod tests {
    use engine::PedalInput;

    #[test]
    fn midi_messages_on_any_channel() {
        use super::MidiMessage as M;
        assert_eq!(M::parse(&[0x93, 60, 100]), Some(M::NoteOn { channel: 3, key: 60, velocity: 100 }));
        assert_eq!(M::parse(&[0x90, 60, 0]), Some(M::NoteOff { channel: 0, key: 60, velocity: 0 }));
        assert_eq!(M::parse(&[0x81, 60, 64]), Some(M::NoteOff { channel: 1, key: 60, velocity: 64 }));
        assert_eq!(M::parse(&[0xb0, 64, 127]), Some(M::Pedal(PedalInput::Cc64, 1.)));
        assert_eq!(M::parse(&[0xb5, 123, 0]), Some(M::AllOff));
        // The bend wheel: centre, top and bottom.
        assert_eq!(M::parse(&[0xe0, 0, 64]), Some(M::PitchBend { channel: 0, value: 0.0 }));
        assert_eq!(M::parse(&[0xe2, 0x7f, 0x7f]), Some(M::PitchBend { channel: 2, value: 8191.0 / 8192.0 }));
        assert_eq!(M::parse(&[0xe0, 0, 0]), Some(M::PitchBend { channel: 0, value: -1.0 }));
        // Other controllers and program changes are for the instrument
        // that declares something for them; a key's own pressure is not played;
        // messages cut short and system messages are none.
        assert_eq!(M::parse(&[0xb4, 1, 90]), Some(M::Controller { channel: 4, number: 1, value: 90 }));
        assert_eq!(M::parse(&[0xc2, 5]), Some(M::Program { channel: 2, program: 5 }));
        assert_eq!(M::parse(&[0xd3, 40]), Some(M::Pressure { channel: 3, value: 40 }));
        assert_eq!(M::parse(&[0xa0, 60, 40]), Some(M::Unplayed));
        assert_eq!(M::parse(&[0x90, 60]), None);
        assert_eq!(M::parse(&[0xf8]), None);
    }
}
