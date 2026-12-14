//! The bow controller: it turns the player's expression into what each
//! string's bow does (the reference `0x181a4c`, with the note start of the process
//! call `0x1a942c`).
//!
//! The expression arrives as a speed input of about 0..127. One call per
//! output sample keeps the outputs; every sixth call works them out anew:
//!
//! 1. The speed input is smoothed by a low-pass whose corner follows it.
//!    The low-pass's target is the input plus a boost that jumps up when the
//!    input rises or a note starts and then relaxes, so a swell overshoots
//!    and settles.
//! 2. The gesture turns the smoothed speed `s` into a signed bow velocity:
//!    `s/2` with the stroke's direction (Expression), `s − 64` (Bipolar), or
//!    the direction the speed is moving in (Bowing). It is then shaped by
//!    `v·(0.38 + 0.01·|v|)`, and `0.024·v` is the bow's speed.
//! 3. Each string takes that speed through its own gate and envelopes, and
//!    gets a bow force and a friction level from it.
//! 4. The bow moves towards the bridge as the strings get loud, and a slow
//!    random wander is added to its position.
//!
//! 5. What the instrument's voicing reads of the bow is gathered in
//!    [`Bowing`].
//!
//! With a tremolo the bow changes direction by itself: a square wave, each
//! of whose edges comes a random 0.1..12 ms late and at a random strength,
//! multiplies the bow velocity ([`Tremolo`]).
//!
//! Not ported: the second gesture input, release muting and the bow's
//! displacement.

use crate::parts::{Biquad, Slew, highpass, lowpass, noise, retune_lowpass};
use crate::player::Stroke;
use crate::{STEPS, STRING_RATE};
use dsp::design::cookbook::Shape;
use dsp::rng::Xorshift128;
use dsp::signal::one_pole::OnePole;
use dsp::signal::ring::Ring;
use serde::{Deserialize, Serialize};

/// The rate [`Controller::tick`] is called at.
pub const MODEL_RATE: f64 = STRING_RATE / STEPS as f64;
/// Calls between two updates of the outputs, and the rate of the updates.
pub(crate) const CONTROL_CALLS: u32 = 6;
pub(crate) const CONTROL_RATE: f64 = MODEL_RATE / CONTROL_CALLS as f64;
/// The violin's strings.
pub const STRINGS: usize = 4;

/// A key up for longer than this starts a new set of strokes, in calls.
const KEY_UP_CALLS: u32 = 9702;
/// A slur changes bow by itself once a stroke is this long, in calls.
const STROKE_CALLS: u32 = 141_120;
/// Notes that start closer together than this move the bow faster.
const QUICK_CALLS: u32 = 15_435;
/// Under this smoothed speed the bow is at rest and may change direction.
const REST_SPEED: f32 = 3.1;
/// The bow counts as moving above the first speed, and as stopped again
/// under the second.
const MOVE_ON: f32 = 0.025;
const MOVE_OFF: f32 = 0.018;
/// The Bowing gesture compares the speed with itself this long ago.
const TREND_CALLS: usize = 735;

/// How the speed input becomes a bow velocity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Gesture {
    /// The input is the bow's speed; each new note changes direction.
    Expression,
    /// The input's distance from 64 is the velocity, with its sign.
    Bipolar,
    /// The bow moves while the input moves, in the input's direction.
    Bowing,
}

/// Where the bow is between notes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lift {
    /// The bow leaves the string.
    Lifted,
    /// The bow stays on the string.
    OnString,
}

/// What a new note does to the stroke's direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Strokes {
    /// Each new note changes direction.
    Alternate,
    /// New notes keep the direction.
    Keep,
}

/// Which strings the notes are played on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StringModel {
    /// Each note on the string the hand takes it on.
    Four,
    /// One string plays every note.
    Single,
}

/// A tremolo: the bow goes down and up by itself.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tremolo {
    /// Down-and-up cycles a second: half the strokes a second.
    pub rate: f32,
    /// Strokes from one accent to the next (the reference counts 3 or 4).
    pub group: u32,
    /// The first stroke of each group is stronger, 1.2..1.25 of the bow's
    /// speed instead of 0.85..1.05.
    pub accent: bool,
}

/// How fast the tremolo is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Speed {
    Slow,
    Fast,
}

/// What the tremolo keeps its pace by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pace {
    /// Strokes a second.
    Hz,
    /// A division of the host's beat.
    Beat,
    /// A division of the beat, the first stroke of each group stronger.
    BeatAccented,
}

/// The tremolo as the player chooses it. The defaults are the reference's:
/// off, by the beat, at least 8 strokes a second.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Trembling {
    /// `None` is no tremolo.
    pub speed: Option<Speed>,
    pub pace: Pace,
    /// The least speed, in strokes a second: 5..11.
    pub least: f32,
    /// The host's tempo, in beats a second.
    pub tempo: f32,
}

impl Default for Trembling {
    fn default() -> Self {
        Trembling { speed: None, pace: Pace::Beat, least: 8.0, tempo: 2.0 }
    }
}

/// The strokes a beat a tremolo by the beat can take.
const DIVISIONS: [f32; 16] = [0.25, 0.375, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 32.0, 48.0];

impl Trembling {
    /// The tremolo the bow plays: in Hz the least speed, half as fast
    /// again when fast; by the beat, the division at or under the least
    /// speed, the next one up when fast. Two strokes make a cycle.
    #[must_use]
    pub fn tremolo(self) -> Option<Tremolo> {
        let division = DIVISIONS.iter().rposition(|&d| d <= self.least / self.tempo).unwrap_or(0);
        let by_beat = self.pace != Pace::Hz;
        let strokes = match (by_beat, self.speed?) {
            (false, Speed::Slow) => self.least,
            (false, Speed::Fast) => 1.5 * self.least,
            (true, Speed::Slow) => DIVISIONS[division] * self.tempo,
            (true, Speed::Fast) => DIVISIONS[(division + 1).min(DIVISIONS.len() - 1)] * self.tempo,
        };
        let group = if division % 2 == 1 { 3 } else { 4 };
        Some(Tremolo { rate: 0.5 * strokes, group, accent: self.pace == Pace::BeatAccented })
    }
}

/// The longest a tremolo's stroke comes late, in calls (0.34 s).
const TREMOLO_LINE: usize = 15_000;

/// What the player and the instrument set.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// How the speed input becomes a bow velocity; under a tremolo the
    /// bow plays as in [`Gesture::Expression`] whatever this says.
    pub gesture: Gesture,
    pub tremolo: Option<Tremolo>,
    /// Bow pressure, 0..1.
    pub pressure: f32,
    /// How much a note's attack adds to the pressure, 0..1.
    pub accent: f32,
    /// Dynamic transitions, 0..1: the weight of the boost.
    pub transitions: f32,
    /// How far the force follows the stopped length of the string, 0..1.
    pub compensation: f32,
    /// The size of the bow position's random wander, 0..1.
    pub wander: f32,
    /// The sensitivity of the Bowing gesture, 0..1.
    pub sensitivity: f32,
    pub lift: Lift,
    /// The first stroke's direction: −1 a down bow, 1 an up bow.
    pub start: f32,
    pub strokes: Strokes,
    pub string_model: StringModel,
    /// The slowest and fastest corner of the speed smoothing, in Hz.
    pub smoothing: [f32; 2],
    /// The time a released key takes to count as up, in seconds.
    pub staccato: f32,
    /// The bow force is constant below this pitch (Hz) and falls above it.
    pub force_corner: f32,
    /// The scale of the rate the onset blend fades at.
    pub onset_fade: f32,
}

impl Settings {
    /// The settings as the controller plays them: a tremolo is bowed in
    /// the Expression gesture.
    fn played(self) -> Self {
        if self.tremolo.is_some() { Settings { gesture: Gesture::Expression, ..self } } else { self }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            gesture: Gesture::Expression,
            tremolo: None,
            pressure: 0.5,
            accent: 0.5,
            transitions: 0.5,
            compensation: 0.7,
            wander: 0.5,
            sensitivity: 0.5,
            lift: Lift::Lifted,
            start: -1.0,
            strokes: Strokes::Alternate,
            string_model: StringModel::Four,
            smoothing: [8.4, 21.0],
            staccato: 0.018,
            force_corner: 1200.0,
            onset_fade: 7.0,
        }
    }
}

/// A note start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteStart {
    /// The MIDI note.
    pub note: i32,
    /// The attack, about 0..127, as the note handler maps the velocity.
    pub attack: f32,
    /// How the note joins the one before; the bow carries on only on
    /// [`Stroke::Slurred`].
    pub stroke: Stroke,
}

/// What the controller reads from one string.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StringState {
    /// 1 while the string is bowed, else 0.
    pub gate: f32,
    /// Stick-slip cycles the string's bow has settled into, 0..5.
    pub settled_cycles: u32,
    /// The string's pitch in Hz and period in seconds.
    pub frequency: f64,
    pub period: f64,
    /// The stopped length over the open string's.
    pub ratio: f64,
    /// How fast the pitch is moving, 0..1: it holds the bow back.
    pub glide: f32,
}

impl Default for StringState {
    fn default() -> Self {
        StringState { gate: 0.0, settled_cycles: 0, frequency: 100.0, period: 0.01, ratio: 1.0, glide: 0.0 }
    }
}

/// What the controller reads on each call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Input {
    /// The speed input, about 0..127.
    pub speed: f32,
    pub key_held: bool,
    /// The sustain pedal keeps the bow on the string.
    pub bow_stays: bool,
    /// The bow's sense as the hand turns it: 1, or about −1 turned over.
    /// The tremolo's slew takes the bow there at 31 a second.
    pub turn: f32,
    /// The bow position parameter: distance from the bridge over the open
    /// string's length.
    pub bow_position: f64,
    /// The bow position the strings hold, 0.05..0.15.
    pub held_position: f64,
    pub strings: [StringState; STRINGS],
}

/// What one string's bow gets.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StringDrive {
    /// The bow's velocity, signed.
    pub velocity: f32,
    pub force: f32,
    /// The friction level `u`, 0.1..1.2; the bow's stick target is
    /// `½·(u + u²)`.
    pub friction: f32,
    /// How firmly the bow holds the string, 0..1.
    pub contact: f32,
}

impl StringDrive {
    /// The stick target the bow takes from the friction level.
    #[must_use]
    pub fn stick(&self) -> f32 {
        0.5 * (self.friction + self.friction * self.friction).max(0.0)
    }
}

/// The bow as the instrument's voicing reads it: sums and maxima over the
/// strings at the last update.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bowing {
    /// Stick-slip cycles the bows have settled into, summed.
    pub settled_cycles: u32,
    /// The fastest bow, as speed times contact, and the largest force.
    pub fastest: f32,
    pub loudest: f32,
    /// The highest friction level and the firmest contact.
    pub friction: f32,
    pub contact: f32,
    /// 1 at a change of bow or of string, falling back to 0 once the
    /// strings have settled.
    pub change: f32,
}

/// One string's envelopes.
#[derive(Clone, Debug)]
struct StringBow {
    contact: Slew,
    envelope: Slew,
    sustain: Slew,
    velocity: Slew,
    glide: Slew,
    /// The rise of the string's speed: a 4 Hz high-pass.
    surge: OnePole,
}

impl StringBow {
    fn new() -> Self {
        StringBow {
            contact: Slew::new(0.0, 68.0, 68.0, CONTROL_RATE),
            envelope: Slew::new(0.0, 30.0, 30.0, CONTROL_RATE),
            sustain: Slew::new(0.0, f64::INFINITY, 30.0, CONTROL_RATE),
            velocity: Slew::new(0.0, 38.0, 38.0, CONTROL_RATE),
            glide: Slew::new(0.0, 30.0, 10.0, CONTROL_RATE),
            surge: highpass(4.0, CONTROL_RATE),
        }
    }
}

/// The bow controller's outputs and state.
#[derive(Clone, Debug)]
pub struct Controller {
    settings: Settings,

    /// The outputs, held between updates.
    strings: [StringDrive; STRINGS],
    bow_position: f64,
    wander: f64,
    pressure: f32,
    pitch_offset: f32,
    moving: bool,
    speed: f32,
    velocity: f32,
    bowing: Bowing,

    calls_to_control: u32,
    speed_input: f32,
    speed_smooth: OnePole,
    pressure_smooth: OnePole,

    /// The boost: its target (28 on a rise, 17 once the strings speak),
    /// the two limiters it passes, and whether the input is at rest.
    last_input: f32,
    boost_target: f32,
    boost_fall: Slew,
    boost_slew: Slew,
    boost: f32,
    resting: bool,
    rest_margin: f32,

    /// The attack's accent: a pulse that rises to its target and falls
    /// back, scaled by the note's attack.
    accent_target: f32,
    accent: Slew,
    accent_level: f32,
    accent_force: f32,
    accent_speed: Slew,

    /// The onset blend: a kick at a note start, its 15 Hz high-pass and the
    /// limiter the blend falls through. While it lasts the bow moves at
    /// least that fast.
    onset_kick: f32,
    onset_edge: OnePole,
    onset: Slew,
    key: f32,
    key_fade: Slew,

    /// The stroke: its direction, the sign the first stroke starts with,
    /// and the requests to change them.
    stroke_sign: f32,
    start_sign: f32,
    velocity_sign: f32,
    moving_sign: f32,
    restart_strokes: bool,
    change_armed: bool,
    change_requested: bool,
    key_up: bool,
    key_up_calls: u32,
    stroke_calls: u32,
    calls_since_start: u32,
    slurred_notes: u32,
    quick_notes: bool,

    /// The Bowing gesture: the speed's slow copy, its history, the margin
    /// the speed must move by, and the velocity's smoother.
    trend: OnePole,
    trend_history: Ring<f32>,
    still_margin: f32,
    bowing_smooth: OnePole,

    /// The tremolo's amplitude on the bow velocity: 1 without tremolo, but
    /// it starts from 0 when the instrument is built, so the very first
    /// note fades in over 32 ms.
    /// The bow stays on the string between notes: the setting asks for
    /// it or the pedal holds it.
    stays: bool,
    tremolo: Slew,
    /// The tremolo's square wave: calls into its cycle, the strength of
    /// the stroke under way (signed), strokes since the last accent (none
    /// before the first), and the line that makes each edge late.
    tremolo_phase: f64,
    tremolo_stroke: f32,
    tremolo_strokes: Option<u32>,
    tremolo_line: Ring<f32>,
    tremolo_late: usize,
    /// The tremolo's amplitude before its limiter.
    tremolo_held: f32,
    move_threshold: f32,
    force_floor: Slew,
    bows: [StringBow; STRINGS],
    glide_floor: f32,
    /// The fall of [`Bowing::change`].
    change: Slew,
    /// The rise of the loudest string's force (a 2 Hz high-pass) and the
    /// factor it puts on the bow position.
    swell: OnePole,
    reach: f32,
    wander_filter: Biquad,
    wander_held: f64,
    random: Xorshift128,
}

impl Controller {
    /// A controller at rest; `seed` starts the bow's wander.
    #[must_use]
    pub fn new(settings: Settings, seed: u32) -> Self {
        let settings = settings.played();
        Controller {
            settings,
            strings: [StringDrive::default(); STRINGS],
            bow_position: 0.1,
            wander: 0.0,
            pressure: 0.5,
            pitch_offset: 0.0,
            moving: false,
            speed: 1.0,
            velocity: 0.0,
            bowing: Bowing::default(),
            calls_to_control: 0,
            speed_input: 1.0,
            speed_smooth: lowpass(21.0, CONTROL_RATE),
            pressure_smooth: lowpass(21.0, CONTROL_RATE),
            last_input: 1.0,
            boost_target: 1.0,
            boost_fall: Slew::new(0.0, f64::INFINITY, 14.0, CONTROL_RATE),
            boost_slew: Slew::new(0.0, 73.0, 73.0, CONTROL_RATE),
            boost: 1.0,
            resting: true,
            rest_margin: 1.0,
            accent_target: 0.0,
            accent: Slew::new(0.0, 70.0, 42.0, CONTROL_RATE),
            accent_level: 1.0,
            accent_force: 0.0,
            accent_speed: Slew::new(0.0, f64::INFINITY, 120.0, CONTROL_RATE),
            onset_kick: 0.0,
            onset_edge: highpass(15.0, CONTROL_RATE),
            onset: Slew::new(0.0, f64::INFINITY, 7.0, CONTROL_RATE),
            key: 0.0,
            key_fade: Slew::new(0.0, f64::INFINITY, 1.0 / settings.staccato as f64, CONTROL_RATE),
            stroke_sign: 1.0,
            start_sign: settings.start,
            velocity_sign: settings.start,
            moving_sign: 1.0,
            restart_strokes: true,
            change_armed: false,
            change_requested: false,
            key_up: false,
            key_up_calls: 0,
            stroke_calls: 0,
            calls_since_start: 0,
            slurred_notes: 0,
            quick_notes: true,
            trend: lowpass(6.3, CONTROL_RATE),
            trend_history: Ring::new(TREND_CALLS + 1),
            still_margin: 1.0,
            bowing_smooth: lowpass(13.65, CONTROL_RATE),
            stays: settings.lift == Lift::OnString,
            tremolo: Slew::new(0.0, 31.0, 31.0, MODEL_RATE),
            tremolo_phase: 0.0,
            tremolo_stroke: 0.0,
            tremolo_strokes: None,
            tremolo_line: Ring::new(TREMOLO_LINE),
            tremolo_late: 735,
            tremolo_held: 1.0,
            move_threshold: MOVE_ON,
            force_floor: Slew::new(0.0, 28.0, 7.0, CONTROL_RATE),
            bows: std::array::from_fn(|_| StringBow::new()),
            glide_floor: 0.0,
            change: Slew::new(0.0, f64::INFINITY, 10.0, CONTROL_RATE),
            swell: highpass(2.0, CONTROL_RATE),
            reach: 1.0,
            wander_filter: Biquad::new(Shape::BandPass, 1.5, 3.0, CONTROL_RATE),
            wander_held: 0.0,
            random: Xorshift128::seeded(seed),
        }
    }

    /// The settings in use.
    #[must_use]
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Changes the settings between notes; the bow stays where it is.
    pub fn set_settings(&mut self, settings: Settings) {
        let settings = settings.played();
        if settings.tremolo.is_none() {
            // The last stroke's strength stays on the bow until the key
            // has been up long enough for a new set of strokes
            // ([`Self::stroke`]): a note that follows a tremolo at once
            // is that much softer or louder (the reference: −1.4..0.3 dB on six
            // renders, none after 0.6 s).
            self.tremolo_strokes = None;
        }
        self.key_fade.set_fall(1.0 / settings.staccato as f64);
        if self.restart_strokes {
            self.start_sign = settings.start;
            self.velocity_sign = settings.start;
        }
        self.settings = settings;
    }

    /// What each string's bow gets, as of the last update.
    #[must_use]
    pub fn strings(&self) -> &[StringDrive; STRINGS] {
        &self.strings
    }

    /// The bow's distance from the bridge over the open string's length.
    #[must_use]
    pub fn bow_position(&self) -> f64 {
        self.bow_position
    }

    /// The slow random wander added to the bow position.
    #[must_use]
    pub fn wander(&self) -> f64 {
        self.wander
    }

    /// The smoothed bow pressure.
    #[must_use]
    pub fn pressure(&self) -> f32 {
        self.pressure
    }

    /// How far the bow bends the pitch, in semitones: sharp while the
    /// force swells and under a heavy bow.
    #[must_use]
    pub fn pitch_offset(&self) -> f32 {
        self.pitch_offset
    }

    /// Whether the bow is moving fast enough to sound.
    #[must_use]
    pub fn is_moving(&self) -> bool {
        self.moving
    }

    /// The smoothed speed, about 0..126.
    #[must_use]
    pub fn speed(&self) -> f32 {
        self.speed
    }

    /// The bow velocity made of the smoothed speed, signed.
    #[must_use]
    pub fn velocity(&self) -> f32 {
        self.velocity
    }

    /// The bow as the instrument's voicing reads it.
    #[must_use]
    pub fn bowing(&self) -> Bowing {
        self.bowing
    }

    /// One call while no note sounds: the speed input is only smoothed.
    pub fn rest(&mut self, speed: f32) {
        self.speed_input = speed;
        self.speed = self.speed_smooth.tick((speed + 0.4).clamp(0.8, 126.0));
        self.trend_history.push(self.speed);
    }

    /// A note starts, with the speed input as it stands.
    pub fn note_start(&mut self, start: NoteStart, speed: f32) {
        let on_string = self.stays;
        let slurred = matches!(start.stroke, Stroke::Slurred | Stroke::Restopped);
        self.glide_floor = 0.5;
        self.move_threshold = MOVE_ON;
        self.accent_level = 0.0118 * start.attack;
        self.slurred_notes += 1;
        self.boost_target = 28.0;
        self.boost_fall.value = 28.0;
        self.boost_slew.value = 17.0;
        // The kick is weaker just after a release.
        self.onset_kick = (self.onset.value as f32).max(0.81 - 0.43 * self.key_fade.value as f32);

        if slurred {
            self.quick_notes = self.calls_since_start < QUICK_CALLS;
            // A slur changes bow when the stroke has lasted long enough:
            // sooner in a long run of notes or on a strong attack.
            let stroke = self.stroke_calls as f32;
            let limit = STROKE_CALLS as f32;
            if stroke > limit
                || (stroke > 0.68 * limit && self.slurred_notes >= 12)
                || (stroke > 0.24 * limit && start.attack > 95.5)
            {
                self.slurred_notes = 0;
                self.stroke_calls = 0;
                self.request_change();
            }
        } else {
            self.key_up_calls = 0;
            self.request_change();
            self.stroke_calls = 0;
            self.slurred_notes = 0;
            self.speed_input = speed;
            if self.settings.gesture == Gesture::Expression {
                self.speed = (speed + 0.4).clamp(0.8, 126.0);
                self.speed_smooth.x1 = self.speed;
                self.speed_smooth.y1 = self.speed;
            }
            self.quick_notes = true;
            self.glide_floor = 0.0;
            self.onset_kick = 0.81;
        }
        self.calls_since_start = 0;

        // The accent and the onset blend are quicker on high notes.
        let note = start.note.clamp(30, 108) as f32;
        let fall = 0.51 * note + 9.0;
        self.accent_target = if slurred { 0.0 } else { (243.0 - note) * 0.0086 };
        let rise = if slurred || on_string { fall + 10.0 } else { fall + 31.0 };
        self.accent.set_rise(rise as f64);
        self.accent.set_fall(fall as f64);
        if !slurred && self.settings.tremolo.is_some() {
            // A detached note starts the tremolo's wave anew, with a
            // fresh first stroke.
            self.tremolo_phase = 0.0;
            self.tremolo_strokes = None;
        }
        self.onset.set_fall(((note + 24.5) * 0.017 * self.settings.onset_fade) as f64);
    }

    /// A slurred note moves to another string.
    pub fn string_change(&mut self) {
        self.onset_kick = (self.onset.value as f32).max(0.68);
        self.flag_change();
    }

    /// Marks a change of bow or of string for the voicing.
    fn flag_change(&mut self) {
        self.bowing.change = 1.0;
        self.change.value = 1.0;
    }

    /// Asks for a change of bow; after a restart the velocity takes the
    /// sign the strokes start with.
    fn request_change(&mut self) {
        self.change_requested = true;
        if self.restart_strokes {
            self.velocity_sign = self.start_sign;
        }
    }

    /// One call while a note sounds.
    pub fn tick(&mut self, input: &Input) {
        let random = &mut self.random;
        let unit = noise(random);
        self.tick_with(input, unit);
    }

    /// [`Self::tick`] with the uniform noise sample in `[−1, 1]` given.
    pub fn tick_with(&mut self, input: &Input, unit_noise: f32) {
        self.speed_input = input.speed;
        self.stays = self.settings.lift == Lift::OnString || input.bow_stays;
        if let Some(tremolo) = self.settings.tremolo {
            self.tremolo_held = self.tremble(tremolo);
        }
        self.tremolo.next(f64::from(self.tremolo_held * input.turn));
        if self.calls_to_control == 0 {
            self.control(input, unit_noise);
            self.calls_to_control = CONTROL_CALLS;
        }
        self.calls_to_control -= 1;
        self.wander = self.wander_held * self.bowing.contact as f64;
        self.bow_position = input.bow_position * self.reach as f64;
    }

    /// One call of the tremolo: the square wave's stroke, late by a random
    /// time. A new stroke draws how late it comes (0.1..12 ms) and how
    /// strong it is.
    fn tremble(&mut self, tremolo: Tremolo) -> f32 {
        let period = MODEL_RATE / f64::from(tremolo.rate);
        let wave = if self.tremolo_phase < 0.5 * period { 1.0 } else { -1.0 };
        self.tremolo_phase += 1.0;
        if self.tremolo_phase >= period {
            self.tremolo_phase -= period;
        }
        if self.tremolo_stroke * wave < 0.0 || self.tremolo_strokes.is_none() {
            let mut unit = || 0.5 * (noise(&mut self.random) + 1.0);
            self.tremolo_late = ((0.0119 * unit() + 0.0001) * MODEL_RATE as f32) as usize;
            self.tremolo_stroke = (0.85 + 0.2 * unit()) * wave;
            let strokes = self.tremolo_strokes.filter(|&strokes| strokes < tremolo.group);
            if strokes.is_none() && tremolo.accent {
                self.tremolo_stroke = (1.2 + 0.05 * unit()) * wave;
            }
            self.tremolo_strokes = Some(strokes.unwrap_or(0) + 1);
        }
        let late = self.tremolo_line.past(self.tremolo_late.max(1) - 1);
        self.tremolo_line.push(self.tremolo_stroke);
        late
    }

    /// The smoothed speed in the Expression gesture.
    fn smooth_expression(&mut self) {
        let s = self.settings;
        let f = self.speed_input;
        if f > self.last_input + 0.1 {
            self.boost_target = 28.0;
        } else if self.bowing.settled_cycles >= 2 {
            self.boost_target = 17.0;
        }
        self.last_input = f;
        let relaxed = self.boost_fall.next(self.boost_target as f64);
        let rest = self.rest_margin + 1.4;
        let relaxed = if f <= rest || self.bowing.contact < 0.001 || self.bowing.settled_cycles < 2 {
            self.resting = true;
            0.0
        } else {
            if self.resting {
                self.boost_slew.value = 17.0;
            }
            self.resting = false;
            relaxed
        };
        self.boost = self.boost_slew.next(relaxed) as f32 + 0.5;
        // The accent pushes the speed up while it lasts.
        let push = self.accent_speed.next((71.0 * self.accent_force - 10.0).clamp(0.0, 43.0) as f64) as f32;
        let level = if f <= rest {
            self.boost = 0.0;
            self.rest_margin = 1.1;
            0.0
        } else {
            self.boost_target = 28.0;
            self.rest_margin = 0.0;
            0.93 * f + 1.5
        };
        let level = level.max(push) + 0.3 * push;

        let [slowest, fastest] = s.smoothing;
        let corner = if 0.5 * f >= slowest { (0.5 * f).min(fastest) } else { slowest };
        retune_lowpass(&mut self.speed_smooth, corner as f64, CONTROL_RATE);
        let boost_weight = 0.4 * s.transitions + 0.34;
        let scale = 0.95 - 0.11 * s.transitions;
        let target = (scale * (level + boost_weight * self.boost + 1.0)).clamp(2.5, 126.0);
        self.speed = self.speed_smooth.tick(target);
    }

    /// The bow velocity of the Expression gesture: half the speed, with the
    /// stroke's direction worked out here.
    ///
    /// While the pedal keeps the bow on the string (`pedal`), a lifted key
    /// neither counts its time up nor starts a new set of strokes: the
    /// bow turns with the next key, not before it.
    fn stroke(&mut self, key_before: f32, pedal: bool) -> f32 {
        let (released, pressed) = (self.key < key_before, key_before < self.key);
        if !pedal && self.key_up_calls > KEY_UP_CALLS {
            // A new set of strokes starts at the bow's full speed.
            self.tremolo.value = 1.0;
            self.tremolo_held = 1.0;
            self.restart_strokes = true;
            self.start_sign = self.settings.start;
            self.key_up_calls = 0;
            self.key_up = false;
        }
        if released {
            self.key_up = true;
            self.key_up_calls = 0;
        }
        if pressed {
            self.key_up = false;
            self.key_up_calls = 0;
        }
        if self.change_requested {
            self.change_armed = true;
        }
        if !pedal && self.key_up && self.key_up_calls <= KEY_UP_CALLS {
            self.key_up_calls += CONTROL_CALLS;
        }
        if self.stroke_calls <= STROKE_CALLS {
            self.stroke_calls += CONTROL_CALLS;
        }
        if self.calls_since_start <= QUICK_CALLS {
            self.calls_since_start += CONTROL_CALLS;
        }

        // The direction changes while the bow rests, or at once when a
        // note start asks for it.
        let at_rest = self.speed < REST_SPEED;
        if at_rest || self.change_requested {
            if self.restart_strokes {
                self.stroke_sign = if self.settings.strokes == Strokes::Keep { -1.0 } else { 1.0 };
                self.restart_strokes = false;
            } else if self.change_armed {
                if self.settings.strokes == Strokes::Alternate {
                    self.stroke_sign = -self.stroke_sign;
                }
                self.change_armed = false;
                self.change_requested = false;
            }
        }
        if !self.change_armed && (!at_rest || released) {
            self.change_armed = true;
        }
        (0.5 * self.speed).clamp(-62.5, 62.5) * self.velocity_sign
    }

    /// The bow velocity of the Bowing gesture: the bow moves one way while
    /// the speed rises, the other while it falls, and stops in between.
    fn follow_trend(&mut self) -> f32 {
        let slow = self.trend.tick(self.speed);
        let before = self.trend_history.past(TREND_CALLS - 1);
        self.trend_history.push(slow);
        let change = self.speed - before;
        let gain = self.settings.sensitivity + 0.5;
        let direction = if change > self.still_margin + 0.08 {
            self.still_margin = 0.0;
            gain
        } else if change < -0.08 - self.still_margin {
            self.still_margin = 0.0;
            -gain
        } else {
            self.still_margin = 1.1;
            0.0
        };
        let target = ((change.abs() + 20.0) * direction).clamp(-62.5, 62.5);
        self.velocity_sign * self.bowing_smooth.tick(target)
    }

    /// One update of the outputs.
    fn control(&mut self, input: &Input, unit_noise: f32) {
        let s = self.settings;
        self.smooth_speed();

        let key_before = self.key;
        self.key = if input.key_held { 1.0 } else { 0.0 };
        self.key_fade.next(self.key as f64);
        let edge = self.onset_edge.tick(self.onset_kick).max(0.0);
        let onset = self.onset.next(edge as f64) as f32;

        let v = match s.gesture {
            Gesture::Expression => self.stroke(key_before, input.bow_stays),
            Gesture::Bipolar => {
                let d = self.speed - 64.0;
                (if d.abs() >= 2.2 { d } else { 0.0 }).clamp(-62.5, 62.5) * self.velocity_sign
            }
            Gesture::Bowing => self.follow_trend(),
        };
        let v = self.shape(v, onset);
        if v * self.velocity < 0.0 {
            self.flag_change();
        }
        if self.bowing.settled_cycles > 2 {
            self.bowing.change = self.change.next(0.0) as f32;
        }
        self.velocity = v;
        self.bowing = Bowing { change: self.bowing.change, ..Bowing::default() };

        let bow_speed = 0.024 * v;
        self.moving = self.move_threshold <= bow_speed.abs();
        self.move_threshold = if self.moving { MOVE_OFF } else { MOVE_ON };

        // The least force a bowed string gets.
        let on_string = self.stays;
        let floor = if on_string || s.tremolo.is_some() {
            0.11
        } else if s.gesture == Gesture::Bowing {
            0.09
        } else {
            0.07
        };
        self.accent_force = self.accent.value as f32 * self.accent_level;
        let shared = Shared {
            bow_speed,
            floor: self.force_floor.next(floor) as f32,
            force_gain: if on_string { 0.2 + 0.36 * s.accent } else { 0.1 + 0.46 * s.accent },
            compensation: 0.8 * s.compensation + 0.15,
        };
        let count = match s.string_model {
            StringModel::Four => STRINGS,
            StringModel::Single => 1,
        };
        for i in 0..count {
            self.drive_string(i, input, &shared);
        }
        self.reach_for_bridge();

        let wander = self.wander_filter.tick(0.8 * unit_noise as f64);
        self.wander_held = (0.65 * s.wander as f64 + 0.25) * wander;
    }

    /// The smoothed speed and pressure.
    fn smooth_speed(&mut self) {
        let s = self.settings;
        if s.tremolo.is_some() {
            // A tremolo never lets the bow rest.
            self.speed_input = 0.89 * self.speed_input + 10.0;
        }
        if s.gesture == Gesture::Expression {
            self.smooth_expression();
        } else {
            self.boost = 1.0;
            self.boost_target = 1.0;
            retune_lowpass(&mut self.speed_smooth, s.smoothing[1] as f64, CONTROL_RATE);
            self.speed = self.speed_smooth.tick((self.speed_input + 0.4).clamp(0.8, 126.0));
        }
        self.pressure = self.pressure_smooth.tick(s.pressure);
    }

    /// The gesture's velocity `v` shaped into the bow's: quadratic in `v`,
    /// at least the onset blend while that lasts, with the stroke's
    /// direction and the tremolo.
    fn shape(&mut self, v: f32, onset: f32) -> f32 {
        let gesture = self.settings.gesture;
        let mut v = v * (0.38 + 0.01 * v.abs());
        if v > REST_SPEED {
            self.moving_sign = 1.0;
        }
        if v < -REST_SPEED {
            self.moving_sign = -1.0;
        }
        // The accent's target drops once the accent has reached it.
        if (v.abs() < 1.4 || self.bowing.settled_cycles > 2) && self.accent_target - 0.001 <= self.accent.value as f32 {
            self.accent_target = 0.0;
        }
        self.accent.next(self.accent_target as f64);
        if self.key < 0.1 || onset <= self.onset_kick {
            self.onset_kick = 0.0;
        }
        if gesture != Gesture::Bowing {
            if onset > 0.01 {
                v = (onset + v.abs() * (1.0 - onset)) * self.moving_sign;
            }
            if gesture == Gesture::Expression {
                v *= self.stroke_sign;
            }
        }
        v * self.tremolo.value as f32
    }

    /// String `i`'s bow: its envelopes, velocity, force and friction, and
    /// its share of [`Bowing`].
    fn drive_string(&mut self, i: usize, input: &Input, shared: &Shared) {
        let s = self.settings;
        let on_string = self.stays;
        let single = s.string_model == StringModel::Single;
        let string = &input.strings[i];
        let bow = &mut self.bows[i];
        self.bowing.settled_cycles += string.settled_cycles;

        // A shorter stopped string, or a bow nearer the bridge, takes more
        // force.
        let length = if single {
            (string.ratio as f32 + 0.5) / (input.bow_position as f32 + 0.04).clamp(0.09, 0.19)
        } else {
            string.ratio as f32 / (input.held_position as f32).clamp(0.05, 0.15)
        };
        let length = 0.05 * length + 0.56;

        // The envelopes are quicker on high strings.
        let f0 = string.frequency as f32;
        let quick = if f0 >= 50.0 { 0.016 * f0.min(2000.0) } else { 0.8 };
        let speed_rate = if self.quick_notes || s.tremolo.is_some() { 38.0 } else { 32.0 };
        bow.velocity.set_rise(speed_rate);
        bow.velocity.set_fall(speed_rate);
        bow.envelope.set_rise((quick + 26.0) as f64);
        bow.envelope.set_fall(if on_string { (quick + 12.0) as f64 } else { 10.0 });
        bow.sustain.set_fall((quick + if on_string { 5.0 } else { 16.0 }) as f64);

        let gate = if self.moving { string.gate } else { 0.0 } as f64;
        let contact = bow.contact.next(gate) as f32;
        let envelope = bow.envelope.next(gate) as f32;
        let sustain = bow.sustain.next(gate) as f32;

        // The force's scale: constant up to the force corner, lower above
        // it, and a little lower on each higher string.
        let low = string.period as f32 * s.force_corner;
        let scale = if single {
            if low < 0.5 { 0.817 } else { (low.min(2.0) + 3.8) * 0.19 }
        } else {
            (if low < 0.56 { 1.66 } else { low.min(1.0) + 1.1 }) * (0.52 - 0.012 * i as f32)
        };

        // A moving pitch holds the bow back.
        let glide = bow.glide.next(string.glide.max(self.glide_floor) as f64) as f32;
        let free = 1.0 - glide;
        if free < 0.6 {
            self.glide_floor = 0.0;
        }
        let u = bow.velocity.next((shared.bow_speed * envelope * free) as f64) as f32;
        let surge = (bow.surge.tick(free * u.abs()) - 0.02).max(0.0);
        let extra = ((self.accent_force + 0.88 * surge) * shared.force_gain - 0.01).max(0.0);
        let stopped = (1.0 - shared.compensation) + length * shared.compensation;
        let force = (stopped * u.abs() * scale).max(shared.floor * scale) * sustain;
        let friction = (extra * contact + self.pressure + 0.085).clamp(0.1, 1.2);
        self.strings[i] = StringDrive { velocity: u, force, friction, contact: if on_string { 1.0 } else { contact } };
        let sums = &mut self.bowing;
        sums.fastest = sums.fastest.max(u.abs() * contact);
        sums.loudest = sums.loudest.max(force);
        sums.friction = sums.friction.max(friction);
        sums.contact = sums.contact.max(contact);
    }

    /// The bow moves towards the bridge while the strings are loud or
    /// getting louder; a firm bow stays further out.
    fn reach_for_bridge(&mut self) {
        let Bowing { fastest, loudest, .. } = self.bowing;
        let swell = self.swell.tick(loudest);
        self.pitch_offset = (0.12 * swell).clamp(-0.04, 0.13) + 0.08 * self.pressure - 0.03;
        let rising = swell + fastest;
        let loud = if rising < 0.01 { 3.41 } else { rising.min(1.6) + 3.4 };
        let boosted = (0.016 * self.boost).max(0.128);
        let firm = 0.36 * (self.pressure - 0.74).clamp(0.0, 0.2);
        self.reach = 4.0 / (loud + boosted).max(3.6) + firm;
    }
}

/// What every string's bow takes from one update: the bow's speed, the
/// least force, the accent's gain on the friction and how far the force
/// follows the stopped length.
struct Shared {
    bow_speed: f32,
    floor: f32,
    force_gain: f32,
    compensation: f32,
}
