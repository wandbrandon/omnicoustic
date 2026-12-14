//! Events from the host (notes, pedals, controls) and the pedal state they
//! drive.
use super::*;

#[derive(Debug, Clone)]
pub enum Event {
    NoteOn {
        key: u8,
        velocity: u8,
        /// The MIDI channel (0..16), whose bend the voice follows.
        channel: u8,
        offset: u32,
    },
    /// `velocity` is the release velocity, 0 when the host gave none.
    NoteOff {
        key: u8,
        velocity: u8,
        offset: u32,
    },
    /// A pedal input moved, 0..=1 (continuous: half pedalling lowers the
    /// dampers part of the way). What the input plays is the preset's pedal
    /// assignment ([`VoiceBank::pedal_events`]).
    Pedal {
        input: PedalInput,
        value: f32,
        offset: u32,
    },
    /// A MIDI channel's pitch bend wheel, −1..1 of its range
    /// ([`BEND_RANGE_SEMITONES`]): the channel's sounding and new voices
    /// follow it (with MPE, each note's own channel).
    PitchBend {
        channel: u8,
        value: f32,
        offset: u32,
    },
    AllNotesOff,
    /// The MIDI player stopping after the end of the file: every pedal
    /// back to rest, the harp's floor countdown and pedal smoother reset. Notes keep sounding.
    Stop,
    SetBank(Arc<VoiceBank>),
    MasterGain(f32),
    /// A register switch key's note-on (made from a `NoteOn` as the
    /// engine takes it, see [`VoiceBank::register_switches`]): register
    /// `register` toggles; nothing sounds.
    /// A message the instruments don't play: it only keeps the engine
    /// awake, as every event does ([`AudioEngine::process`](crate::AudioEngine::process)).
    Wake {
        offset: u32,
    },
    #[doc(hidden)]
    Register {
        register: u8,
        offset: u32,
    },
    /// A hammer-bounce re-strike the engine schedules itself.
    #[doc(hidden)]
    /// `velocity`: the strike × 127, unrounded (bounce inputs are
    /// strike·127/128 plus the usual dither); `point`: the strike point
    /// factor 1 + 0.1·(u − ½) of the bounce's third draw; `delay`: the
    /// countdown's remainder past the block start `offset`, by which the
    /// voice's generator starts late.
    Bounce {
        key: u8,
        velocity: f32,
        offset: u32,
        point: f32,
        delay: u32,
    },
}

impl Event {
    pub(crate) fn offset(&self) -> u32 {
        match self {
            Event::NoteOn { offset, .. }
            | Event::NoteOff { offset, .. }
            | Event::Pedal { offset, .. }
            | Event::PitchBend { offset, .. }
            | Event::Register { offset, .. }
            | Event::Wake { offset }
            | Event::Bounce { offset, .. } => *offset,
            _ => 0,
        }
    }

    /// The event placed `offset` frames into the block it is sent for
    /// (events without a position are unchanged).
    pub fn at(mut self, offset: u32) -> Event {
        self.set_offset(offset);
        self
    }

    /// Moves the event to `to` frames into its block, in place (events
    /// without a position are unchanged).
    pub fn set_offset(&mut self, to: u32) {
        match self {
            Event::NoteOn { offset, .. }
            | Event::NoteOff { offset, .. }
            | Event::Pedal { offset, .. }
            | Event::PitchBend { offset, .. }
            | Event::Register { offset, .. }
            | Event::Wake { offset }
            | Event::Bounce { offset, .. } => *offset = to,
            Event::Stop | Event::AllNotesOff | Event::SetBank(_) | Event::MasterGain(_) => {}
        }
    }

    /// Where in the block the event takes effect: notes and pedals at the
    /// start of their 64-frame block, dispatched before the block
    /// is rendered (the voice's players sound from there; the
    /// generator waits out a note-on's offset with its start delay;
    /// NY Steinway D C4 released 40 samples into a block: the
    /// damper noise starts at the block's start). Voices render whole
    /// blocks: a pedal applied mid-block split the voice render there, and
    /// the bank, which steps four samples at a time, ran past the split
    /// (SK-EX A3 under a pedal lift 54 samples into a block: −14 dB null).
    /// The rest (bounces) at their offset.
    ///
    /// The blocks are the engine's absolute 64-frame grid: `origin` is the
    /// frame the host block starts at, so a host block that starts inside
    /// a grid block applies the events of that block at its own start.
    pub(crate) fn start(&self, origin: u64) -> u32 {
        match self {
            Event::NoteOn { offset, .. }
            | Event::NoteOff { offset, .. }
            | Event::Pedal { offset, .. }
            | Event::PitchBend { offset, .. }
            | Event::Register { offset, .. } => offset.saturating_sub(grid_phase(origin + *offset as u64)),
            e => e.offset(),
        }
    }
}

/// Where absolute frame `frame` lies in its 64-frame grid block.
pub(crate) fn grid_phase(frame: u64) -> u32 {
    (frame % lc::GLIDE_BLOCK as u64) as u32
}

/// A host block cut at the 64-frame grid: block 0 starts at the host
/// block's start, the others on the grid. When the host block starts inside
/// a grid block, block 0 is that grid block's rest (it does not start one).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct GridBlocks {
    /// The frames before the first grid line (0 when the host block starts on one).
    lead: usize,
}

impl GridBlocks {
    /// The grid blocks of a host block starting at absolute frame `origin`.
    pub(crate) fn at(origin: u64) -> Self {
        let b = lc::GLIDE_BLOCK as u64;
        Self { lead: ((b - origin % b) % b) as usize }
    }

    /// The block holding frame `pos` of the host block.
    pub(crate) fn index(self, pos: usize) -> usize {
        let b = lc::GLIDE_BLOCK as usize;
        match self.lead {
            0 => pos / b,
            lead if pos < lead => 0,
            lead => (pos - lead) / b + 1,
        }
    }

    /// Where block `k` starts in the host block.
    pub(crate) fn start(self, k: usize) -> usize {
        let b = lc::GLIDE_BLOCK as usize;
        match (k, self.lead) {
            (0, _) => 0,
            (k, 0) => k * b,
            (k, lead) => lead + (k - 1) * b,
        }
    }

    /// Whether block `k` starts a grid block.
    pub(crate) fn starts_grid(self, k: usize) -> bool {
        k > 0 || self.lead == 0
    }

    /// The frames of block `k` before `n`, the host block's length.
    pub(crate) fn range(self, k: usize, n: usize) -> std::ops::Range<usize> {
        self.start(k).min(n)..self.start(k + 1).min(n)
    }
}

/// Flat note-off response table (every release velocity at full), for banks
/// without a preset curve.
pub(crate) const NOTE_OFF_RESPONSE: [f32; 129] = [1.0; 129];

/// Identity sustain response table, for banks without a preset curve.
pub(crate) const SUSTAIN_RESPONSE: [f32; 129] = {
    let mut t = [0f32; 129];
    let mut i = 0;
    while i < 129 {
        t[i] = i as f32 / 128.;
        i += 1;
    }
    t
};

/// Holder bit of the single damper source (MIDI/score key).
pub(crate) const KEY_HOLDER: u32 = 0;

/// Holder bit of the glissando's notes (the dispatcher's holder field of
/// its "glss" events, 3): its release event lets go of this holder only.
pub(crate) const GLISS_HOLDER: u32 = 3;

/// A monophonic transition, copied to the voice at its start (the
/// default changes nothing).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Transition {
    /// The legato attack time (0.1 s) replacing the record's; 0 for none.
    pub(crate) attack: f32,
    /// The starting pitch offset, cents.
    pub(crate) cents: f32,
    /// The portamento time, s (0: none).
    pub(crate) time: f32,
    /// Constant Rate (the time is per 1200 cents).
    pub(crate) constant: bool,
}

/// Capacity of the monophonic held-note list.
pub(crate) const MONO_HELD: usize = 16;

/// The four pedal inputs, in the order of [`VoiceBank::pedal_events`]. A
/// piano's presets play soft, harmonic, sostenuto and sustain on them, but
/// each preset chooses: on the Felt pianos CC 69 is the celeste, on harps
/// CC 67 is the glissando.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PedalInput {
    Cc67,
    Cc69,
    Cc66,
    Cc64,
}

impl PedalInput {
    /// The MIDI controller number.
    pub fn cc(self) -> u8 {
        match self {
            PedalInput::Cc67 => 67,
            PedalInput::Cc69 => 69,
            PedalInput::Cc66 => 66,
            PedalInput::Cc64 => 64,
        }
    }

    /// The input on a MIDI controller; `None` for any other controller.
    pub fn from_cc(cc: u8) -> Option<Self> {
        Some(match cc {
            67 => PedalInput::Cc67,
            69 => PedalInput::Cc69,
            66 => PedalInput::Cc66,
            64 => PedalInput::Cc64,
            _ => return None,
        })
    }
}

/// What a pedal controller's byte (0–127) sets the pedal to, in 1/200ths:
/// the trial's MIDI mapping turns every pedal controller (CC 64, 66, 67,
/// 69) into these values before its dispatcher (hooked at 0x10000774c on
/// all 128 bytes): 0 to 0, 64 to exactly half, 127 to 1, on a 0.005 grid
/// between (3 → 0.02, 48 → 0.38, 63 → 0.495, 65 → 0.51), not v/127.
pub const PEDAL_VALUES: [u8; 128] = [
    0, 2, 3, 4, 6, 8, 10, 11, 12, 14, 16, 18, 19, 20, 22, 24, 25, 26, 28, 30, 32, 33, 34, 36, 38, 40, 41, 42, 44, 46,
    48, 49, 50, 52, 54, 55, 56, 58, 60, 62, 63, 64, 66, 68, 70, 71, 72, 74, 76, 77, 78, 80, 82, 84, 85, 86, 88, 90, 92,
    93, 94, 96, 98, 99, 100, 102, 104, 106, 107, 108, 110, 112, 114, 115, 116, 118, 120, 122, 123, 124, 126, 128, 129,
    130, 132, 134, 136, 137, 138, 140, 142, 144, 145, 146, 148, 150, 151, 152, 154, 156, 158, 159, 160, 162, 164, 166,
    167, 168, 170, 172, 174, 175, 176, 178, 180, 181, 182, 184, 186, 188, 189, 190, 192, 194, 196, 197, 198, 200,
];

impl PedalInput {
    /// The pedal value a controller byte sets ([`PEDAL_VALUES`]).
    pub fn value(byte: u8) -> f32 {
        f32::from(PEDAL_VALUES[usize::from(byte & 0x7f)]) / 200.0
    }
}

/// A piano's assignment, for banks without a preset: soft, harmonic,
/// sostenuto, sustain.
pub const DEFAULT_PEDAL_EVENTS: [Option<Pedal>; 4] =
    [Some(Pedal::Soft), Some(Pedal::Harmonic), Some(Pedal::Sostenuto), Some(Pedal::Sustain)];

/// The first register switch key (MIDI A0), see
/// [`VoiceBank::register_switches`].
pub(crate) const REGISTER_SWITCH_KEY: u8 = 21;

/// Frames from a register switch to the note-ons that hear it: the instrument
/// is rebuilt on a worker and the new registers reach later
/// notes only. PROVISIONAL, the scheduling behind it is not established; every
/// value below is deterministic run to run (G. Giusti): the stress song's
/// switches at 4800 and 7200 were in effect by the note-on at 9600, a
/// chord struck with a switch was not; isolated switches took 3104…3584
/// frames (turning the last register off) and 4480…5120 (turning one on)
/// at 0.15…3.7 s. 2400 holds for the song.
pub(crate) const REGISTER_SWITCH_LATENCY: u64 = 2400;

/// Register switches pending at once.
pub(crate) const REGISTER_TOGGLES: usize = 8;

/// The bend wheel's range, semitones: the trial's, which takes no other
/// from MIDI (RPN 0 changes nothing).
pub const BEND_RANGE_SEMITONES: f32 = 2.0;

/// Each MIDI channel's bend wheel, −1..1.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct PitchBend {
    pub(crate) values: [f32; 16],
}

impl PitchBend {
    /// Channel `channel`'s bend, cents ([`bend_cents`]).
    pub(crate) fn cents(&self, channel: u8) -> f32 {
        bend_cents(self.values[channel as usize & 15])
    }
}

/// The trial's bend parameter spans ±48 semitones, cents.
const BEND_PARAMETER_CENTS: f32 = 4800.0;

/// The wheel at `value` (a 14-bit MIDI value v as (v − 8192)/8192) in
/// cents, as the trial's MIDI mapping sets its bend parameter. The
/// parameter runs over u ∈ [0, 1] for ±P cents (P = 4800) and the mapping
/// covers u = ½ ± r, r = R/2P (R the [`BEND_RANGE_SEMITONES`] in cents):
/// with x = v/16383, u = ½ + 2r·(x − ½), x within 10⁻⁴ of ½ taken as ½. One
/// step of the mapping, δ = 2r/16383, spans the cents of u from
/// δ·(⌊u/δ⌉ − ½) to a step above (the parameter's own ends at its ends),
/// and the parameter settles on the simplest decimal among them
/// ([`dsp::math::simplest_decimal`] to 10⁻⁶ cents). Hooked over all 16384
/// values at the event dispatcher (0x10000774c, event 0xf): every one
/// this; 25.02 for v = 9216 where R·(v − 8192)/8192 gives 25, so a held bend
/// drifted a note's phase about 1° a second.
pub(crate) fn bend_cents(value: f32) -> f32 {
    use dsp::math::{End, simplest_decimal};
    let p = BEND_PARAMETER_CENTS;
    let r = BEND_RANGE_SEMITONES * 100.0 / (p + p);
    let (low, high) = (0.5 - r, 0.5 + r);
    let per_step = 1.0 / 16383.0f32;
    let x = per_step * value.mul_add(8192.0, 8192.0);
    let u = if (x - 0.5).abs() < 1e-4 {
        0.5
    } else if x > 0.5 {
        (high + high - 1.0) * (x - 0.5) + 0.5
    } else {
        (low + low - 1.0) * (0.5 - x) + 0.5
    };
    let step = (high - low).abs() * per_step;
    let from = step * ((u / step).round() - 0.5);
    let to = step + from;
    let cents = |u: f32| ((u as f64 - 0.5) * 2.0 * p as f64) as f32;
    let a = if from <= 1e-6 { -p } else { cents(from) };
    let b = if to >= 0.999_999 { p } else { cents(to) };
    let ends = (End { value: a as f64, closed: true }, End { value: b as f64, closed: b == p });
    simplest_decimal(ends.0, ends.1, 1e-6) as f32
}

#[cfg(test)]
mod pitch_bend_tests {
    use super::PitchBend;

    #[test]
    fn each_channel_bends_its_own_notes_over_two_semitones() {
        let mut b = PitchBend::default();
        b.values[1] = 0.25;
        b.values[3] = -1.0;
        assert_eq!(b.cents(0), 0.0);
        // A quarter of the wheel (v = 10240) is the trial's 50.02.
        assert_eq!(b.cents(1), 50.02);
        assert_eq!(b.cents(3), -200.0);
    }

    /// The trial's bend events (hooked at 0x10000774c) for 14-bit values.
    #[test]
    fn the_wheel_settles_on_the_simplest_decimal_of_its_step() {
        let trial: [(u16, f32); 19] = [
            (0, -200.0),
            (1, -199.96),
            (3, -199.91),
            (4096, -99.98),
            (7168, -24.97),
            (8064, -3.1),
            (8186, -0.12),
            (8190, 0.0),
            (8192, 0.0),
            (8193, 0.0),
            (8194, 0.07),
            (8212, 0.5),
            (8232, 1.0),
            (8704, 12.52),
            (9216, 25.02),
            (12000, 93.0),
            (12288, 100.02),
            (16382, 199.98),
            (16383, 200.0),
        ];
        for (v, cents) in trial {
            assert_eq!(super::bend_cents((v as f32 - 8192.0) / 8192.0), cents, "value {v}");
        }
    }
}
