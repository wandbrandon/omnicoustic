//! The player: what the keys, the expression and vibrato controllers and
//! the pitch wheel ask of the bow and the left hand, one tick at a time
//! (the reference's MIDI state: `0x17dbb4` notes and controllers, `0x1812a8` note
//! start, `0x6f800` controller curves).
//!
//! A key pressed while another is down, or within 18 ms of the last
//! release, is slurred; the keys still down wait on a stack, and releasing
//! the sounding one returns to the last of them. One note sounds at a
//! time, or two ([`Polyphony`]): the modes
//! that can play a double stop start a phrase's first note a chord window
//! late, so a second key inside the window joins it. The sustain pedal
//! keeps the bow on the string after the keys are up.
//!
//! With a breath controller ([`Breath`]) the keys only choose the notes:
//! the bow plays while the expression is up, as a wind player's breath
//! would have it.

use crate::controller::MODEL_RATE;
use crate::hand::Fingers;
use dsp::rng::Xorshift128;
use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;

/// Ticks between two hand-overs of controller values to the model.
const CONTROLLER_TICKS: u64 = 48;
/// Ticks between two updates of the wheel's smoother and of the vibrato
/// depth the left hand reads, and the tick of the first.
const HAND_TICKS: u64 = 32;
const HAND_FIRST: u64 = 9;
/// Keys that can wait below the sounding one.
const WAITING_KEYS: usize = 10;
/// After a double stop ends, Auto pairs a new key with the one still held
/// for this long past the chord window, in seconds.
const PAIR_AGAIN: f64 = 0.15;
/// The velocity a note is restarted with when the key above it lifts.
const RETURN_VELOCITY: f32 = 95.0;
/// The breath starts above the first level of the expression (of its
/// full 127) and ends at or under the second; a note starts once the
/// breath has lasted this many seconds.
const BREATH_ON: f64 = 0.031;
const BREATH_OFF: f64 = 0.009;
const BREATH_LEAD: f64 = 0.02;

/// A controller's map from its 7-bit value to a level: an S-curve from
/// `low` to `high` (both over 127) whose steepness is `shape` and whose
/// half-way input is set by `mid`. With `s = 10^(2·shape)`,
/// `a = ln((1/mid − 1)^(1/s) + 1)`, `u = (value/127)/1.001` and
/// `w = u^(−a/ln mid)`:
/// `level = low + (high − low) / ((w/(1 − w))^(−s) + 1)`.
/// `mid = ½, shape = 0` is the straight line `low + (high − low)·u`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Curve {
    pub low: f64,
    pub high: f64,
    pub mid: f64,
    pub shape: f64,
    /// The level is rounded to a multiple of this after scaling by
    /// `scale`.
    pub scale: f64,
    pub step: f64,
}

impl Curve {
    /// The expression controller: 3..127 of 127, in steps of 0.001.
    pub const EXPRESSION: Curve = Curve { low: 3.0, high: 127.0, mid: 0.8, shape: 0.04, scale: 1.0, step: 0.001 };
    /// The vibrato controller: a line 1..110 of 127, scaled to a depth of
    /// 1.2 at full, in steps of 0.01.
    pub const VIBRATO: Curve = Curve { low: 1.0, high: 110.0, mid: 0.5, shape: 0.0, scale: 1.2, step: 0.01 };

    /// The level at a controller value 0..127.
    #[must_use]
    pub fn level(&self, value: u8) -> f64 {
        self.level_at(f64::from(value))
    }

    /// [`Self::level`] at a value between the 128 steps.
    #[must_use]
    pub fn level_at(&self, value: f64) -> f64 {
        let s = 10f64.powf(2.0 * self.shape);
        let a = ((1.0 / self.mid - 1.0).powf(1.0 / s) + 1.0).ln();
        let u = value.clamp(0.0, 127.0) / 127.0 / 1.001;
        let w = u.powf(-a / self.mid.ln());
        let rise = if w > 0.0 { 1.0 / ((w / (1.0 - w)).powf(-s) + 1.0) } else { 0.0 };
        let level = (self.low + (self.high - self.low) * rise) / 127.0;
        self.step * (self.scale * level / self.step + 0.5).floor()
    }
}

/// What a key does under the sustain pedal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PedalKeys {
    /// Every key down is a new bow on the held strings.
    BowChange,
    /// A tremolo by hand: every key up turns the bow over and the next
    /// key down turns it back.
    Tremolo,
}

/// What belongs to the instrument and the player's settings.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The lowest and highest note played.
    pub range: [u8; 2],
    /// Semitones added to every key before the range is checked.
    pub transpose: i8,
    /// What a key does under the sustain pedal.
    pub pedal_keys: PedalKeys,
    /// The MIDI channel, 1..16, whose keys are played; `None` plays every
    /// channel's. Controllers and the wheel are heard on any channel.
    pub channel: Option<u8>,
    pub attack: Attack,
    pub polyphony: Polyphony,
    /// Two keys within this many seconds are a chord, where the polyphony
    /// allows one; it is never longer than the slur gap.
    pub chord_window: f64,
    /// The second string's open note: two notes under it are no pair.
    pub pair_floor: u8,
    /// A key pressed within this many seconds of the last release is
    /// slurred.
    pub slur_gap: f64,
    /// The seconds the wheel takes to reach a new value, and the corner of
    /// the smoothing after it, in Hz.
    pub wheel_ramp: f64,
    pub wheel_corner: f64,
    pub expression: Curve,
    pub vibrato: Curve,
    pub breath: Option<Breath>,
}

/// A breath controller plays the notes: a held key sounds from 20 ms
/// after the expression has risen above 3.1 % until it is back at 0.9 %,
/// and again at the next breath. A note the breath starts takes its
/// attack from the expression, and a note slurred to takes its key
/// velocity as it is. The reference's own expression curve rests at 2.4 %, so
/// there a breath that has come never ends.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Breath {
    /// The attack of a note the breath starts, per unit of the
    /// expression (0..127) at that instant: 1..4.
    pub sensitivity: f32,
    /// The expression comes as a 14-bit controller pair
    /// ([`Player::expression_fine`]), and this is the threshold setting,
    /// 0.2..1: the breath's on and off levels are scaled by it and the
    /// expression is lowered by their distance.
    pub fine: Option<f32>,
}

impl Default for Breath {
    fn default() -> Self {
        Breath { sensitivity: 2.0, fine: None }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            range: [55, 101],
            transpose: 0,
            channel: None,
            pedal_keys: PedalKeys::BowChange,
            attack: Attack::Soft,
            polyphony: Polyphony::Mono,
            chord_window: 0.012,
            pair_floor: 62,
            slur_gap: 0.017_98,
            wheel_ramp: 0.025,
            wheel_corner: 30.0,
            expression: Curve::EXPRESSION,
            vibrato: Curve::VIBRATO,
            breath: None,
        }
    }
}

/// How a note joins the one before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stroke {
    /// A new stroke of the bow.
    Detached,
    /// The bow carries on from the note before.
    Slurred,
    /// Pressed in the same instant as a detached note: the left hand
    /// moves as in a slur, the bow starts as on a detached note.
    Together,
    /// A note of a double stop changes: the bow carries on, the left hand
    /// sets its fingers afresh.
    Restopped,
}

impl Stroke {
    /// The stroke of a start whose left hand sets its fingers afresh
    /// (`new_bow`) and whose bow carries on (`slurred`).
    fn of(new_bow: bool, slurred: bool) -> Self {
        match (new_bow, slurred) {
            (true, false) => Stroke::Detached,
            (false, true) => Stroke::Slurred,
            (false, false) => Stroke::Together,
            (true, true) => Stroke::Restopped,
        }
    }
}

/// How many notes sound at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Polyphony {
    /// One: a second key is slurred to.
    Mono,
    /// The two newest keys.
    Double,
    /// The first key pressed and the newest, on this string and the next
    /// one up.
    Hold(usize),
    /// One, unless two keys come inside the chord window: then the oldest
    /// key and the newest.
    Auto,
}

/// A note the player starts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteStart {
    /// The newest key: the bow takes its accent from it.
    pub note: u8,
    /// The notes the left hand stops: one, or the two of a double stop in
    /// either order.
    pub stops: (u8, Option<u8>),
    /// The strings they are to take.
    pub fingers: Fingers,
    /// The key velocity, 1..127.
    pub velocity: f32,
    pub stroke: Stroke,
    /// A breath is under way: the velocity is the attack as it stands.
    pub blown: bool,
}

/// What sets a note's attack: its key velocity `v` (1..127), the
/// expression `e` (0..127) at its start, or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Attack {
    /// `1 + 0.0078·v²`.
    Soft,
    /// `1 + 0.99·v`.
    Hard,
    /// `2 + 0.96·⌊e⌋`.
    Expression,
    /// `1 + 0.495·(e + 0.0078·v²)`.
    Mix,
}

impl NoteStart {
    /// The attack the bow controller takes, about 1..127, with the
    /// expression at `expression`.
    #[must_use]
    pub fn attack(&self, control: Attack, expression: f32) -> f32 {
        if self.blown {
            return self.velocity;
        }
        let soft = 0.0078 * self.velocity * self.velocity;
        match control {
            Attack::Soft => 1.0 + soft,
            Attack::Hard => 1.0 + 0.99 * self.velocity,
            Attack::Expression => 2.0 + 0.96 * expression.floor(),
            Attack::Mix => 1.0 + 0.495 * (expression + soft),
        }
    }
}

/// What the player asks for in one tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub start: Option<NoteStart>,
    /// The sustain pedal holds the note after its key, and keeps the bow
    /// on the string.
    pub latched: bool,
    pub bow_stays: bool,
    /// A key is down.
    pub key_held: bool,
    /// The bow controller's speed input, 0..127.
    pub speed: f32,
    /// The vibrato depth, 0..1.2.
    pub vibrato: f32,
    /// The pitch wheel, −1..1, smoothed.
    pub bend: f32,
    /// The bow's sense as the hand turns it: 1, or −1.04..−0.9 turned
    /// over. It scales the bow's velocity.
    pub turn: f32,
}

/// A controller value on its way to the model: the model takes the last
/// one sent every [`CONTROLLER_TICKS`] ticks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Sent {
    waiting: Option<f64>,
    level: f64,
}

impl Sent {
    fn hand_over(&mut self) {
        if let Some(level) = self.waiting.take() {
            self.level = level;
        }
    }
}

/// The pitch wheel: a straight ramp to each new value, then a one-pole
/// low-pass updated every [`HAND_TICKS`] ticks.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Wheel {
    target: f64,
    value: f64,
    step: f64,
    ticks_left: u32,
    ramp_ticks: u32,
    smoothed: f64,
    pole: f64,
}

impl Wheel {
    fn new(settings: &Settings) -> Self {
        Wheel {
            target: 0.0,
            value: 0.0,
            step: 0.0,
            ticks_left: 0,
            // The reference truncates the ramp to whole ticks.
            ramp_ticks: ((settings.wheel_ramp * MODEL_RATE).floor() as u32).max(1),
            smoothed: 0.0,
            pole: (-TAU * settings.wheel_corner * HAND_TICKS as f64 / MODEL_RATE).exp(),
        }
    }

    fn set(&mut self, target: f64) {
        self.target = target;
        self.step = (target - self.value) / f64::from(self.ramp_ticks);
        self.ticks_left = self.ramp_ticks;
    }

    fn tick(&mut self, smooth: bool) {
        if self.ticks_left > 0 {
            self.ticks_left -= 1;
            self.value = if self.ticks_left == 0 { self.target } else { self.value + self.step };
        }
        if smooth {
            self.smoothed = self.value - (self.value - self.smoothed) * self.pole;
        }
    }
}

/// The player: the keys held, the controllers and the wheel.
#[derive(Clone, Debug)]
pub struct Player {
    settings: Settings,
    tick: u64,
    /// A key is down; the note has started (in the modes with a chord
    /// window, a window after the key).
    held: bool,
    started: bool,
    /// The newest note and the one before; the second note of a pair and
    /// the one before.
    newest: Option<u8>,
    newest_before: Option<u8>,
    second: Option<u8>,
    second_before: Option<u8>,
    /// The notes the pedal holds on to.
    pedal_notes: (Option<u8>, Option<u8>),
    /// Two notes sound.
    paired: bool,
    /// The keys held below the newest, the newest first.
    waiting: Vec<u8>,
    /// The note started last.
    last_started: Option<u8>,
    velocity: f32,
    /// The ticks of the newest note's release (if it was released), of
    /// the last detached start and of Auto's last return to one note.
    released: Option<u64>,
    detached: u64,
    alone_since: Option<u64>,
    /// The start asked for: whether it is due, sets the fingers afresh and
    /// carries the bow on.
    start_due: bool,
    new_bow: bool,
    slurred: bool,
    /// The lower note the left hand holds.
    stopped_low: Option<u8>,
    /// The pedal, its state a tick ago and what it holds.
    sustain: bool,
    sustain_before: bool,
    latched: bool,
    bow_stays: bool,
    /// The bow has its note: from a start until the note is over.
    bowing: bool,
    expression: Sent,
    vibrato: Sent,
    /// The vibrato depth the left hand has read.
    vibrato_read: f64,
    wheel: Wheel,
    /// The breath is up, and the ticks it has lasted (counted as far as
    /// the lead a note waits for).
    blowing: bool,
    blown_ticks: u32,
    /// The bow's sense as the hand has turned it, and the dice for how far
    /// over.
    turn: f32,
    random: Xorshift128,
    /// Every note to come gets a new bow.
    bow_each: bool,
}

impl Player {
    /// A player with no key down, the expression at 0 and the wheel centred.
    #[must_use]
    pub fn new(settings: Settings) -> Self {
        Player {
            settings,
            tick: 0,
            held: false,
            started: false,
            newest: None,
            newest_before: None,
            second: None,
            second_before: None,
            pedal_notes: (None, None),
            paired: matches!(settings.polyphony, Polyphony::Double | Polyphony::Hold(_)),
            waiting: Vec::with_capacity(WAITING_KEYS + 1),
            last_started: None,
            velocity: 0.0,
            released: None,
            detached: 0,
            alone_since: None,
            start_due: false,
            new_bow: false,
            slurred: false,
            stopped_low: None,
            sustain: false,
            sustain_before: false,
            latched: false,
            bow_stays: false,
            bowing: false,
            expression: Sent::default(),
            vibrato: Sent::default(),
            vibrato_read: 0.0,
            wheel: Wheel::new(&settings),
            blowing: false,
            blown_ticks: 0,
            turn: 1.0,
            random: Xorshift128::seeded(1),
            bow_each: false,
        }
    }

    /// Changes the settings; the keys, the controllers and the wheel stay
    /// where they are.
    pub fn set_settings(&mut self, settings: Settings) {
        let Wheel { ramp_ticks, pole, .. } = Wheel::new(&settings);
        self.wheel = Wheel { ramp_ticks, pole, ..self.wheel };
        if settings.polyphony != self.settings.polyphony {
            self.paired = matches!(settings.polyphony, Polyphony::Double | Polyphony::Hold(_));
        }
        self.settings = settings;
    }

    /// Ticks since `then`, and the chord window and the slur gap in ticks.
    fn since(&self, then: u64) -> f64 {
        (self.tick - then) as f64
    }

    fn window(&self) -> f64 {
        self.settings.chord_window * MODEL_RATE
    }

    fn slur_gap(&self) -> f64 {
        self.settings.slur_gap * MODEL_RATE
    }

    /// The key that joins the newest in a pair: the newest one waiting in
    /// Double, the oldest otherwise.
    fn partner(&self) -> Option<u8> {
        match self.settings.polyphony {
            Polyphony::Double => self.waiting.first().copied(),
            _ => self.waiting.last().copied(),
        }
    }

    /// A key goes down. Notes outside the instrument's range are not
    /// played.
    pub fn note_on(&mut self, note: u8, velocity: u8) {
        let [lowest, highest] = self.settings.range;
        let Some(note) = self.transposed(note).filter(|note| (lowest..=highest).contains(note)) else {
            return;
        };
        if self.sustain && self.settings.pedal_keys == PedalKeys::Tremolo {
            self.turn_bow(false);
        }
        let polyphony = self.settings.polyphony;
        if let Some(newest) = self.newest.filter(|newest| self.held && !self.waiting.contains(newest)) {
            self.waiting.insert(0, newest);
            self.waiting.truncate(WAITING_KEYS);
        }
        let joins = self.held || self.released.is_some_and(|at| self.since(at) <= self.slur_gap());
        match (joins, polyphony) {
            (true, Polyphony::Mono) => {
                self.slurred = self.detached != self.tick;
                self.set_second(None);
                self.pedal_notes.1 = None;
                self.paired = false;
            }
            (true, _) => {
                let was_paired = self.paired;
                if was_paired {
                    self.slurred = true;
                    if !self.waiting.is_empty() {
                        let partner = if polyphony == Polyphony::Double { self.newest } else { self.partner() };
                        self.set_second(partner);
                        self.pedal_notes.1 = partner;
                    }
                }
                let mut may_pair = true;
                if self.window().min(self.slur_gap()) <= self.since(self.detached) {
                    // A key after the window.
                    if polyphony == Polyphony::Auto && !was_paired {
                        self.slurred = true;
                        let again = self.window() + PAIR_AGAIN * MODEL_RATE;
                        if self.alone_since.is_none_or(|at| again <= self.since(at)) {
                            self.set_second(None);
                            self.pedal_notes.1 = None;
                            may_pair = false;
                        } else {
                            self.paired = true;
                            if let Some(partner) = self.partner() {
                                self.set_second(Some(partner));
                                self.pedal_notes.1 = Some(partner);
                            }
                        }
                    } else if !was_paired {
                        may_pair = false;
                    }
                } else {
                    // A key inside the window: a chord with the key before.
                    self.new_bow = true;
                    self.slurred = false;
                    self.set_second(self.newest);
                    self.pedal_notes.1 = self.newest;
                    self.paired = true;
                }
                // Two notes under the second string are no pair.
                let floor = self.settings.pair_floor;
                if may_pair && self.stopped_low.is_some_and(|low| low < floor) && note < floor {
                    self.waiting.retain(|&key| key != note);
                    self.set_second(None);
                    if polyphony == Polyphony::Auto {
                        self.paired = false;
                    }
                }
            }
            (false, _) => {
                self.slurred = false;
                self.detached = self.tick;
                self.paired = matches!(polyphony, Polyphony::Double | Polyphony::Hold(_));
                match polyphony {
                    Polyphony::Mono => self.new_bow = true,
                    Polyphony::Double | Polyphony::Hold(_) => {
                        self.set_second(None);
                        self.pedal_notes.1 = None;
                    }
                    Polyphony::Auto => {}
                }
            }
        }
        self.held = true;
        // The key that already sounds, struck again, is not restarted.
        if self.waiting.first() == Some(&note) {
            return;
        }
        self.begin(note, f32::from(velocity));
        self.new_bow |= self.bow_each;
    }

    /// A key goes up. Lifting the newest key returns to the last key still
    /// held, if there is one.
    pub fn note_off(&mut self, note: u8) {
        let [lowest, highest] = self.settings.range;
        let Some(note) = self.transposed(note).filter(|note| (lowest..=highest).contains(note)) else {
            return;
        };
        if self.sustain && self.settings.pedal_keys == PedalKeys::Tremolo {
            self.turn_bow(true);
        }
        let polyphony = self.settings.polyphony;
        if self.waiting.is_empty() {
            self.held = false;
            self.started = false;
        }
        if self.waiting.first() != Some(&note) && self.newest == Some(note) {
            self.released = Some(self.tick);
        }
        if self.newest == Some(note) {
            let below = self.pop();
            if let Some(below) = below.filter(|&below| below != note) {
                self.begin(below, RETURN_VELOCITY);
                self.new_bow |= self.bow_each;
            }
            if self.paired {
                match self.partner() {
                    Some(partner) => {
                        self.set_second(Some(partner));
                        self.pedal_notes.1 = Some(partner);
                    }
                    None => {
                        self.pedal_notes = (self.newest_before, self.second);
                        self.set_second(None);
                    }
                }
            } else {
                self.set_second(None);
                self.pedal_notes.1 = None;
            }
        } else {
            self.waiting.retain(|&key| key != note);
            if self.paired {
                if polyphony == Polyphony::Auto {
                    self.slurred = true;
                }
                // The pair is set again unless its second note stays.
                let partner = self.partner();
                self.start_due = partner != self.second || self.waiting.is_empty();
                self.pedal_notes.1 = partner.or(self.second);
                self.set_second(partner);
            } else {
                self.set_second(None);
                self.pedal_notes.1 = None;
            }
        }
        if polyphony != Polyphony::Mono && self.paired && self.waiting.is_empty() {
            if polyphony == Polyphony::Auto && !self.sustain {
                self.paired = false;
                self.alone_since = Some(self.tick);
            }
            self.slurred = true;
        }
    }

    /// Turns the bow over by hand (the reference's bow sign, `−1.04 + 0.14·u` with
    /// `u` uniform in 0..1), or back.
    pub fn turn_bow(&mut self, over: bool) {
        self.turn = if over { -1.04 + 0.14 * self.random.fraction() } else { 1.0 };
    }

    /// A new bow on the held note by hand, attacked as a key of
    /// `velocity` would be.
    pub fn change_bow(&mut self, velocity: u8) {
        if self.held {
            self.start_due = true;
            self.new_bow = true;
            self.slurred = false;
            self.velocity = f32::from(velocity);
        }
    }

    /// The sustain pedal (CC 64, down from 64 up).
    pub fn sustain(&mut self, down: bool) {
        self.sustain = down;
    }

    fn set_second(&mut self, second: Option<u8>) {
        self.second_before = self.second;
        self.second = second;
    }

    /// The newest waiting key, taken off the stack; a second one goes
    /// with it when it is the note started last.
    fn pop(&mut self) -> Option<u8> {
        if self.waiting.is_empty() {
            return None;
        }
        let below = self.waiting.remove(0);
        if Some(below) == self.last_started && !self.waiting.is_empty() {
            self.waiting.remove(0);
        }
        Some(below)
    }

    /// Whether keys on MIDI channel `channel`, 1..16, are played.
    #[must_use]
    pub fn hears(&self, channel: u8) -> bool {
        self.settings.channel.is_none_or(|own| own == channel)
    }

    /// The note key `key` plays, if it is a MIDI note at all.
    fn transposed(&self, key: u8) -> Option<u8> {
        key.checked_add_signed(self.settings.transpose).filter(|&note| note < 128)
    }

    /// `note` becomes the newest note and asks for a start, unless a
    /// chord window is still open.
    fn begin(&mut self, note: u8, velocity: f32) {
        let waits = self.settings.polyphony != Polyphony::Mono && self.since(self.detached) < self.window();
        self.start_due = !waits;
        self.newest_before = self.newest;
        self.newest = Some(note);
        self.pedal_notes.0 = Some(note);
        self.last_started = Some(note);
        self.velocity = velocity;
    }

    /// The start that is due: the notes the left hand stops and how.
    fn start(&mut self) -> Option<NoteStart> {
        let note = self.newest?;
        let polyphony = self.settings.polyphony;
        let pair = if self.sustain { self.pedal_notes } else { (self.newest, self.second) };
        let pair = (pair.0.unwrap_or(note), pair.1);
        let mut new_bow = self.new_bow;
        let (stops, fingers) = match (polyphony, self.paired) {
            (Polyphony::Hold(string), _) => (pair, Fingers::Pair(string)),
            (Polyphony::Double | Polyphony::Auto, true) => {
                // In Double every change sets the fingers afresh.
                new_bow |= polyphony == Polyphony::Double;
                (pair, if self.slurred { Fingers::Keep } else { Fingers::Free })
            }
            _ => ((note, None), Fingers::Free),
        };
        self.stopped_low = Some(stops.1.map_or(stops.0, |second| second.min(stops.0)));
        Some(NoteStart {
            note,
            stops,
            fingers,
            velocity: self.velocity,
            stroke: Stroke::of(new_bow, self.slurred),
            blown: self.blowing,
        })
    }

    /// One tick of the breath: whether it is up, and the bow of a held
    /// key with it. The expression counts as the controller sent it last.
    fn breathe(&mut self, breath: Breath) {
        let expression = self.expression.waiting.unwrap_or(self.expression.level);
        let level = expression / 127.0;
        let lead = (BREATH_LEAD * MODEL_RATE) as u32;
        let scale = f64::from(breath.fine.unwrap_or(1.0));
        if !self.blowing && level >= scale * BREATH_ON {
            self.blowing = true;
        }
        if self.blowing && level <= scale * BREATH_OFF {
            self.blowing = false;
            self.blown_ticks = 0;
        }
        if self.blowing && self.blown_ticks <= lead {
            self.blown_ticks += 1;
        }
        if !self.held {
            return;
        }
        if self.started {
            self.started = self.blowing;
        } else if self.blowing && self.blown_ticks >= lead {
            self.started = true;
            self.start_due = true;
            self.new_bow |= !self.slurred;
            self.velocity = (expression as f32 * breath.sensitivity).clamp(1.0, 127.0);
            if self.settings.polyphony == Polyphony::Mono {
                self.paired = false;
            }
        }
    }

    /// The expression controller (CC 11), 0..127.
    pub fn expression(&mut self, value: u8) {
        self.expression.waiting = Some(127.0 * self.settings.expression.level(value));
    }

    /// The expression as a 14-bit pair, `coarse + fine/127`. Under a
    /// breath that reads it finely it is first lowered by the distance of
    /// the breath's on and off levels.
    pub fn expression_fine(&mut self, coarse: u8, fine: u8) {
        let value = f64::from(coarse.min(127)) + f64::from(fine.min(127)) / 127.0;
        let lowered = match self.settings.breath.and_then(|breath| breath.fine) {
            Some(scale) => (value - f64::from(scale) * (BREATH_ON - BREATH_OFF) * 127.0).max(0.0),
            None => value,
        };
        self.expression.waiting = Some(127.0 * self.settings.expression.level_at(lowered));
    }

    /// Marks the notes to come for a new bow each (the reference's Next Note key),
    /// or lifts the mark.
    pub fn bow_each_note(&mut self, each: bool) {
        self.bow_each = each;
    }

    /// Every note off and the controllers at rest: no key or pedal down,
    /// the expression at the middle of its range, no vibrato, the wheel
    /// centred. A turned bow stays turned.
    pub fn panic(&mut self) {
        self.release_all();
        self.newest = None;
        self.second = None;
        self.sustain = false;
        self.latched = false;
        self.bow_stays = false;
        self.expression.waiting = Some(127.0 * self.settings.expression.level_at(63.5));
        self.vibrato.waiting = Some(self.settings.vibrato.level(0));
        self.wheel.set(0.0);
    }

    /// The vibrato depth controller (CC 1), 0..127.
    pub fn vibrato(&mut self, value: u8) {
        self.vibrato.waiting = Some(self.settings.vibrato.level(value));
    }

    /// The pitch wheel, −1..1.
    pub fn bend(&mut self, value: f32) {
        self.wheel.set(f64::from(value.clamp(-1.0, 1.0)));
    }

    /// Every key up, as after an all-notes-off.
    pub fn release_all(&mut self) {
        self.waiting.clear();
        if self.held {
            self.released = Some(self.tick);
        }
        self.held = false;
        self.started = false;
    }

    /// One tick: what the keys and controllers sent since the last one
    /// ask for.
    pub fn tick(&mut self) -> Frame {
        if self.tick.is_multiple_of(CONTROLLER_TICKS) {
            self.expression.hand_over();
            self.vibrato.hand_over();
        }
        let hand_reads = self.tick % HAND_TICKS == HAND_FIRST;
        self.wheel.tick(hand_reads);
        if hand_reads {
            self.vibrato_read = self.vibrato.level;
        }

        // The note starts: with the breath, at once, or once the chord
        // window has closed.
        if let Some(breath) = self.settings.breath {
            self.breathe(breath);
        } else if !self.started && self.held {
            if self.settings.polyphony == Polyphony::Mono {
                self.started = true;
                self.paired = false;
            } else if self.window() <= self.since(self.detached) {
                self.started = true;
                self.start_due = true;
                self.new_bow |= !self.slurred;
            }
        }
        // The pedal latches the bow on while a note sounds, until it is up.
        if self.started && self.sustain {
            self.bow_stays = self.bowing;
            self.latched = true;
        }
        if self.sustain_before && !self.sustain {
            self.latched = false;
            self.bow_stays = false;
        }
        self.sustain_before = self.sustain;

        let start = if self.start_due { self.start() } else { None };
        self.start_due = false;
        self.new_bow = false;
        self.bowing = (self.bowing || start.is_some()) && self.started;
        if start.is_some_and(|start| matches!(start.stroke, Stroke::Detached | Stroke::Restopped)) {
            // A new stroke starts without vibrato and with the wheel
            // where it stands.
            self.vibrato_read = 0.0;
            self.wheel.smoothed = self.wheel.value;
        }
        self.tick += 1;
        Frame {
            start,
            latched: self.latched,
            bow_stays: self.bow_stays,
            key_held: self.started,
            speed: self.expression.level as f32,
            vibrato: self.vibrato_read as f32,
            bend: self.wheel.smoothed as f32,
            turn: self.turn,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_controller_curves_pass_through_the_references_values() {
        let speed = |value| 127.0 * Curve::EXPRESSION.level(value);
        for (value, level) in [(0, 3.048), (4, 3.81), (20, 11.557), (64, 54.61), (80, 74.803), (127, 127.0)] {
            assert!((speed(value) - level).abs() < 1e-3, "CC11 {value}: {} against {level}", speed(value));
        }
        for (value, depth) in [(0, 0.01), (32, 0.27), (64, 0.53), (96, 0.79), (127, 1.04)] {
            let ours = Curve::VIBRATO.level(value);
            assert!((ours - depth).abs() < 1e-9, "CC1 {value}: {ours} against {depth}");
        }
    }
}
