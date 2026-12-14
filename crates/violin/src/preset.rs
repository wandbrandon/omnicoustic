//! A violin of the instrument library: its model (the bodies it can be
//! given) and a preset, which holds the engine's own settings
//! ([`Settings`]), the body's name, the resting hands and the room.
//!
//! A preset's scalar settings also go by name ([`Preset::parameters`]),
//! as the other instruments' do, for a window and a host. Those a violin
//! has in common with the keyed instruments (its volume, diapason and
//! room) take the same identifiers and that table's ranges; the ranges of
//! its own are the reference's.
use crate::body::{self, MODES, Mode};
use crate::chain::{Mute, Timbre, Tone};
use crate::controller::{Gesture, Lift, Pace, Speed, StringModel, Strokes};
use crate::hand::{Muting, Position};
use crate::instrument::{Lines, Profile, Settings};
use crate::keys::{BowKey, Page};
use crate::notes::{GlideBy, Legato};
use crate::player::{Attack, Breath, PedalKeys};
use crate::pluck::{Crossing, Kind, Play, Strength};
use crate::string::Touch;
use library::ParameterError;
use library::parameters::Parameter;
use library::parameters::table::{self, Field, Own};
use library::preset::Reverb;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

/// A violin's model: what its presets choose among.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub identity: library::instrument::Identity,
    /// The name a window shows.
    pub display_name: String,
    pub description: String,
    /// The bodies, the first the one a preset without a known body gets.
    pub bodies: Vec<Body>,
}

/// One body: the filter the strings' sum passes ([`crate::body`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Body {
    pub name: String,
    pub description: String,
    /// The corner of the low roll-off, in Hz.
    pub low_corner: f64,
    /// The level of what passes beside the modes.
    pub direct: f32,
    /// The resonances, at most [`MODES`].
    pub modes: Vec<Mode>,
    /// A peak after them: its centre in Hz, its quality and its gain in dB.
    pub peak: (f64, f64, f64),
    /// A high shelf: its corner in Hz, its quality and its gain in dB.
    pub shelf: (f64, f64, f64),
    /// The gain, in dB.
    pub gain_db: f32,
}

impl Body {
    /// The plain body: the filter's defaults, without a mode.
    #[must_use]
    pub fn plain() -> Self {
        let plain = body::Settings::default();
        Body {
            name: "Plain".to_owned(),
            description: "No resonances: the strings' sum with a gentle tilt.".to_owned(),
            low_corner: plain.low_corner,
            direct: plain.direct,
            modes: Vec::new(),
            peak: (plain.peak_centre, plain.peak_q, plain.peak_db),
            shelf: (plain.shelf_corner, plain.shelf_q, plain.shelf_db),
            gain_db: plain.gain_db,
        }
    }

    /// The body as the chain takes it; modes past [`MODES`] are left out.
    #[must_use]
    pub fn settings(&self) -> body::Settings {
        let mut modes = [Mode::default(); MODES];
        for (slot, mode) in modes.iter_mut().zip(&self.modes) {
            *slot = *mode;
        }
        body::Settings {
            low_corner: self.low_corner,
            peak_centre: self.peak.0,
            peak_q: self.peak.1,
            peak_db: self.peak.2,
            shelf_corner: self.shelf.0,
            shelf_q: self.shelf.1,
            shelf_db: self.shelf.2,
            gain_db: self.gain_db,
            direct: self.direct,
            modes,
            ..body::Settings::default()
        }
    }
}

/// One violin preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    /// The name, description and the violin it plays (`instrument`).
    pub identity: library::preset::Identity,
    pub author: String,
    pub tags: Vec<String>,
    /// The body, by its name in the model.
    pub body: String,
    /// Where the expression and the vibrato depth rest until a controller
    /// moves them, 0..1.
    pub expression: f32,
    pub vibrato: f32,
    /// The engine's settings.
    pub settings: Settings,
    /// The room it plays in: one of the library's, as a piano's.
    pub reverb: Reverb,
}

impl Preset {
    /// The engine's settings with the preset's body from `model`: the
    /// model's first when it has none of that name, the plain one when it
    /// has none at all.
    #[must_use]
    pub fn settings(&self, model: &Model) -> Settings {
        let body = model.bodies.iter().find(|body| body.name == self.body).or(model.bodies.first());
        let mut settings = self.settings;
        settings.chain.body = body.map_or_else(body::Settings::default, Body::settings);
        settings
    }

    /// Every scalar parameter of the preset.
    #[must_use]
    pub fn parameters(&self) -> Vec<Parameter> {
        table::parameters(&FIELDS, self)
    }

    /// The scalar parameter `identifier`, with its value and range.
    ///
    /// # Errors
    ///
    /// [`ParameterError::Unknown`] for an identifier that is not one of the scalar parameters.
    pub fn parameter(&self, identifier: &str) -> Result<Parameter, ParameterError> {
        table::parameter(&FIELDS, self, identifier)
    }

    /// Sets a scalar parameter. Values outside its range are rejected; a
    /// switch takes 0 or 1 and a choice its number.
    ///
    /// # Errors
    ///
    /// As [`table::set`].
    pub fn set(&mut self, identifier: &str, value: f32) -> Result<&mut Self, ParameterError> {
        table::set(&FIELDS, self, identifier, value)?;
        Ok(self)
    }
}

/// A field described by the keyed instruments' table.
fn shared(identifier: &'static str, get: fn(&Preset) -> f32, set: fn(&mut Preset, f32)) -> Field<Preset> {
    Field { identifier, get: Box::new(move |p| Some(get(p))), set: Box::new(set), own: None }
}

/// A field of the violin's own; its default is the default settings'.
fn own(
    identifier: &'static str,
    mut own: Own,
    get: fn(&Settings) -> f32,
    set: fn(&mut Settings, f32),
) -> Field<Preset> {
    own.default = get(&Settings::default());
    Field {
        identifier,
        get: Box::new(move |p| Some(get(&p.settings))),
        set: Box::new(move |p, v| set(&mut p.settings, v)),
        own: Some(own),
    }
}

/// A number of the settings, read and written as it is.
macro_rules! number {
    ($identifier:literal, $name:literal, $range:expr, $unit:literal, $($field:ident).+) => {
        own(
            $identifier,
            Own::new($name, $range, 0.0, $unit),
            |s| s.$($field).+ as f32,
            |s, v| s.$($field).+ = v.into(),
        )
    };
}

/// A choice among the values of a setting, by their place in `$values`.
macro_rules! choice {
    ($identifier:literal, $name:literal, $names:expr, $values:expr, $($field:ident).+) => {
        own(
            $identifier,
            Own::choice($name, &$names, 0.0),
            |s| $values.iter().position(|value| *value == s.$($field).+).unwrap_or(0) as f32,
            |s, v| {
                if let Some(value) = $values.get(v as usize) {
                    s.$($field).+ = *value;
                }
            },
        )
    };
}

/// A switch between two values of a setting, the first the off one.
macro_rules! switch {
    ($identifier:literal, $name:literal, $off:expr, $on:expr, $($field:ident).+) => {
        own(
            $identifier,
            Own::switch($name, false),
            |s| f32::from(u8::from(s.$($field).+ != $off)),
            |s, v| s.$($field).+ = if v == 0.0 { $off } else { $on },
        )
    };
}

/// The equaliser and the harmonic peaks as they are when switched on and
/// left alone.
const FLAT: Tone = Tone { low_db: 0.0, mid_db: 0.0, mid_hz: 1200.0, high_db: 0.0 };
const EVEN: Timbre = Timbre { harmonics: [2, 3], gains_db: [0.0; 2] };

/// The lowest string's open notes a player can tune it to, D♯3 to B3, and
/// the two intervals between neighbouring strings, in semitones.
const LOWEST: (i32, i32) = (51, 59);
const INTERVALS: [i32; 2] = [5, 7];

const PITCH_CLASSES: [(&str, &str); 12] = [
    ("c", "C"),
    ("c_sharp", "C♯"),
    ("d", "D"),
    ("d_sharp", "D♯"),
    ("e", "E"),
    ("f", "F"),
    ("f_sharp", "F♯"),
    ("g", "G"),
    ("g_sharp", "G♯"),
    ("a", "A"),
    ("a_sharp", "A♯"),
    ("b", "B"),
];
const NOTE_NAMES: [&str; 12] = ["C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B"];

/// The harmonic a resting finger sounds, as the choice numbers it: none,
/// the second, the third, the fourth.
fn harmonic(touch: Option<Touch>) -> f32 {
    match touch {
        None => 0.0,
        Some(touch) if touch.node == 0.5 => 1.0,
        Some(touch) if touch.node == 0.25 => 3.0,
        Some(_) => 2.0,
    }
}

/// Moves the strings from `string` up so that it sits `interval`
/// semitones over the one below.
fn set_interval(open: &mut [i32; crate::controller::STRINGS], string: usize, interval: i32) {
    let shift = interval - (open[string] - open[string - 1]);
    for note in &mut open[string..] {
        *note += shift;
    }
}

/// Every field, by the part of the instrument it belongs to.
static FIELDS: LazyLock<Vec<Field<Preset>>> = LazyLock::new(|| {
    let hand = |identifier, name, rest, get: fn(&Preset) -> f32, set: fn(&mut Preset, f32)| Field {
        identifier,
        get: Box::new(move |p| Some(get(p))),
        set: Box::new(set),
        own: Some(Own::new(name, (0.0, 1.0), rest, "")),
    };
    let mut fields = vec![
        // Where the hands rest.
        hand("expression", "Expression", 0.5, |p| p.expression, |p, v| p.expression = v),
        hand("vibrato_depth", "Vibrato Depth", 0.0, |p| p.vibrato, |p, v| p.vibrato = v),
        // The output and the room.
        shared("volume", |p| p.settings.room.volume_db, |p, v| p.settings.room.volume_db = v),
        shared("diapason", |p| p.settings.notes.master_tune as f32, |p, v| p.settings.notes.master_tune = v.into()),
        shared("reverb_switch", |p| f32::from(u8::from(p.reverb.on)), |p, v| p.reverb.on = v != 0.0),
        shared("reverb_mix", |p| p.reverb.mix_db, |p, v| p.reverb.mix_db = v),
        shared("reverb_duration", |p| p.reverb.duration, |p, v| p.reverb.duration = v),
        shared("room_dimensions", |p| p.reverb.size, |p, v| p.reverb.size = v),
        shared("reverb_pre_delay", |p| p.reverb.pre_delay, |p, v| p.reverb.pre_delay = v),
        shared("reverb_early_reflections", |p| p.reverb.early_reflections_db, |p, v| p.reverb.early_reflections_db = v),
        shared("reverb_tone", |p| p.reverb.tone, |p, v| p.reverb.tone = v),
        shared("reverb_highpass_cutoff", |p| p.reverb.highpass_hz, |p, v| p.reverb.highpass_hz = v),
        own(
            "pan",
            Own::new("Pan", (-0.99, 0.99), 0.0, ""),
            |s| s.room.side_gains[1] - s.room.side_gains[0],
            |s, v| s.room = s.room.pan(v),
        ),
        number!("ambience_reflections", "Early Reflections", (0.0, 1.0), "", room.early_reflections),
        number!("ambience_mix", "Ambience Mix", (0.0, 36.0), "%", room.room_mix),
        number!("ambience_time", "Ambience Time", (0.3, 0.7), "", room.room_time),
        // The bow.
        number!("bow_pressure", "Bow Pressure", (0.0, 1.0), "", controller.pressure),
        number!("bow_position", "Bow Position", (0.05, 0.17), "", bow_position),
        number!("bow_accent", "Pressure Accent", (0.0, 1.0), "", controller.accent),
        number!("attack_speed", "Attack Speed", (4.0, 10.0), "", controller.onset_fade),
        number!("rosin", "Rosin", (0.0, 1.0), "", rosin),
        number!("bow_noise", "Bow Noise", (0.0, 1.0), "", chain.bow_noise),
        number!("bow_wander", "Random Bow", (0.0, 1.0), "", controller.wander),
        number!("bow_compensation", "Bow Compensation", (0.0, 1.0), "", controller.compensation),
        own(
            "dynamic_transitions",
            Own::new("Dynamic Transitions", (0.0, 1.0), 0.0, ""),
            |s| s.controller.transitions,
            |s, v| {
                s.controller.transitions = v;
                s.notes.transitions = v;
            },
        ),
        choice!(
            "gesture",
            "Gesture",
            ["Expression", "Bipolar", "Bowing"],
            [Gesture::Expression, Gesture::Bipolar, Gesture::Bowing],
            controller.gesture
        ),
        number!("bowing_sensitivity", "Bowing Sensitivity", (0.0, 1.0), "", controller.sensitivity),
        choice!(
            "bow_lift",
            "Bow Lift",
            ["Off the string", "On the string"],
            [Lift::Lifted, Lift::OnString],
            controller.lift
        ),
        choice!("bow_start", "Bow Start", ["Down bow", "Up bow"], [-1.0, 1.0], controller.start),
        switch!("keep_bow_direction", "Keep Bow Direction", Strokes::Alternate, Strokes::Keep, controller.strokes),
        choice!(
            "attack_control",
            "Attack Control",
            ["Velocity, soft", "Velocity, hard", "Expression", "Velocity and expression"],
            [Attack::Soft, Attack::Hard, Attack::Expression, Attack::Mix],
            player.attack
        ),
        own(
            "staccato_time",
            Own::new("Staccato Time", (18.0, 31.0), 0.0, "ms"),
            |s| 1000.0 * s.controller.staccato,
            |s, v| {
                s.controller.staccato = v / 1000.0;
                s.player.slur_gap = f64::from(v) / 1000.0;
            },
        ),
        // The way of playing.
        choice!(
            "play_mode",
            "Play Mode",
            ["Bow", "Pizzicato", "Col legno"],
            [Play::Bow, Play::Plucked(Kind::Pizzicato), Play::Plucked(Kind::ColLegno)],
            play
        ),
        choice!(
            "lines",
            "Bow Polyphony",
            ["One line, strings damped", "One line, strings ring", "Double", "Double, held", "Auto"],
            [Lines::Crossing, Lines::Release, Lines::Double, Lines::Hold, Lines::Auto],
            lines
        ),
        choice!("string_pair", "Held Pair", ["G and D", "D and A", "A and E"], [0, 1, 2], pair),
        own(
            "chord_window",
            Own::new("Chord Window", (10.0, 31.0), 0.0, "ms"),
            |s| (1000.0 * s.player.chord_window) as f32,
            |s, v| s.player.chord_window = f64::from(v) / 1000.0,
        ),
        choice!(
            "muting",
            "String Muting",
            ["Within a semitone", "Within a tone", "But consonant notes", "Always"],
            [Muting::Within(1), Muting::Within(2), Muting::ExceptConsonant, Muting::Always],
            notes.muting
        ),
        choice!(
            "position",
            "Fingering",
            ["Middle position", "Near the bridge", "Near the nut"],
            [Position::Middle, Position::NearBridge, Position::NearNut],
            notes.position
        ),
        own(
            "harmonics",
            Own::choice("Harmonics", &["Off", "Second", "Third", "Fourth"], 0.0),
            |s| harmonic(s.touch),
            |s, v| {
                s.touch = match v as u32 {
                    0 => None,
                    1 => Some(Touch::on_node(2)),
                    2 => Some(Touch::on_node(3)),
                    _ => Some(Touch::quarter(4.0)),
                };
            },
        ),
        // The fourth harmonic's second path, as a part of the string; it
        // is the fourth's alone.
        own(
            "harmonics_control",
            Own::new("Fourth Harmonic Control", (1.0, 5.0), 4.0, ""),
            |s| s.touch.filter(|touch| touch.node == 0.25).map_or(4.0, |touch| (1.0 / touch.length) as f32),
            |s, v| {
                if harmonic(s.touch) == 3.0 {
                    s.touch = Some(Touch::quarter(f64::from(v)));
                }
            },
        ),
        choice!(
            "tremolo",
            "Tremolo",
            ["Off", "Slow", "Fast"],
            [None, Some(Speed::Slow), Some(Speed::Fast)],
            tremolo.speed
        ),
        choice!(
            "tremolo_pace",
            "Tremolo Pace",
            ["In Hz", "By the beat", "By the beat, accented"],
            [Pace::Hz, Pace::Beat, Pace::BeatAccented],
            tremolo.pace
        ),
        number!("tremolo_speed", "Tremolo Least Speed", (5.0, 11.0), "Hz", tremolo.least),
        switch!("sordino", "Sordino", Mute::Off, Mute::On, chain.mute),
        choice!(
            "strings_model",
            "Strings",
            ["Four strings", "One string"],
            [StringModel::Four, StringModel::Single],
            controller.string_model
        ),
        number!("pluck_tone", "Pluck Tone", (0.0, 1.0), "", pluck.tone),
        number!("pluck_interference", "Fingerboard Interference", (-1.0, 1.0), "", pluck.interference),
        choice!(
            "pluck_crossing",
            "Plucked Strings",
            ["Ring on", "Damped"],
            [Crossing::Rings, Crossing::Damped],
            pluck.crossing
        ),
        choice!(
            "pluck_strength",
            "Pluck Strength",
            ["Velocity", "Expression"],
            [Strength::Velocity, Strength::Expression],
            pluck.strength
        ),
        // The strings and the tone.
        number!("string_resonance", "String Resonance", (0.0, 1.0), "", string_resonance),
        number!("open_strings", "Open Strings", (0.0, 1.0), "", chain.open_strings),
        own(
            "tone_switch",
            Own::switch("Equaliser", false),
            |s| f32::from(u8::from(s.chain.tone.is_some())),
            |s, v| s.chain.tone = (v != 0.0).then(|| s.chain.tone.unwrap_or(FLAT)),
        ),
        own(
            "tone_low",
            Own::new("Low", (-10.0, 10.0), 0.0, "dB"),
            |s| s.chain.tone.unwrap_or(FLAT).low_db as f32,
            |s, v| s.chain.tone.get_or_insert(FLAT).low_db = v.into(),
        ),
        own(
            "tone_mid",
            Own::new("Mid", (-10.0, 10.0), 0.0, "dB"),
            |s| s.chain.tone.unwrap_or(FLAT).mid_db as f32,
            |s, v| s.chain.tone.get_or_insert(FLAT).mid_db = v.into(),
        ),
        own(
            "tone_mid_frequency",
            Own::new("Mid Frequency", (396.0, 3780.0), 0.0, "Hz"),
            |s| s.chain.tone.unwrap_or(FLAT).mid_hz as f32,
            |s, v| s.chain.tone.get_or_insert(FLAT).mid_hz = v.into(),
        ),
        own(
            "tone_high",
            Own::new("High", (-10.0, 10.0), 0.0, "dB"),
            |s| s.chain.tone.unwrap_or(FLAT).high_db as f32,
            |s, v| s.chain.tone.get_or_insert(FLAT).high_db = v.into(),
        ),
        own(
            "timbre_switch",
            Own::switch("Harmonic Peaks", false),
            |s| f32::from(u8::from(s.chain.timbre.is_some())),
            |s, v| s.chain.timbre = (v != 0.0).then(|| s.chain.timbre.unwrap_or(EVEN)),
        ),
    ];
    for (slot, letter) in ["a", "b"].into_iter().enumerate() {
        let letter_name = letter.to_uppercase();
        fields.push(Field {
            identifier: format!("timbre_{letter}").leak(),
            get: Box::new(move |p| Some(f32::from(p.settings.chain.timbre.unwrap_or(EVEN).harmonics[slot]))),
            set: Box::new(move |p, v| p.settings.chain.timbre.get_or_insert(EVEN).harmonics[slot] = v as u8),
            own: Some(Own::count(format!("Harmonic {letter_name}"), (1.0, 6.0), EVEN.harmonics[slot].into(), "")),
        });
        fields.push(Field {
            identifier: format!("timbre_{letter}_gain").leak(),
            get: Box::new(move |p| Some(p.settings.chain.timbre.unwrap_or(EVEN).gains_db[slot] as f32)),
            set: Box::new(move |p, v| p.settings.chain.timbre.get_or_insert(EVEN).gains_db[slot] = v.into()),
            own: Some(Own::new(format!("Harmonic {letter_name} Gain"), (-8.0, 8.0), 0.0, "dB")),
        });
    }
    fields.extend([
        // The left hand.
        number!("vibrato_rate", "Vibrato Rate", (3.0, 9.0), "Hz", notes.vibrato_rate),
        number!("vibrato_random", "Vibrato Wander", (0.0, 20.0), "", notes.vibrato_random),
        own(
            "vibrato_fade",
            Own::new("Vibrato Fade In", (100.0, 1000.0), 0.0, "ms"),
            |s| 1000.0 * s.notes.vibrato_fade,
            |s, v| s.notes.vibrato_fade = v / 1000.0,
        ),
        number!("random_finger", "Random Finger", (0.0, 1.0), "", notes.random_finger),
        choice!(
            "legato",
            "Wide Slurs",
            ["Off", "From a fourth", "From a fifth"],
            [Legato::Off, Legato::FromFourth, Legato::FromFifth],
            notes.legato
        ),
        // The longest glide, 1..4; under 1 no slur glides.
        own(
            "portamento",
            Own::new("Portamento", (0.0, 4.0), 0.0, ""),
            |s| s.notes.portamento.unwrap_or(0.0),
            |s, v| s.notes.portamento = (v > 0.0).then_some(v.max(1.0)),
        ),
        own(
            "glide_split",
            Own::new("Glide Split", (5.0, 95.0), 0.0, "%"),
            |s| 100.0 * s.notes.glide_split[0],
            |s, v| s.notes.glide_split = [v / 100.0, 1.0 - v / 100.0],
        ),
        // What sets a glide's speed, and the time when it is not the velocity.
        own(
            "glide_control",
            Own::choice("Glide Control", &["Velocity", "Time"], 0.0),
            |s| f32::from(u8::from(s.notes.glide_by != GlideBy::Velocity)),
            |s, v| {
                s.notes.glide_by = match (v as u32, s.notes.glide_by) {
                    (0, _) => GlideBy::Velocity,
                    (_, GlideBy::Velocity) => GlideBy::Time(0.0),
                    (_, timed) => timed,
                };
            },
        ),
        own(
            "glide_time",
            Own::new("Glide Time", (0.0, 1.0), 0.0, ""),
            |s| if let GlideBy::Time(time) = s.notes.glide_by { time } else { 0.0 },
            |s, v| {
                if s.notes.glide_by != GlideBy::Velocity {
                    s.notes.glide_by = GlideBy::Time(v);
                }
            },
        ),
        // The tuning.
        own(
            "transpose",
            Own::count("Transpose", (-12.0, 24.0), 0.0, "semitones"),
            |s| f32::from(s.player.transpose),
            |s, v| s.player.transpose = v as i8,
        ),
        number!("stretch", "Temperament Stretch", (-100.0, 100.0), "cents", notes.stretch),
        own(
            "bend_down",
            Own::new("Bend Down", (0.0, 48.0), 0.0, "semitones"),
            |s| s.notes.bend_range[0],
            |s, v| {
                s.notes.bend_range[0] = v;
            },
        ),
        own(
            "bend_up",
            Own::new("Bend Up", (0.0, 48.0), 0.0, "semitones"),
            |s| s.notes.bend_range[1],
            |s, v| {
                s.notes.bend_range[1] = v;
            },
        ),
        // The lowest string's open note; the others keep their intervals.
        own(
            "lowest_string",
            Own::count("Lowest String", (LOWEST.0 as f32, LOWEST.1 as f32), 0.0, ""),
            |s| s.notes.open[0] as f32,
            |s, v| {
                let shift = v as i32 - s.notes.open[0];
                s.notes.open = s.notes.open.map(|open| open + shift);
            },
        ),
    ]);
    for (string, name) in [(1, "G to D"), (2, "D to A"), (3, "A to E")] {
        fields.push(Field {
            identifier: format!("string_interval_{string}").leak(),
            get: Box::new(move |p| {
                let open = p.settings.notes.open;
                Some(INTERVALS.iter().position(|i| *i == open[string] - open[string - 1]).unwrap_or(1) as f32)
            }),
            set: Box::new(move |p, v| {
                if let Some(interval) = INTERVALS.get(v as usize) {
                    set_interval(&mut p.settings.notes.open, string, *interval);
                }
            }),
            own: Some(Own::choice(format!("Interval {name}"), &["Fourth", "Fifth"], 1.0)),
        });
    }
    for (class, (part, name)) in PITCH_CLASSES.into_iter().enumerate() {
        fields.push(Field {
            identifier: format!("micro_{part}").leak(),
            get: Box::new(move |p| Some(f32::from(u8::from(p.settings.notes.micro.on[class])))),
            set: Box::new(move |p, v| p.settings.notes.micro.on[class] = v != 0.0),
            own: Some(Own::switch(format!("Micro Tuning {name}"), false)),
        });
        fields.push(Field {
            identifier: format!("micro_{part}_cents").leak(),
            get: Box::new(move |p| Some(p.settings.notes.micro.cents[class])),
            set: Box::new(move |p, v| p.settings.notes.micro.cents[class] = v),
            own: Some(Own::new(format!("Micro Tuning {name} Cents"), (-100.0, 100.0), -50.0, "cents")),
        });
    }
    fields.extend([
        own(
            "micro_root",
            Own::choice("Micro Tuning Root", &NOTE_NAMES, 0.0),
            |s| s.notes.micro.root as f32,
            |s, v| s.notes.micro.root = v as usize,
        ),
        // What plays it. A channel of 0 is any.
        choice!("midi_profile", "MIDI Profile", ["Standard", "MPE"], [Profile::Standard, Profile::Mpe], profile),
        own(
            "midi_channel",
            Own::count("MIDI Channel", (0.0, 16.0), 0.0, ""),
            |s| f32::from(s.player.channel.unwrap_or(0)),
            |s, v| s.player.channel = Some(v as u8).filter(|channel| *channel > 0),
        ),
        choice!(
            "pedal",
            "Sustain Pedal While Bowing",
            ["Bow change", "Tremolo"],
            [PedalKeys::BowChange, PedalKeys::Tremolo],
            player.pedal_keys
        ),
        own(
            "breath_switch",
            Own::switch("Breath Controller", false),
            |s| f32::from(u8::from(s.player.breath.is_some())),
            |s, v| s.player.breath = (v != 0.0).then(|| s.player.breath.unwrap_or_default()),
        ),
        own(
            "breath_sensitivity",
            Own::new("Breath Attack Sensitivity", (1.0, 4.0), Breath::default().sensitivity, ""),
            |s| s.player.breath.unwrap_or_default().sensitivity,
            |s, v| {
                if let Some(breath) = &mut s.player.breath {
                    breath.sensitivity = v;
                }
            },
        ),
        // The key switches: off, or the octave whose twelve keys switch.
        own(
            "key_switches",
            Own::choice("Key Switches", &["Off", "C−2", "C−1", "C0", "C1"], 0.0),
            |s| s.keys.lowest.map_or(0.0, |lowest| f32::from(lowest / 12 + 1)),
            |s, v| s.keys.lowest = (v as u8).checked_sub(1).map(|octave| 12 * octave),
        ),
        number!("key_switch_remap", "Key Switch Velocity Remap", (0.0, 1.0), "", keys.remap),
        own(
            "key_switch_channel",
            Own::count("Key Switch Channel", (0.0, 16.0), 0.0, ""),
            |s| f32::from(s.keys.channel.unwrap_or(0)),
            |s, v| s.keys.channel = Some(v as u8).filter(|channel| *channel > 0),
        ),
        choice!("key_switch_page", "Key Switch Page", ["First", "Second"], [Page::First, Page::Second], keys.page),
        choice!(
            "key_switch_bow",
            "Bow Key",
            ["Tremolo", "Bow change", "Next note"],
            [BowKey::Tremolo, BowKey::Change, BowKey::NextNote],
            keys.bow
        ),
        switch!("key_switch_micro", "Micro Tuning Keys", false, true, keys.micro),
        switch!("key_switch_micro_reset", "Micro Tuning Keys Reset", false, true, keys.micro_reset),
    ]);
    fields
});

#[cfg(test)]
mod tests {
    use super::*;

    fn preset() -> Preset {
        Preset {
            identity: library::preset::Identity {
                name: "Test".to_owned(),
                description: String::new(),
                instrument: "violin".to_owned(),
                variant: String::new(),
                extra: String::new(),
            },
            author: String::new(),
            tags: Vec::new(),
            body: "Plain".to_owned(),
            expression: 0.5,
            vibrato: 0.0,
            settings: Settings::default(),
            reverb: Reverb {
                on: false,
                room: String::new(),
                mix_db: 0.0,
                size: 10.0,
                duration: 1.0,
                pre_delay: 0.0,
                early_reflections_db: 0.0,
                tone: 0.0,
                highpass_hz: 20.0,
            },
        }
    }

    #[test]
    fn every_shared_field_is_in_the_keyed_table() {
        assert_eq!(table::undescribed(&FIELDS), [""; 0]);
    }

    #[test]
    fn a_default_preset_sits_at_every_default_inside_its_range() {
        for p in preset().parameters() {
            assert!((p.min..=p.max).contains(&p.value), "{} = {} outside {}..{}", p.identifier, p.value, p.min, p.max);
            if !["volume", "diapason"].contains(&p.identifier)
                && !p.identifier.starts_with("reverb")
                && p.identifier != "room_dimensions"
            {
                assert_eq!(p.value, p.default, "{}", p.identifier);
            }
        }
    }

    #[test]
    fn every_parameter_reads_back_what_was_set() {
        let start = preset();
        for p in start.parameters() {
            for value in [p.min, p.max] {
                let mut preset = start.clone();
                // The settings that only act with another one on.
                preset
                    .set("harmonics", 3.0)
                    .unwrap()
                    .set("breath_switch", 1.0)
                    .unwrap()
                    .set("glide_control", 1.0)
                    .unwrap();
                preset.set(p.identifier, value).unwrap();
                let read = preset.parameter(p.identifier).unwrap().value;
                // Under 1 the portamento is off, which reads 0; from there it is at least 1.
                let expected = if p.identifier == "portamento" && value > 0.0 { value.max(1.0) } else { value };
                assert!((read - expected).abs() < 1e-4, "{} set to {value} reads {read}", p.identifier);
            }
        }
    }

    #[test]
    fn the_strings_keep_their_intervals_when_the_lowest_is_tuned() {
        let mut preset = preset();
        preset.set("lowest_string", 53.0).unwrap().set("string_interval_2", 0.0).unwrap();
        assert_eq!(preset.settings.notes.open, [53, 60, 65, 72]);
    }

    #[test]
    fn a_preset_takes_its_body_from_the_model() {
        let ringing = Body {
            name: "Ringing".to_owned(),
            direct: 0.2,
            modes: vec![Mode { hz: 440.0, q: 20.0, level: 2.0 }],
            ..Body::plain()
        };
        let model = Model {
            identity: library::instrument::Identity { name: "violin".to_owned(), variant: String::new() },
            display_name: "Violin".to_owned(),
            description: String::new(),
            bodies: vec![Body::plain(), ringing],
        };
        let mut preset = preset();
        assert_eq!(preset.settings(&model).chain.body, body::Settings::default());
        preset.body = "Ringing".to_owned();
        let body = preset.settings(&model).chain.body;
        assert_eq!((body.direct, body.modes[0].hz, body.modes[1].level), (0.2, 440.0, 0.0));
        // A stored preset does not hold the body, and reads back as it was.
        let text = ron::ser::to_string(&preset).unwrap();
        assert_eq!(ron::from_str::<Preset>(&text).unwrap(), preset);
    }
}
