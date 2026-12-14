//! The violin as one instrument: the player, the left hand's note table,
//! the bow controller, the four string voices, the chain from the bridge
//! to the dry signal and the output stage, one tick per 44.1 kHz sample, in
//! the order the reference's process call `0x1a942c` and tick `0x169f0c` run them.
//!
//! Plucked or struck ([`Play::Plucked`]), every key plucks its string and
//! the bow controller rests: one note is held at a time, and a string
//! left for another rings on until no key is down. Of two keys pressed in
//! the same tick only the newer is plucked, as the reference's render shows.
//!
//! With no key down the instrument runs on while the output stage's
//! activity meter says the last host block still sounded
//! ([`Room::active`]); after that the strings, the bow and the chain stand
//! still until the next key, and only the speed input is followed.

use crate::bow::BowControl;
use crate::chain::{self, Chain, OpenString};
use crate::controller::{self, Controller, Gesture, STRINGS, StringModel, StringState, Trembling};
use crate::hand::Muting;
use crate::keys::{self, BowKey, Key, Page, Switch};
use crate::notes::{self, NoteTable};
use crate::parts::Slew;
use crate::player::{self, Frame, Player, Polyphony, Stroke};
use crate::pluck::{self, Crossing, Kind, Play, Strength, Strike};
use crate::room::{self, Room};
use crate::string::{FingerSide, Stop, StringControl, Touch};
use crate::voice::{Bowed, Voice};
use crate::{STEPS, STRING_RATE};
use serde::{Deserialize, Serialize};

/// The grid some slow values are read on, in ticks, and the tick of each
/// eight they are read in.
const GRID: u64 = 8;
const GRID_PHASE: u64 = 6;

/// How many lines the bow plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lines {
    /// One, and the string it leaves is damped as the muting says.
    Crossing,
    /// One, and the string it leaves rings on.
    Release,
    /// The two newest keys.
    Double,
    /// The first key and the newest, on the chosen pair of strings.
    Hold,
    /// One, or two keys pressed together.
    Auto,
}

/// What kind of controller plays the instrument.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Profile {
    /// A keyboard with its wheels and pedals.
    Standard,
    /// A controller that sends each note on a channel of its own with
    /// that note's pressure and bend: every channel's keys play, and the
    /// expression and the wheel are followed more slowly, as the reference follows
    /// them under MPE.
    Mpe,
}

/// The player's and the instrument's settings. The defaults are the reference
/// Violin's.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub player: player::Settings,
    pub notes: notes::Settings,
    pub controller: controller::Settings,
    pub chain: chain::Settings,
    pub room: room::Settings,
    pub play: Play,
    pub pluck: pluck::Settings,
    /// How many lines the bow plays, and the pair of strings two held
    /// notes go on (0 the lowest pair). They set the player's polyphony;
    /// the left hand damps a string it leaves only in
    /// [`Lines::Crossing`].
    pub lines: Lines,
    pub pair: usize,
    /// The tremolo: it sets the bow controller's.
    pub tremolo: Trembling,
    pub keys: keys::Settings,
    pub profile: Profile,
    /// The bow's distance from the bridge over the open string's length.
    pub bow_position: f64,
    /// How long the strings ring, 0..1.
    pub string_resonance: f64,
    /// A finger resting on every played string: natural harmonics.
    pub touch: Option<Touch>,
    /// The stickiness of the rosin, 0..1.
    pub rosin: f32,
    /// The loss filters' corner at pitch 0, in Hz.
    pub loss_base: f64,
    /// The gain of the bow hair's push and of the bow's output peak.
    pub hair: f32,
    pub peak: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            player: player::Settings::default(),
            notes: notes::Settings::default(),
            controller: controller::Settings::default(),
            chain: chain::Settings::default(),
            room: room::Settings::default(),
            play: Play::Bow,
            pluck: pluck::Settings::default(),
            lines: Lines::Crossing,
            pair: 1,
            tremolo: Trembling::default(),
            keys: keys::Settings::default(),
            profile: Profile::Standard,
            bow_position: 0.11,
            string_resonance: 0.5,
            touch: None,
            rosin: 0.5,
            loss_base: 1240.0,
            hair: 0.13,
            peak: 0.558,
        }
    }
}

impl Settings {
    /// How well string `number` keeps its energy at the setting `s`, 0..1:
    /// with the lowest string's open note `n`,
    /// `base + 0.03·(2s − s²) + 0.00024·n + 0.0022·number`, inside
    /// 0.85..0.998.
    fn ring(&self, base: f64, s: f64, number: usize) -> f64 {
        let lowest = f64::from(self.notes.open[0]);
        (base + 0.03 * (2.0 * s - s * s) + 0.000_24 * lowest + 0.0022 * number as f64).clamp(0.85, 0.998)
    }

    /// One string plays every note.
    fn single(&self) -> bool {
        self.controller.string_model == StringModel::Single
    }

    /// The string whose ring a played string `number` has: its own, or
    /// the third string's for the single string.
    fn rings_as(&self, number: usize) -> usize {
        if self.single() { 2 } else { number }
    }

    /// Twice the finger end's reflection gain on string `number`.
    fn resonance(&self, number: usize) -> f64 {
        self.ring(0.947, self.string_resonance, self.rings_as(number))
    }

    /// [`Self::resonance`] of a plucked string: a little higher while a
    /// key is `held`, and 0.09 lower once none is.
    fn plucked_resonance(&self, number: usize, held: bool) -> f64 {
        self.ring(if held { 0.952 } else { 0.862 }, self.string_resonance, self.rings_as(number))
    }

    /// The corner of string `number`'s loss filters at `frequency`.
    fn loss_corner(&self, number: usize, frequency: f64, contact: f32, stop: Stop) -> f64 {
        if self.single() {
            StringControl::single_loss_corner(frequency, self.loss_base, contact)
        } else {
            StringControl::loss_corner(number, frequency, self.loss_base, contact, stop)
        }
    }

    /// The player's settings as the way of playing has them: plucked
    /// strings hold one note at a time.
    fn played(&self) -> player::Settings {
        let polyphony = match (self.play, self.lines) {
            (Play::Plucked(_), _) | (Play::Bow, Lines::Crossing | Lines::Release) => Polyphony::Mono,
            (Play::Bow, Lines::Double) => Polyphony::Double,
            (Play::Bow, Lines::Hold) => Polyphony::Hold(self.pair),
            (Play::Bow, Lines::Auto) => Polyphony::Auto,
        };
        // The lowest note and the pair's floor follow the strings' tuning.
        let [lowest, second, ..] = self.notes.open;
        let player = player::Settings {
            polyphony,
            range: [lowest as u8, self.player.range[1]],
            pair_floor: second as u8,
            ..self.player
        };
        match self.profile {
            Profile::Standard => player,
            Profile::Mpe => player::Settings { channel: None, wheel_corner: 21.0, ..player },
        }
    }

    /// The bow controller's settings with the tremolo chosen, and the
    /// profile's smoothing of the speed.
    fn bowed(&self) -> controller::Settings {
        let smoothing = match self.profile {
            Profile::Standard => self.controller.smoothing,
            Profile::Mpe => [6.3, 10.5],
        };
        controller::Settings { tremolo: self.tremolo.tremolo(), smoothing, ..self.controller }
    }

    /// The left hand's settings as the string model and the way of
    /// playing have them.
    fn fingered(&self) -> notes::Settings {
        let notes = notes::Settings {
            single: self.single().then(|| self.notes.single.unwrap_or_default()),
            transpose: i32::from(self.player.transpose),
            muting: if self.lines == Lines::Crossing { self.notes.muting } else { Muting::Off },
            ..self.notes
        };
        match self.play {
            Play::Bow => notes,
            Play::Plucked(_) => notes.plucked(),
        }
    }

    /// The chain's settings as the string model has them.
    fn chained(&self) -> chain::Settings {
        chain::Settings { single: self.single(), ..self.chain }
    }

    /// Where a pluck meets the string: 0.07 further from the bridge than
    /// the bow.
    fn pluck_position(&self) -> f64 {
        self.bow_position + 0.07
    }

    /// String `number` as it rings along while another is played: one
    /// trip keeps `0.58·r + 0.4` of the wave, and its low-pass sits 1.5 kHz
    /// above the open string's loss corner at its third harmonic, inside
    /// 2.5..19 kHz.
    fn open_string(&self, number: usize) -> OpenString {
        let period = self.fingered().open_period(number);
        let ring = self.ring(0.93, f64::from(self.chain.open_strings), number);
        let loss = self.loss_corner(number, 3.0 / period, 0.0, Stop::Open);
        OpenString { period, feedback: (0.58 * ring + 0.4) as f32, corner: (loss + 1500.0).clamp(2500.0, 19_000.0) }
    }

    /// The four open strings as they ring along, lowest first.
    #[must_use]
    pub fn open_strings(&self) -> [OpenString; STRINGS] {
        std::array::from_fn(|i| self.open_string(i))
    }
}

/// The bow's level on the output: a bow slower than 0.04 gives a tenth,
/// one faster than 0.4 all of it.
fn bow_level(speed: f32) -> f32 {
    let speed = speed.abs();
    if speed < 0.04 { 0.1 } else { 2.5 * speed.min(0.4) }
}

/// The keys kept track of as down at once.
const KEYS_DOWN: usize = 32;

/// The whole instrument, played through its [`Player`].
#[derive(Clone, Debug)]
pub struct Violin {
    settings: Settings,
    player: Player,
    table: NoteTable,
    controller: Controller,
    voices: [Voice; STRINGS],
    chain: Chain,
    room: Room,
    ran: bool,
    /// The last start was a slur: a change of string during it is a
    /// hand-over, not a new stroke.
    slurring: bool,
    /// Ticks so far, and what is read every eighth of them (the reference's
    /// process loop writes them on its grid of 8 samples): whether a key
    /// or the pedal holds the strings, and each string's resonance.
    ticks: u64,
    held: bool,
    resonance: [f64; STRINGS],
    /// What the key switches have set for the next note on.
    waiting: Vec<Switch>,
    /// Each MIDI channel's wheel, −1..1, the keys that are down with
    /// their channels, oldest first, and the channel that plays: the
    /// newest of those keys', or the last one's once all are up.
    wheels: [f32; 16],
    down: Vec<(u8, u8)>,
    channel: u8,
    /// The page key is down.
    page_held: bool,
    /// The micro-tuning keys have been switched off once: switching them
    /// on again clears the twelve switches.
    micro_let_go: bool,
    /// The last pluck's strength, falling 200 a second.
    struck: Slew,
    fed: chain::Input,
}

impl Violin {
    /// `seed` starts the random wander of the bow, the fingers and the
    /// strings.
    #[must_use]
    pub fn new(settings: Settings, seed: u32) -> Self {
        let mut violin = Violin {
            settings,
            player: Player::new(settings.played()),
            table: NoteTable::new(settings.fingered(), seed),
            controller: Controller::new(settings.bowed(), seed.wrapping_add(1)),
            voices: std::array::from_fn(|i| Voice::new(seed.wrapping_add(2 + 2 * i as u32))),
            chain: Chain::new(settings.chained(), settings.open_strings(), seed.wrapping_add(10)),
            room: Room::new(settings.room),
            ran: false,
            slurring: false,
            ticks: 0,
            held: false,
            resonance: std::array::from_fn(|number| settings.resonance(number)),
            waiting: Vec::new(),
            wheels: [0.0; 16],
            down: Vec::with_capacity(KEYS_DOWN),
            channel: 1,
            page_held: false,
            micro_let_go: false,
            struck: Slew::new(0.0, f64::INFINITY, 200.0, controller::MODEL_RATE),
            fed: chain::Input {
                bridge: [0.0; STEPS],
                bowing: controller::Bowing::default(),
                level: 0.0,
                string: 0,
                period: 0.0,
                slip_period: 0.0,
                bow_to_bridge: 0.0,
                plucked: None,
            },
        };
        violin.set_finger_sides();
        violin
    }

    /// Gives the strings the finger side the legato setting asks for.
    fn set_finger_sides(&mut self) {
        let side = match self.settings.notes.legato {
            notes::Legato::Off => FingerSide::One,
            notes::Legato::FromFourth | notes::Legato::FromFifth => FingerSide::Three,
        };
        for voice in &mut self.voices {
            voice.set_finger_side(side);
        }
    }

    /// Changes the settings. Everything carries on; the parts of the chain
    /// after the strings that a changed setting builds (the body, the
    /// saturator, the equaliser, the harmonic peaks, the open strings)
    /// start again from silence, so change those between notes.
    pub fn set_settings(&mut self, mut settings: Settings) {
        // The micro-tuning keys, switched on again after they were
        // switched off, start from twelve switches off.
        match (self.settings.keys.micro, settings.keys.micro) {
            (true, false) => self.micro_let_go = true,
            (false, true) if std::mem::take(&mut self.micro_let_go) && settings.keys.micro_reset => {
                settings.notes.micro.on = [false; 12];
            }
            _ => {}
        }
        self.player.set_settings(settings.played());
        self.table.set_settings(settings.fingered());
        self.controller.set_settings(settings.bowed());
        let open = settings.open_strings();
        self.chain.set_settings(settings.chained(), (open != self.settings.open_strings()).then_some(open));
        self.room.set_settings(settings.room);
        self.settings = settings;
        self.set_finger_sides();
    }

    /// The settings in use.
    #[must_use]
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Whether the controllers MIDI channel `channel` (1..16) sends are
    /// heard. Under MPE only the first channel's and the playing key's are
    /// (the reference, measured on single notes and slurs across channels);
    /// one that is not heard is not kept for later.
    #[must_use]
    pub fn hears(&self, channel: u8) -> bool {
        match self.settings.profile {
            Profile::Standard => true,
            Profile::Mpe => channel == 1 || channel == self.channel,
        }
    }

    /// The pitch wheel of MIDI channel `channel` (1..16), −1..1. Under MPE
    /// each channel keeps its own, and the playing key's channel bends the
    /// note; the first channel's does not bend the others' keys.
    pub fn bend(&mut self, channel: u8, value: f32) {
        let Some(wheel) = usize::from(channel).checked_sub(1).and_then(|at| self.wheels.get_mut(at)) else {
            return;
        };
        *wheel = value;
        if self.settings.profile == Profile::Standard || channel == self.channel {
            self.player.bend(value);
        }
    }

    /// The key that plays is now one of `channel`: under MPE its wheel
    /// takes over.
    fn turn_to(&mut self, channel: u8) {
        self.channel = channel;
        if self.settings.profile == Profile::Mpe {
            self.player.bend(self.wheels[usize::from(channel.clamp(1, 16)) - 1]);
        }
    }

    /// The controllers and the pedal; keys go through [`Self::key_down`]
    /// and [`Self::key_up`], the wheel through [`Self::bend`].
    pub fn player(&mut self) -> &mut Player {
        &mut self.player
    }

    /// A key goes down on MIDI channel `channel` (1..16): a key switch
    /// switches, any other key is played if its channel is heard. What
    /// the key switches set for the next note comes into force first.
    pub fn key_down(&mut self, channel: u8, key: u8, velocity: u8) {
        if let Some(place) = self.settings.keys.place(channel, key) {
            self.switch(place, Some(velocity));
        } else if self.player.hears(channel) {
            if !self.waiting.is_empty() {
                let mut settings = self.settings;
                for switch in self.waiting.drain(..) {
                    switch.set(&mut settings);
                }
                self.set_settings(settings);
            }
            if self.down.len() < KEYS_DOWN {
                self.down.push((channel, key));
            }
            self.turn_to(channel);
            self.player.note_on(key, velocity);
        }
    }

    /// A key goes up on MIDI channel `channel`.
    pub fn key_up(&mut self, channel: u8, key: u8) {
        if let Some(place) = self.settings.keys.place(channel, key) {
            self.switch(place, None);
        } else if self.player.hears(channel) {
            self.down.retain(|&held| held != (channel, key));
            if let Some(&(newest, _)) = self.down.last() {
                self.turn_to(newest);
            }
            self.player.note_off(key);
        }
    }

    /// Every note off and the controllers at rest (the reference's panic).
    pub fn panic(&mut self) {
        self.player.panic();
    }

    /// The key switch at `place` goes down at a velocity, or up.
    fn switch(&mut self, place: usize, down: Option<u8>) {
        let keys = self.settings.keys;
        let mut settings = self.settings;
        if keys.micro {
            // The twelve keys switch the pitch classes' tuning.
            if down.is_some() {
                settings.notes.micro.on[place] ^= true;
            }
        } else {
            let page = if self.page_held { Page::Second } else { keys.page };
            match (keys.key(place, down.unwrap_or(0), page), down) {
                (Some(Key::Next(switch)), Some(_)) => {
                    // The last press of a setting wins.
                    self.waiting.retain(|waiting| std::mem::discriminant(waiting) != std::mem::discriminant(&switch));
                    self.waiting.push(switch);
                }
                (Some(Key::Held(held, _)), Some(_)) => held.set(&mut settings),
                (Some(Key::Held(_, let_go)), None) => let_go.set(&mut settings),
                (Some(Key::Bow), _) => match (keys.bow, down) {
                    (BowKey::Tremolo, _) => self.player.turn_bow(down.is_some()),
                    (BowKey::Change, Some(velocity)) => self.player.change_bow(velocity),
                    (BowKey::Change, None) => {}
                    (BowKey::NextNote, _) => self.player.bow_each_note(down.is_some()),
                },
                (Some(Key::Page), _) => self.page_held = down.is_some(),
                // The page key's release is heard from the second page.
                (None, None) if place == 11 => self.page_held = false,
                (Some(Key::Next(_)), None) | (None, _) => {}
            }
        }
        if settings != self.settings {
            self.set_settings(settings);
        }
    }

    /// Whether the instrument ran in the last tick: a key was down or
    /// the activity meter had not let go yet.
    #[must_use]
    pub fn sounding(&self) -> bool {
        self.ran
    }

    /// What the chain was fed in the last tick: the strings' sum at the
    /// bridge and the state of the note and the bow.
    #[must_use]
    pub fn fed(&self) -> &chain::Input {
        &self.fed
    }

    /// One tick: the left and right output samples.
    pub fn tick(&mut self) -> [f32; 2] {
        let frame = self.player.tick();
        let plucked = match self.settings.play {
            Play::Bow => None,
            Play::Plucked(kind) => Some(kind),
        };
        if let Some(start) = frame.start {
            match plucked {
                None => self.start(start, &frame),
                Some(kind) => {
                    self.pluck(kind, start, &frame);
                }
            }
        }
        // The instrument runs while a key is down or its output of the
        // last host block was above the activity meter's threshold; else
        // the strings and the chain stand still.
        let runs = frame.key_held || frame.latched || self.room.active();
        self.ran = runs;
        if self.ticks % GRID == GRID_PHASE {
            self.read_slowly(&frame, plucked.is_some());
        }
        self.ticks += 1;
        if !runs || plucked.is_some() {
            self.controller.rest(frame.speed);
        }
        if !runs {
            return self.room.rest();
        }
        let bridge = match plucked {
            None => {
                self.control(&frame);
                self.bow_strings()
            }
            Some(_) => {
                self.finger(&frame);
                self.ring_strings()
            }
        };
        let number = self.table.string();
        let held = &self.table.strings()[number];
        let strength = self.struck.next(0.0) as f32;
        self.fed = match plucked {
            None => chain::Input {
                bridge,
                bowing: self.controller.bowing(),
                level: bow_level(0.024 * self.controller.velocity()),
                string: number,
                period: held.period,
                slip_period: self.voices[number].slip_period(),
                bow_to_bridge: held.bow_position * self.table.settings().open_period(number),
                plucked: None,
            },
            // No bow: its level is full and nothing of it is read.
            Some(kind) => chain::Input {
                bridge,
                bowing: controller::Bowing::default(),
                level: 1.0,
                string: number,
                period: held.period,
                slip_period: 0.0,
                bow_to_bridge: 0.0,
                plucked: Some(chain::Plucked {
                    kind,
                    noise: self.voices.iter().map(Voice::pluck_noise).sum(),
                    strength,
                }),
            },
        };
        let dry = self.chain.tick(&self.fed);
        self.room.tick(dry)
    }

    /// The expression a note starts with: the Bipolar gesture's is the
    /// input's distance from its middle.
    fn expression(&self, speed: f32) -> f32 {
        match self.settings.controller.gesture {
            Gesture::Bipolar => 2.0 * (speed - 64.0).abs(),
            Gesture::Expression | Gesture::Bowing => speed,
        }
    }

    fn start(&mut self, start: player::NoteStart, frame: &Frame) {
        let (note, speed) = (i32::from(start.note), frame.speed);
        self.slurring = matches!(start.stroke, Stroke::Slurred | Stroke::Restopped);
        let attack = start.attack(self.settings.player.attack, self.expression(speed));
        self.controller.note_start(controller::NoteStart { note, attack, stroke: start.stroke }, speed);
        self.finger_start(start, frame);
        if let Some(handover) = self.table.take_slur() {
            self.voices[self.table.string()].slur(handover.slur);
            if let Some((string, slur)) = handover.second {
                self.voices[string].slur(slur);
            }
        }
    }

    /// A plucked or struck note: the left hand takes it, and the string it
    /// lands on is set moving.
    fn pluck(&mut self, kind: Kind, start: player::NoteStart, frame: &Frame) {
        let s = self.settings;
        let strength = match s.pluck.strength {
            Strength::Velocity => start.velocity,
            Strength::Expression => self.expression(frame.speed),
        };
        self.finger_start(start, frame);
        if s.pluck.crossing == Crossing::Damped && self.table.glides() {
            return;
        }
        self.table.pluck(strength);
        self.voices[self.table.string()].strike(kind, Strike::new(strength, s.pluck.tone, s.touch.is_some()));
        self.struck.value = f64::from(strength);
    }

    /// The left hand takes the note.
    fn finger_start(&mut self, start: player::NoteStart, frame: &Frame) {
        self.table.start(notes::NoteStart {
            note: i32::from(start.stops.0),
            second: start.stops.1.map(i32::from),
            fingers: start.fingers,
            velocity: start.velocity,
            stroke: start.stroke,
            bow_on: frame.key_held,
        });
    }

    /// What the strings take on the grid of 8 ticks: whether they are held,
    /// and their resonance. A plucked string a line has left is damped as
    /// the muting says; a bowed one rings less while the bow is off it.
    fn read_slowly(&mut self, frame: &Frame, plucked: bool) {
        let s = &self.settings;
        self.held = frame.key_held || frame.latched;
        for number in 0..STRINGS {
            let gate = self.table.strings()[number].gate > 0.5;
            let left = f64::from(self.table.ring()[number]);
            self.resonance[number] = if plucked {
                let damping = if s.pluck.crossing == Crossing::Damped && !gate { left } else { 1.0 };
                s.plucked_resonance(number, self.held) * damping
            } else {
                s.resonance(number) * if gate { 1.0 } else { left }
            };
        }
    }

    /// The left hand, then the bow, then where the bow sits.
    fn control(&mut self, frame: &Frame) {
        self.table.tick(&notes::Input {
            key_held: frame.key_held,
            latched: frame.latched,
            bend: frame.bend,
            pitch_offset: self.controller.pitch_offset(),
            vibrato: frame.vibrato,
            interference: 0.0,
        });
        // A slur that takes a string, the lower note or the upper, shows
        // in the bow.
        if (self.table.string_changed() || self.table.second_changed()) && self.slurring {
            self.controller.string_change();
        }
        let strings = std::array::from_fn(|i| {
            let held = &self.table.strings()[i];
            StringState {
                gate: held.gate,
                settled_cycles: self.voices[i].settled_cycles(),
                frequency: held.frequency,
                period: held.period,
                ratio: held.ratio,
                glide: held.glide,
            }
        });
        self.controller.tick(&controller::Input {
            speed: frame.speed,
            key_held: frame.key_held,
            bow_stays: frame.bow_stays,
            turn: frame.turn,
            bow_position: self.settings.bow_position,
            held_position: self.table.reach(),
            strings,
        });
        let running = std::array::from_fn(|i| self.voices[i].ran());
        self.table.place_bow(self.controller.bow_position(), self.controller.wander(), running);
    }

    /// The left hand under plucked strings, and where the plucks meet
    /// them.
    fn finger(&mut self, frame: &Frame) {
        let signal = self.voices[self.table.string()].signal();
        self.table.tick(&notes::Input {
            key_held: frame.key_held,
            latched: frame.latched,
            bend: frame.bend,
            pitch_offset: 0.0,
            vibrato: frame.vibrato,
            interference: -signal * self.settings.pluck.bend(),
        });
        let running = std::array::from_fn(|i| self.voices[i].ran());
        self.table.place_bow(self.settings.pluck_position(), 0.0, running);
    }

    /// Runs the plucked strings that are held or still ringing and sums
    /// them, step by step.
    fn ring_strings(&mut self) -> [f32; STEPS] {
        let s = &self.settings;
        let held = self.held;
        let mut sum = [0.0; STEPS];
        for (number, voice) in self.voices.iter_mut().enumerate() {
            let note = self.table.strings()[number];
            let gate = note.gate > 0.5;
            if self.table.bow_placed() && number == self.table.string() {
                voice.place_bow(note.bow_position);
            }
            let string = StringControl {
                touch: s.touch,
                open_period: self.table.settings().open_period(number),
                period: note.period,
                bow_position: note.bow_position,
                contact: 0.0,
                resonance: self.resonance[number],
                loss_corner: s.loss_corner(number, note.frequency, 0.0, note.stop),
            };
            for (sum, step) in sum.iter_mut().zip(voice.tick_plucked(gate, held, &string)) {
                *sum += step;
            }
        }
        sum
    }

    /// Runs the voices that are bowed or still ringing and sums them, step
    /// by step.
    fn bow_strings(&mut self) -> [f32; STEPS] {
        let s = &self.settings;
        let mut sum = [0.0; STEPS];
        for (number, voice) in self.voices.iter_mut().enumerate() {
            let (held, drive) = (self.table.strings()[number], self.controller.strings()[number]);
            let bowed = if held.gate > 0.5 && self.controller.is_moving() { Bowed::Yes } else { Bowed::No };
            if self.table.bow_placed() && number == self.table.string() {
                voice.place_bow(held.bow_position);
            }
            let string = StringControl {
                touch: s.touch,
                open_period: self.table.settings().open_period(number),
                period: held.period,
                bow_position: held.bow_position,
                contact: drive.contact,
                resonance: self.resonance[number],
                loss_corner: s.loss_corner(number, held.frequency, drive.contact, held.stop),
            };
            let bow = BowControl {
                touch: s.touch,
                velocity: drive.velocity,
                force: drive.force,
                contact: drive.contact,
                stick: drive.stick(),
                force_level: self.controller.pressure(),
                rosin: s.rosin - 0.5,
                noise: s.chain.bow_noise,
                frequency: held.frequency as f32,
                period_steps: (STRING_RATE * held.period) as f32,
                // The single string's bow sits further out the shorter
                // the string is stopped.
                position: if s.single() {
                    (held.bow_position / (held.ratio + 0.1)).clamp(0.01, 0.3)
                } else {
                    held.bow_position
                } as f32,
                hair: s.hair,
                peak: s.peak,
            };
            for (sum, step) in sum.iter_mut().zip(voice.tick(bowed, &string, &bow)) {
                *sum += step;
            }
        }
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn under_mpe_the_playing_keys_channel_and_the_first_are_heard() {
        let mut violin = Violin::new(Settings { profile: Profile::Mpe, ..Settings::default() }, 1);
        violin.key_down(2, 69, 90);
        assert!(violin.hears(1) && violin.hears(2) && !violin.hears(3));
        // A second key takes over, and gives back when it lifts.
        violin.key_down(3, 72, 90);
        assert!(violin.hears(3) && !violin.hears(2));
        violin.key_up(3, 72);
        assert!(violin.hears(2) && !violin.hears(3));
        // With every key up the last one's channel stays.
        violin.key_up(2, 69);
        assert!(violin.hears(2));
        assert!(Violin::new(Settings::default(), 1).hears(9));
    }
}
