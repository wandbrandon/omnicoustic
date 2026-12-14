//! The note table: which note sounds on which string, and from it each
//! string's pitch, period and gate, and where the bow sits on it (the reference
//! tick `0x169f0c`, the stages before and after the bow controller, and the
//! note set-up `0x184c04`).
//!
//! One note sounds at a time, on one of the four strings. Its pitch in
//! semitones is the note plus the pitch wheel and the bow's own bend, and a
//! glide when a slow slur asks for one. A 90 Hz low-pass smooths it, and
//! the string is tuned to
//!
//! ```text
//! f₀ = q·(t + t·x/(1 + x)),   t = A·2^((p − 69)/12),   x = d·t,
//! ```
//!
//! where q tunes a stopped string a little sharp (the string model plays
//! flat of its delay), and d carries the vibrato and a slow random wobble
//! of the finger: `d = (0.85·r + 0.52)·T_open·(vibrato + wobble)` with r
//! the stopped length of the string. An open string takes no vibrato.
//!
//! A slur glides only when it is played softly: the pitch then starts at
//! the old note and moves to the new one at a limited rate. A wide, fast
//! glide slides only its first and last parts and jumps the middle, as a
//! hand shifts; a glide to another string stays on the old string for its
//! first part.
//!
//! A double stop holds a second, higher note on the next string; the hand
//! chooses the strings ([`crate::hand`]). The second note shares the first
//! one's vibrato and wobble and does not glide.
//!
//! A plucked string starts up to 3 % sharp and settles, and its own
//! signal bends its pitch a little, as a string that touches the
//! fingerboard does: its period is `(1 + s + b)/f₀`, with `s` the pluck's
//! transient and `b` the low-passed signal.
//!
//! Not ported yet: a glide of the second note and
//! its own delayed vibrato.

use crate::controller::{MODEL_RATE, STRINGS};
use crate::hand::{self, Fingers, Hand, Muting, Position, Stops};
use crate::parts::{Biquad, Slew, highpass, lowpass, noise, retune_lowpass};
use crate::player::Stroke;
use crate::string::Stop;
use dsp::design::cookbook::Shape;
use dsp::rng::Xorshift128;
use dsp::signal::one_pole::OnePole;
use dsp::signal::ring::Ring;
use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;

/// Ticks between two updates of the slow values.
const CONTROL_TICKS: u32 = 10;
/// The rate of those updates.
const CONTROL_RATE: f64 = MODEL_RATE / CONTROL_TICKS as f64;
/// Ticks a slurred note waits before its vibrato fades in: 0.16 s.
const SLUR_WAIT: u32 = 7056;
/// The widest step that glides, in semitones, and the fastest glide, in
/// semitones a second.
const WIDEST_GLIDE: f32 = 15.0;
const FASTEST_GLIDE: f32 = 160.0;
/// A glide wider than `SHIFT_STEP` semitones that would run faster than
/// `SHIFT_RATE` slides at that rate and jumps its middle.
const SHIFT_STEP: f32 = 2.0;
const SHIFT_RATE: f32 = 36.0;
/// The pitch table's stretch: the reference reads its 32000-entry table of 128
/// semitones at `p·32000/128` where the entries stand 128/31999 apart.
const TABLE_STRETCH: f64 = 32_000.0 / 31_999.0;

/// What belongs to the instrument and the player's settings. The defaults
/// are the violin's.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The open strings' MIDI notes, lowest first.
    pub open: [i32; STRINGS],
    /// Where on the neck the hand plays, and what a slur does to the
    /// string it leaves.
    pub position: Position,
    pub muting: Muting,
    /// How much sharper than its note a stopped string is tuned.
    pub stopped_sharp: [f64; STRINGS],
    /// The open string's frequency over its open note's.
    pub open_sharp: [f64; STRINGS],
    /// The frequency of A4, in Hz.
    pub master_tune: f64,
    /// The micro tuning, by the pressed key's pitch class: the sounding
    /// note less `transpose`.
    pub micro: Micro,
    /// Semitones the keys are transposed by.
    pub transpose: i32,
    /// The temperament's stretch, in cents: the lowest open string is
    /// tuned that much flat and the note `highest` that much sharp, the
    /// notes between in a straight line (measured on the reference's temperament
    /// setting, note by note).
    pub stretch: f32,
    pub highest: i32,
    /// The pitch wheel's range down and up, in semitones.
    pub bend_range: [f32; 2],
    /// Each stopped note lands a random offset inside ± this.
    pub finger_spread: f32,
    /// The size of the finger's slow random wobble, and the player's
    /// setting for it, 0..1.
    pub finger_wobble: f32,
    pub random_finger: f32,
    /// How much a moving pitch holds the bow back, 0..1.
    pub transitions: f32,
    /// The vibrato: its rate in Hz, the seconds it takes to fade in, how
    /// much its rate and depth wander, and its size.
    pub vibrato_rate: f32,
    pub vibrato_fade: f32,
    pub vibrato_random: f32,
    pub vibrato_size: f32,
    /// The longest portamento, 1..4: slower glides, and louder notes
    /// that still glide. Without one no slur glides.
    pub portamento: Option<f32>,
    /// What sets a glide's speed.
    pub glide_by: GlideBy,
    /// The part of a glide played before the hand shifts or crosses to the
    /// next string, and after.
    pub glide_split: [f32; 2],
    /// The seconds a string takes to cross from its free pitch to its
    /// bowed one.
    pub crossfade: f64,
    /// The lowest string plays every note (the instrument sets this from
    /// its string model).
    pub single: Option<Single>,
    pub legato: Legato,
}

/// What a wide slur on one string does: from this interval on, a slur
/// that does not glide hands the note over to a fresh length of string
/// ([`Slur`]) instead of retuning the sounding one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Legato {
    Off,
    FromFourth,
    FromFifth,
}

impl Legato {
    /// The least interval handed over, in semitones.
    fn least(self) -> Option<i32> {
        match self {
            Legato::Off => None,
            Legato::FromFourth => Some(5),
            Legato::FromFifth => Some(7),
        }
    }
}

/// A slur handed over to a fresh length of string: the periods it starts
/// at, 0.35 of the step short of the new note, and ends at, in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slur {
    pub start_period: f64,
    pub period: f64,
}

/// A wide slur's hand-over: the lower note's string, and with it the
/// upper note's string of a pair (whatever the upper note itself did).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Handover {
    pub slur: Slur,
    /// The upper note's string and the periods of its last slur along it.
    pub second: Option<(usize, Slur)>,
}

/// The micro tuning: twelve slots, each a switch and its cents, that
/// start at the root's pitch class (slot 0 tunes the root).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Micro {
    pub on: [bool; 12],
    pub cents: [f32; 12],
    /// The root's pitch class, 0 for C.
    pub root: usize,
}

impl Default for Micro {
    fn default() -> Self {
        Micro { on: [false; 12], cents: [-50.0; 12], root: 0 }
    }
}

impl Micro {
    /// The cents added to pitch class `class`, 0 for C.
    #[must_use]
    pub fn cents(&self, class: usize) -> f32 {
        let slot = (class + 12 - self.root % 12) % 12;
        if self.on[slot] { self.cents[slot] } else { 0.0 }
    }
}

/// One string plays every note: the hand never changes string, of two
/// notes only the lower sounds, the open string takes vibrato, and the
/// tuning is offset as the reference offsets it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Single {
    /// Added to the master tune, in Hz.
    pub hz: f64,
    /// Added to every note, in cents.
    pub cents: f32,
    /// The string whose stopped sharpness it has: the lowest's when the
    /// single string was chosen last, the third's when the way of playing
    /// was chosen on it (the reference's play-mode handler writes the third
    /// string's value while the single string is on).
    pub stopped_as: usize,
}

impl Default for Single {
    fn default() -> Self {
        Single { hz: -1.3, cents: -6.0, stopped_as: 0 }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            open: [55, 62, 69, 76],
            position: Position::Middle,
            muting: Muting::Within(2),
            stopped_sharp: [1.018, 1.015, 1.012, 1.008],
            open_sharp: [1.011, 1.009, 1.006, 1.004],
            master_tune: 440.0,
            micro: Micro::default(),
            transpose: 0,
            stretch: 0.0,
            highest: 101,
            bend_range: [2.0, 2.0],
            finger_spread: 0.015,
            finger_wobble: 3.1e-5,
            random_finger: 0.5,
            transitions: 0.5,
            vibrato_rate: 5.8,
            vibrato_fade: 0.25,
            vibrato_random: 6.0,
            vibrato_size: 0.19,
            portamento: Some(2.5),
            glide_by: GlideBy::Velocity,
            glide_split: [0.5, 0.5],
            crossfade: 0.006,
            single: None,
            legato: Legato::FromFourth,
        }
    }
}

/// What a slur's glide takes its speed from: the softer the key, or the
/// longer the time, the slower the glide.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum GlideBy {
    /// The slurred note's key velocity `v`.
    Velocity,
    /// A portamento time `t`, 0..1, in place of the velocity:
    /// `v = 127·(1 − t)`, measured on the reference's glides (3.4 semitones a
    /// second over a whole tone at `t = 1`, none at `t = 0.2`).
    Time(f32),
}

impl Settings {
    /// The settings for plucked or struck strings: a stopped string is
    /// tuned less sharp, and a held string follows its tuning two ticks
    /// late in place of 6 ms.
    #[must_use]
    pub fn plucked(self) -> Self {
        Settings {
            stopped_sharp: [1.01, 1.007, 1.004, 1.002],
            crossfade: 2.5 / MODEL_RATE,
            single: self.single.map(|single| Single { hz: -1.4, ..single }),
            ..self
        }
    }

    /// The frequency of MIDI pitch `p`.
    fn hz(&self, p: f64) -> f64 {
        (self.master_tune + self.single.map_or(0.0, |single| single.hz)) * ((p - 69.0) / 12.0).exp2()
    }

    /// The period of string `i` as the string model holds it open. The
    /// single string's Hz offset is not in it (the reference sets the open periods
    /// with the tuning, not with the string model; its open G sounds at
    /// the four strings' pitch).
    #[must_use]
    pub fn open_period(&self, i: usize) -> f64 {
        let hz = self.master_tune * ((self.open[i] as f64 - 69.0) / 12.0).exp2();
        1.0 / (hz * self.open_sharp[i])
    }

    /// The string a new stroke takes `note` on.
    #[must_use]
    pub fn string_for(&self, note: i32) -> usize {
        hand::string_for(&self.open, self.position, note).unwrap_or(0)
    }
}

/// The whole ticks in the crossfade time: how late a bowed string follows
/// its tuned frequency.
fn late_ticks(s: &Settings) -> usize {
    (MODEL_RATE * s.crossfade).floor() as usize
}

/// A note the player starts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteStart {
    pub note: i32,
    /// The second note of a double stop.
    pub second: Option<i32>,
    /// The strings the notes are to take.
    pub fingers: Fingers,
    /// The key velocity, 1..127.
    pub velocity: f32,
    /// How the note joins the one before: the left hand sets its fingers
    /// afresh on [`Stroke::Detached`] and [`Stroke::Restopped`], and moves
    /// as in a slur otherwise.
    pub stroke: Stroke,
    /// The bow is on the string as the note starts.
    pub bow_on: bool,
}

/// What the note table reads each tick.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Input {
    /// The bow is on the string for the note.
    pub key_held: bool,
    /// The sustain pedal keeps the bow on the string after the key.
    pub latched: bool,
    /// The pitch wheel, −1..1.
    pub bend: f32,
    /// The bow's own bend of the pitch, in semitones
    /// ([`crate::controller::Controller::pitch_offset`]).
    pub pitch_offset: f32,
    /// The vibrato depth, 0..1.
    pub vibrato: f32,
    /// How far the sounding string's own signal bends its pitch: the
    /// signal times the fingerboard's interference, 0 under the bow.
    pub interference: f32,
}

/// What the note table holds for one string.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StringNote {
    /// 1 while the bow plays the string.
    pub gate: f32,
    /// The frequency the string is tuned to, in Hz, and its period.
    pub frequency: f64,
    pub period: f64,
    /// How fast the pitch moves, smoothed: it holds the bow back.
    pub glide: f32,
    /// The stopped string's length over the open string's.
    pub ratio: f64,
    /// Whether the string sounds its open note or is stopped by a finger.
    pub stop: Stop,
    /// Where the bow is to sit: its distance from the bridge over the open
    /// string's length.
    pub bow_position: f64,
}

/// How a slurred note reaches its pitch.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Glide {
    /// At once; the pitch smoother rounds the step.
    Step,
    /// Slides all the way on its string.
    Slide,
    /// Slides the first part on its string, then crosses to string `to`.
    Cross { to: usize },
    /// Slides the first and the last part and jumps between them; `part`
    /// is how much of the way the slides cover.
    Shift { part: f32 },
    /// Slides the first part, then crosses to string `to` and jumps to the
    /// last part.
    ShiftCross { to: usize, part: f32 },
}

/// One string's pitch.
#[derive(Clone, Debug)]
struct StringPitch {
    /// The pitch asked for and the glide's offset from it, in semitones.
    target: f32,
    offset: f32,
    smooth: Biquad,
    /// The pitch's rate of change and its smoothed size.
    rate: OnePole,
    moving: OnePole,
    /// Follows twice the gate: 1 after 6 ms of bowing, 2 after 12 ms.
    bowed: Slew,
    /// Follows the gate down slowly: a string below 0.05 is silent.
    ringing: Slew,
    /// The pitch filters start afresh on the next note.
    silent: bool,
    /// The tuned frequency of the last 6 ms.
    recent: Ring<f64>,
    /// The vibrato and the finger's wobble, as the string last took them.
    bend: f64,
    /// The bow position this string's length asks for.
    reach: f64,
}

/// The left hand: which note each string holds and how its pitch moves.
#[derive(Clone, Debug)]
pub struct NoteTable {
    settings: Settings,

    /// The outputs.
    strings: [StringNote; STRINGS],
    string_changed: bool,
    second_changed: bool,
    bow_placed: bool,
    reach: f64,

    pitches: [StringPitch; STRINGS],
    /// The fingers as the last start set them.
    hand: Hand,
    /// The lower note and the string it sounds on (a glide to another
    /// string stays on the old one for its first part).
    note: Option<i32>,
    string: usize,
    string_before: Option<usize>,
    /// The upper note of a double stop and its string.
    second: Option<(i32, usize)>,
    second_before: Option<usize>,
    glide: Glide,
    /// The glide's offset on its way to 0, and the step it started from.
    gliding: Slew,
    step: f32,

    ticks_to_control: u32,
    finger_offset: f32,
    wobble_filter: Biquad,
    wobble: f32,
    /// The vibrato: ticks until it may fade in, its fade and depth, the
    /// phase in cycles and the wander of its rate and depth.
    vibrato_wait: u32,
    vibrato_on: bool,
    vibrato_setting: f32,
    vibrato_fade: Slew,
    vibrato_depth: Slew,
    phase: f64,
    rate_wander: f32,
    depth_wander: f32,
    vibrato: f32,

    /// Ticks until the bow is set down afresh: the reference does it the tick
    /// after a detached note starts.
    ticks_to_place: Option<u32>,
    reach_smooth: OnePole,
    /// A pluck's pitch transient, and the string's signal as it bends the
    /// pitch.
    transient: f64,
    interference: OnePole,
    bent: f64,
    slur: Option<Handover>,
    /// The periods of the upper note's last slur along its string.
    second_slur: Slur,
    random: Xorshift128,
}

/// What is left of a pluck's pitch transient a tick on.
const TRANSIENT_KEPT: f64 = 0.9998;

impl NoteTable {
    /// A hand off the strings; `seed` starts the fingers' wobble.
    #[must_use]
    pub fn new(settings: Settings, seed: u32) -> Self {
        let s = &settings;
        let pitch = |i: usize| StringPitch {
            target: s.open[i] as f32,
            offset: 0.0,
            smooth: Biquad::new(Shape::LowPass, 90.0, 0.6, MODEL_RATE),
            rate: highpass(3.5, MODEL_RATE),
            moving: lowpass(90.0, MODEL_RATE),
            bowed: Slew::new(0.0, 1.0 / s.crossfade, 1.0 / s.crossfade, MODEL_RATE),
            ringing: Slew::new(0.0, f64::INFINITY, 5.5, MODEL_RATE),
            silent: true,
            recent: Ring::new(late_ticks(s)),
            bend: 0.0,
            reach: 0.12,
        };
        let string = |i: usize| {
            let frequency = s.hz(s.open[i] as f64 * TABLE_STRETCH);
            StringNote {
                gate: 0.0,
                frequency,
                period: 1.0 / frequency,
                glide: 0.0,
                ratio: 1.0,
                stop: Stop::Fingered,
                bow_position: 0.12,
            }
        };
        NoteTable {
            settings,
            strings: std::array::from_fn(string),
            string_changed: false,
            second_changed: false,
            bow_placed: false,
            reach: 0.12,
            pitches: std::array::from_fn(pitch),
            hand: Hand::new(&settings.open, settings.position),
            note: None,
            string: 0,
            string_before: None,
            second: None,
            second_before: None,
            glide: Glide::Step,
            gliding: Slew::new(0.0, 100.0, 100.0, MODEL_RATE),
            step: 0.0,
            ticks_to_control: 0,
            finger_offset: 0.0,
            wobble_filter: Biquad::new(Shape::BandPass, 1.4, 1.6, CONTROL_RATE),
            wobble: 0.0,
            vibrato_wait: 0,
            vibrato_on: false,
            vibrato_setting: 0.0,
            vibrato_fade: Slew::new(0.0, 1.0 / s.vibrato_fade as f64, 1.0 / s.vibrato_fade as f64 + 6.0, CONTROL_RATE),
            vibrato_depth: Slew::new(0.0, 1000.0, 1000.0, CONTROL_RATE),
            phase: 0.0,
            rate_wander: 0.0,
            depth_wander: 0.0,
            vibrato: 0.0,
            ticks_to_place: Some(0),
            reach_smooth: OnePole { y1: 0.12, ..lowpass(4.0, MODEL_RATE) },
            transient: 0.0,
            interference: lowpass(1080.0, MODEL_RATE),
            bent: 0.0,
            slur: None,
            second_slur: Slur { start_period: 0.0, period: 0.0 },
            random: Xorshift128::seeded(seed),
        }
    }

    /// The string the note is on.
    #[must_use]
    pub fn string(&self) -> usize {
        self.string
    }

    /// The settings in use.
    #[must_use]
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Changes the settings between notes; the hand stays where it is.
    pub fn set_settings(&mut self, settings: Settings) {
        let late = late_ticks(&settings);
        for (pitch, string) in self.pitches.iter_mut().zip(&self.strings) {
            pitch.bowed.set_rise(1.0 / settings.crossfade);
            pitch.bowed.set_fall(1.0 / settings.crossfade);
            if late != late_ticks(&self.settings) {
                // The new history holds the string's tuning as it stands.
                pitch.recent = Ring::new(late);
                for _ in 0..late {
                    pitch.recent.push(string.frequency);
                }
            }
        }
        self.vibrato_fade.set_rise(1.0 / settings.vibrato_fade as f64);
        self.vibrato_fade.set_fall(1.0 / settings.vibrato_fade as f64 + 6.0);
        self.settings = settings;
    }

    /// What the table holds for each string.
    #[must_use]
    pub fn strings(&self) -> &[StringNote; STRINGS] {
        &self.strings
    }

    /// Whether the note moved to another string this tick.
    #[must_use]
    pub fn string_changed(&self) -> bool {
        self.string_changed
    }

    /// Whether the upper note of a double stop took a string, or another
    /// one, this tick.
    #[must_use]
    pub fn second_changed(&self) -> bool {
        self.second_changed
    }

    /// The gain on each string's resonance while it is not bowed: a
    /// string a slur has just left is damped.
    #[must_use]
    pub fn ring(&self) -> &[f32; STRINGS] {
        &self.hand.ring
    }

    /// Whether the bow was set down afresh this tick: its position jumps.
    #[must_use]
    pub fn bow_placed(&self) -> bool {
        self.bow_placed
    }

    /// The bow position the sounding string's length asks for, smoothed.
    #[must_use]
    pub fn reach(&self) -> f64 {
        self.reach
    }

    /// The vibrato as a fraction of the string's length.
    #[must_use]
    pub fn vibrato(&self) -> f32 {
        self.vibrato
    }

    /// The hand-over the last start asked of the sounding string, once.
    pub fn take_slur(&mut self) -> Option<Handover> {
        self.slur.take()
    }

    /// Whether the note started last glides to its pitch.
    #[must_use]
    pub fn glides(&self) -> bool {
        self.glide != Glide::Step
    }

    /// The sounding note is plucked or struck at `strength`, 0..127: its
    /// pitch starts `3 %·strength/127` sharp.
    pub fn pluck(&mut self, strength: f32) {
        self.transient = -0.03 * f64::from(strength) / 127.0;
        if let Some(note) = self.note {
            retune_lowpass(&mut self.interference, self.settings.hz(f64::from(note)) + 200.0, MODEL_RATE);
        }
    }

    /// Starts a note.
    pub fn start(&mut self, start: NoteStart) {
        let mut random = self.random;
        self.start_with(start, noise(&mut random));
        self.random = random;
    }

    /// [`Self::start`] with the finger's uniform random offset in
    /// `[−1, 1]` given.
    pub fn start_with(&mut self, start: NoteStart, unit_finger: f32) {
        let s = self.settings;
        let new_bow = matches!(start.stroke, Stroke::Detached | Stroke::Restopped);
        // The hand sets its fingers from where the lower note sounds.
        self.hand.string = self.string;
        // One string: the lower note alone. A note two octaves and a
        // semitone above the open string or higher that is asked for on a
        // string of its own goes to the second or the third string, which
        // nothing plays in this model: it is silent.
        let mut unplayed = None;
        let stops = match s.single {
            None => {
                Stops { note: start.note, second: start.second, fingers: start.fingers, new_bow, bow_on: start.bow_on }
            }
            Some(_) => {
                let note = start.second.map_or(start.note, |second| second.min(start.note));
                let hinted = !matches!(start.fingers, Fingers::Free | Fingers::Keep);
                if hinted && note >= s.open[0] + 25 {
                    unplayed = Some(if note - s.open[1] <= 24 { 1 } else { 2 });
                }
                Stops { note, second: None, fingers: Fingers::Free, new_bow, bow_on: start.bow_on }
            }
        };
        let had_second = self.second.is_some();
        let legato = self.hand.set(stops, &s.open, s.position, s.muting);
        if s.single.is_some() {
            self.hand.string = unplayed.unwrap_or(0);
            self.hand.ring[0] = 1.0;
        }
        let (low, to) = (self.hand.low.unwrap_or(start.note), self.hand.string);
        let second_before = self.second;
        self.second = self.hand.high.zip(self.hand.second);
        if let Some((_, string)) = self.second {
            self.pitches[string].offset = 0.0;
        }
        // How far the string's pitch stood off its note: the wheel, the
        // bow and the tuning.
        let lift = self.note.map_or(0.0, |note| self.pitches[self.string].target - note as f32);
        let before = self.note.replace(low);
        let slurred = !new_bow;
        if before != Some(low) {
            let open = low == s.open[to];
            self.finger_offset = if open { 0.0 } else { s.finger_spread * unit_finger };
        }
        for pitch in &mut self.pitches {
            pitch.silent |= pitch.ringing.value < 0.05;
        }

        let step = match before {
            Some(before) if slurred => (low - before) as f32 - self.gliding.value as f32,
            _ => 0.0,
        };
        let velocity = match s.glide_by {
            GlideBy::Velocity => start.velocity,
            GlideBy::Time(time) => 127.0 * (1.0 - time),
        };
        let longest = s.portamento.unwrap_or(0.0);
        let rate = ((step.abs() + 3.0) * (velocity + 15.0).powi(2) * (5.5 - longest) * 0.001).min(FASTEST_GLIDE);
        // A double stop does not glide, into it or out of it.
        let glides = slurred
            && legato
            && !had_second
            && self.second.is_none()
            && s.portamento.is_some()
            && velocity <= 5.0 * longest + 39.0
            && step.abs() <= WIDEST_GLIDE;
        let crosses = to != self.string;
        self.step = step;
        self.vibrato_wait = SLUR_WAIT;
        if !glides {
            // No glide: the note's string takes the pitch as it is asked
            // for, whatever an earlier glide left on it.
            self.glide = Glide::Step;
            // A wide slur along one string is handed over.
            let interval = before.filter(|_| slurred && !crosses).map(|before| low - before);
            // It starts 0.35 of its step short of the note.
            let along = |to_note: f64, interval: i32| {
                let from = to_note - 0.35 * f64::from(interval);
                Slur { start_period: 1.0 / s.hz(from * TABLE_STRETCH), period: 1.0 / s.hz(to_note * TABLE_STRETCH) }
            };
            // The upper note of a pair keeps the periods of its own last
            // slur along its string, of any width.
            if let (true, Some((high, string)), Some((before, string_before))) = (slurred, self.second, second_before)
                && string == string_before
            {
                self.second_slur = along(f64::from(high), high - before);
            }
            self.slur = interval.zip(s.legato.least()).filter(|(interval, least)| interval.abs() >= *least).map(
                |(interval, _)| Handover {
                    slur: along(f64::from((low as f32 + lift).trunc()), interval),
                    second: self.second.map(|(_, string)| (string, self.second_slur)),
                },
            );
            self.string = to;
            self.pitches[to].offset = 0.0;
            if !slurred {
                // A new stroke sets the bow down afresh and starts its
                // vibrato from rest, two ticks on.
                self.vibrato_wait = 2;
                self.vibrato_fade.value = 0.0;
                self.phase = 0.0;
                self.ticks_to_place = Some(1);
            }
            self.vibrato_on = false;
            return;
        }
        let shifts = step.abs() > SHIFT_STEP && rate > SHIFT_RATE;
        let part = SHIFT_RATE / rate;
        self.glide = match (shifts, crosses) {
            (false, false) => Glide::Slide,
            (false, true) => Glide::Cross { to },
            (true, false) => Glide::Shift { part },
            (true, true) => Glide::ShiftCross { to, part },
        };
        let rate = if shifts { SHIFT_RATE } else { rate } as f64;
        self.gliding.set_rise(rate);
        self.gliding.set_fall(rate);
        // The pitch asked for is the new note's at once; the offset starts
        // at the old note and glides to 0.
        self.gliding.value = -step as f64;
        self.pitches[self.string].offset = -step;
        self.vibrato_on = false;
    }

    /// One tick, before the bow controller's.
    pub fn tick(&mut self, input: &Input) {
        let mut random = self.random;
        self.tick_with(input, &mut || noise(&mut random));
        self.random = random;
    }

    /// [`Self::tick`] with the uniform random draws in `[−1, 1]` given.
    /// It draws one on a control tick for the finger's wobble, and two
    /// when the vibrato ends a cycle, for its rate and its depth.
    pub fn tick_with(&mut self, input: &Input, draw: &mut dyn FnMut() -> f32) {
        let s = self.settings;
        self.vibrato_setting = input.vibrato;
        self.string_changed = self.note.is_some() && self.string_before != Some(self.string);
        if self.note.is_some() {
            self.string_before = Some(self.string);
        }
        let second = self.second.map(|(_, string)| string);
        self.second_changed = second.is_some() && second != self.second_before;
        self.second_before = second;
        if self.vibrato_wait > 0 {
            self.vibrato_wait -= 1;
        } else {
            self.vibrato_on = true;
        }

        // The slow values: the finger's wobble around where it landed, and
        // the vibrato's depth, lower once the key is up.
        if self.ticks_to_control == 0 {
            let raw = s.finger_wobble * CONTROL_RATE as f32 * draw();
            let wobble = self.wobble_filter.tick((self.finger_offset + raw) as f64) as f32;
            self.wobble = (0.42 * s.random_finger + 0.17) * wobble;
            let fade = self.vibrato_fade.next(if self.vibrato_on { 1.0 } else { 0.0 }) as f32;
            let held = if input.key_held { 1.0 } else { 0.6 };
            self.vibrato_depth.next((held * 127.0 * input.vibrato * fade) as f64);
            self.ticks_to_control = CONTROL_TICKS;
        }
        self.ticks_to_control -= 1;

        // The vibrato: a sine whose rate and depth take a random step at
        // the end of each cycle.
        let depth = self.vibrato_depth.value as f32;
        self.vibrato = 0.0;
        if depth > 1e-4 {
            let sine = (TAU * self.phase).sin() as f32;
            self.vibrato = depth * s.vibrato_size * 0.0005 * sine * (1.0 + self.depth_wander);
            self.phase += s.vibrato_rate as f64 / (MODEL_RATE * (1.0 + self.rate_wander as f64));
            // The reference plays the sine from a table of 4410 samples and wraps
            // four samples past the cycle's end.
            if self.phase >= 1.0 + 4.0 / 4410.0 {
                self.phase -= 1.0;
                self.rate_wander = 0.5 * (self.rate_wander + 0.008 * draw() * s.vibrato_random);
                self.depth_wander = 0.5 * (self.depth_wander + 0.015 * draw() * s.vibrato_random);
            }
        }

        let Some(note) = self.note else { return };
        self.finger(self.string, note, input);
        if let Some((high, string)) = self.second {
            self.finger(string, high, input);
        }
        if input.key_held {
            self.glide();
        }
        let i = self.string;
        let low = self.sound(i);
        let high = self.second.map(|(high, string)| (high, string, self.sound(string)));

        let on = (input.key_held || input.latched) && note > 0;
        for (j, (out, pitch)) in self.strings.iter_mut().zip(&mut self.pitches).enumerate() {
            let stopped =
                if j == i { Some(note) } else { self.second.filter(|&(_, string)| string == j).map(|(n, _)| n) };
            out.gate = if on && stopped.is_some() { 1.0 } else { 0.0 };
            out.stop = if stopped == Some(s.open[j]) { Stop::Open } else { Stop::Fingered };
            pitch.ringing.next(out.gate as f64);
        }

        if self.transient.abs() > 1e-4 {
            self.transient *= TRANSIENT_KEPT;
        }
        self.tune(i, note, low, 1.0 + self.transient + self.bent);
        if let Some((high, string, sound)) = high {
            self.tune(string, high, sound, 1.0);
        }
        // An open string is bent half as far.
        let reach = if note == s.open[i] { 0.5 } else { 1.0 };
        self.bent = f64::from(self.interference.tick(reach * input.interference));
    }

    /// The pitch string `i` is asked for with `note` on it, and how far
    /// the vibrato and the finger's wobble bend its tuning.
    fn finger(&mut self, i: usize, note: i32, input: &Input) {
        let s = self.settings;
        let bend = input.bend * s.bend_range[if input.bend >= 0.0 { 1 } else { 0 }];
        let along = (note - s.open[0]) as f32 / (s.highest - s.open[0]) as f32;
        let detune =
            0.01 * (s.micro.cents((note - s.transpose).rem_euclid(12) as usize) + s.stretch * (2.0 * along - 1.0));
        // The lowest open string cannot be played flat (the reference plays it in
        // tune under a stretch that would flatten it).
        let detune = if note == s.open[0] { detune.max(0.0) } else { detune };
        let detune = detune + 0.01 * s.single.map_or(0.0, |single| single.cents);
        let target = input.pitch_offset + bend + note as f32 + detune;

        // A string that was silent when its note came starts at the pitch.
        let pitch = &mut self.pitches[i];
        pitch.target = target;
        if pitch.silent && note > 0 {
            pitch.smooth.settle(target as f64);
            pitch.rate.x1 = target;
            pitch.rate.y1 = 0.0;
            self.strings[i].glide = 0.0;
            pitch.silent = false;
        }

        // The string's stopped length scales the vibrato and the wobble
        // that bend its tuning.
        // On the single string the open note takes the vibrato too.
        let ratio = self.strings[i].ratio as f32;
        let (length, still) = match s.single {
            None => (0.85 * ratio + 0.52, note == s.open[i]),
            Some(_) => (ratio + 0.02, false),
        };
        let open_period = (1.0 / s.hz(s.open[i] as f64)) as f32;
        let bends = if still { 0.0 } else { self.vibrato } + self.wobble;
        self.pitches[i].bend = (length * open_period * bends) as f64;
    }

    /// String `i`'s smoothed pitch, and how far it is free of the bow
    /// (1 free, 0 after 12 ms of bowing).
    fn sound(&mut self, i: usize) -> (f64, f64) {
        let (pitch, out) = (&mut self.pitches[i], &mut self.strings[i]);
        let bowed = pitch.bowed.next(2.0 * out.gate as f64);
        let free = 1.0 - (bowed - 1.0).max(0.0);
        let p = pitch.target + pitch.offset;
        let rate = pitch.rate.tick(p).abs().min(0.76);
        out.glide = pitch.moving.tick((0.55 * self.settings.transitions + 0.21) * rate);
        (pitch.smooth.tick(p as f64), free)
    }

    /// The frequency string `i` is tuned to with `note` on it; a bowed
    /// string follows it 6 ms late. Its period is `stretch` over the
    /// frequency.
    fn tune(&mut self, i: usize, note: i32, (smooth, free): (f64, f64), stretch: f64) {
        let s = self.settings;
        let t = s.hz(smooth * TABLE_STRETCH);
        let sharp =
            if note == s.open[i] { 1.0 } else { s.stopped_sharp[s.single.map_or(i, |single| single.stopped_as)] };
        let d = self.pitches[i].bend;
        let tuned = (t + d * t / (d + 1.0 / t)) * sharp;
        let pitch = &mut self.pitches[i];
        let late = pitch.recent.past(late_ticks(&s) - 1);
        pitch.recent.push(tuned);
        let out = &mut self.strings[i];
        out.frequency = late + (tuned - late) * free;
        out.period = stretch / out.frequency;
    }

    /// The glide's offset moves towards 0; a crossing glide changes string
    /// once its first part is played, and a shifting one jumps its middle.
    fn glide(&mut self) {
        let [first, last] = self.settings.glide_split;
        let step = self.step;
        let slide = |table: &mut Self| {
            let offset = table.gliding.next(0.0) as f32;
            table.pitches[table.string].offset = offset;
            offset.abs()
        };
        match self.glide {
            Glide::Step => {}
            Glide::Slide => {
                slide(self);
            }
            Glide::Cross { to } => {
                if slide(self) < last * step.abs() && to != self.string {
                    self.string = to;
                }
            }
            Glide::Shift { part } => {
                let left = slide(self);
                if left > part * last * step.abs() && left < (1.0 - first * part) * step.abs() {
                    self.gliding.value = (-0.98 * part * last * step) as f64;
                }
            }
            Glide::ShiftCross { to, part } => {
                if slide(self) < (1.0 - first * part) * step.abs() && to != self.string {
                    self.string = to;
                    self.gliding.value = (-0.98 * part * last * step) as f64;
                }
            }
        }
    }

    /// The second half of the tick, after the bow controller's: where the
    /// bow sits. `bow_position` and `wander` are the controller's;
    /// `running` tells which strings' voices run this tick, bowed or still
    /// ringing.
    pub fn place_bow(&mut self, bow_position: f64, wander: f64, running: [bool; STRINGS]) {
        // The bow follows the sounding string's length slowly, slower
        // under a deep vibrato.
        retune_lowpass(&mut self.reach_smooth, (5.0 - 9.0 * self.vibrato_setting as f64).clamp(2.6, 4.0), MODEL_RATE);
        let reach = self.pitches[self.string].reach as f32;
        self.bow_placed = self.ticks_to_place == Some(0);
        if self.bow_placed {
            self.reach_smooth.y1 = reach;
        }
        self.ticks_to_place = self.ticks_to_place.and_then(|ticks| ticks.checked_sub(1));
        self.reach = self.reach_smooth.tick(reach) as f64;
        let position = wander + self.reach;
        for (i, (out, pitch)) in self.strings.iter_mut().zip(&mut self.pitches).enumerate() {
            if out.gate > 0.0 {
                out.bow_position = position;
            }
            // The shorter a sounding string is stopped, the nearer the
            // bridge the bow plays it.
            if running[i] {
                let open = self.settings.open_period(i);
                let period = if (0.0..=open).contains(&out.period) { out.period } else { open };
                let ratio = (period / open).clamp(0.0, 1.0);
                // The single string counts 0.85 of its stopped length.
                (out.ratio, pitch.reach) = match self.settings.single {
                    None => (ratio, 0.5 * (1.0 + ratio) * bow_position),
                    Some(_) => {
                        let ratio = 0.85 * ratio + 0.15;
                        (ratio, ratio * bow_position)
                    }
                };
            }
        }
    }
}
