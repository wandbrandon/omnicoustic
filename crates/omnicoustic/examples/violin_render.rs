//! Renders a MIDI file through the violin engine to a 44.1 kHz stereo
//! float WAV, to compare with the reference's render of the same file.
//!
//!   cargo run --release -p omnicoustic --example violin_render -- IN.mid OUT.wav [--tail 2.0] [--host-block 256] [--seed 1] [--feed OUT.f32] [--settings FILE] [--body NAME]
//!
//! `--host-block N` delivers the controllers and the wheel as the host of
//! the reference render does: of each one's messages inside a block of N
//! frames only the last arrives, at the block's first frame. Without it
//! every message arrives at its own frame. The instrument's activity
//! meter reads its output once per block of N frames, 256 without it.
//!
//! `--seed N` starts the instrument's random wander (the bow, the fingers,
//! the hiss) somewhere else: two seeds differ as two takes do.
//!
//! `--feed OUT.f32` also writes what the chain after the strings is fed,
//! fourteen float32 per frame in the order of `violin::chain::Input::to_row`, to set beside
//! a recording of the reference's chain.
//!
//! `--settings FILE` changes the settings while the file plays, as
//! `fixtures/midi/violin.settings.tsv` lists them: per line a time in
//! seconds and, tab-separated, the `name=value` settings that differ from
//! the defaults from then on, under the reference instrument's parameter
//! names. A setting the engine does not have yet is reported and left at
//! its default.
//!
//! `--body NAME` gives the instrument that body of the library's violin
//! (`Classic`, `Bright`, `Dark`); without it the body is the plain one,
//! which is what the reference's DRY body is compared with.
use omnicoustic::cli::Args;
use omnicoustic::{Audio, MidiFile};
use std::collections::BTreeMap;
use violin::chain::{Mute, Timbre, Tone};
use violin::controller::{Gesture, Lift, Pace, Speed, StringModel, Strokes};
use violin::hand::{Muting, Position};
use violin::instrument::{Lines, Profile, Settings, Violin};
use violin::keys::{BowKey, Page};
use violin::notes::{GlideBy, Legato, Micro, Single};
use violin::player::{Attack, PedalKeys};
use violin::pluck::{Crossing, Kind, Play, Strength};
use violin::preset::Model;
use violin::room;
use violin::string::Touch;

const RATE: u32 = 44_100;

/// What the violin plays of a MIDI file.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Message {
    /// A key down on a channel, 1..16, at a velocity.
    NoteOn(u8, u8, u8),
    /// A key up on a channel.
    NoteOff(u8, u8),
    /// What a channel, 1..16, sends besides its keys.
    Sent(u8, Sent),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sent {
    Expression(u8),
    Vibrato(u8),
    /// The wheel, −1..1.
    Bend(f32),
    /// The sustain pedal.
    Sustain(bool),
    /// A controller the reference maps to one of its settings: main
    /// volume (7), pan (10), vibrato rate (19) or reverb mix (90).
    Setting(u8, u8),
}

impl Message {
    fn read(bytes: &[u8]) -> Option<Message> {
        let channel = (bytes.first()? & 0x0f) + 1;
        match (bytes.first()? & 0xf0, bytes.get(1).copied(), bytes.get(2).copied()) {
            (0x90, Some(key), Some(velocity)) if velocity > 0 => Some(Message::NoteOn(channel, key, velocity)),
            (0x80 | 0x90, Some(key), _) => Some(Message::NoteOff(channel, key)),
            (0xb0, Some(11), Some(value)) => Some(Message::Sent(channel, Sent::Expression(value))),
            (0xb0, Some(1), Some(value)) => Some(Message::Sent(channel, Sent::Vibrato(value))),
            (0xb0, Some(64), Some(value)) => Some(Message::Sent(channel, Sent::Sustain(value >= 64))),
            (0xb0, Some(number @ (7 | 10 | 19 | 90)), Some(value)) => {
                Some(Message::Sent(channel, Sent::Setting(number, value)))
            }
            (0xe0, Some(low), Some(high)) => {
                let raw = i32::from(high) << 7 | i32::from(low);
                Some(Message::Sent(channel, Sent::Bend((raw - 8192) as f32 / 8192.0)))
            }
            _ => None,
        }
    }

    /// The channel and controller a host merges this message with, if it
    /// is one.
    fn controller(self) -> Option<(u8, u8)> {
        let Message::Sent(channel, sent) = self else {
            return None;
        };
        let number = match sent {
            Sent::Expression(_) => 11,
            Sent::Vibrato(_) => 1,
            Sent::Bend(_) => 0,
            Sent::Sustain(_) => 64,
            Sent::Setting(number, _) => number,
        };
        Some((channel, number))
    }

    fn play(self, violin: &mut Violin) {
        match self {
            Message::NoteOn(channel, key, velocity) => violin.key_down(channel, key, velocity),
            Message::NoteOff(channel, key) => violin.key_up(channel, key),
            Message::Sent(channel, Sent::Bend(value)) => violin.bend(channel, value),
            Message::Sent(channel, _) if !violin.hears(channel) => {}
            Message::Sent(_, Sent::Expression(value)) => violin.player().expression(value),
            Message::Sent(_, Sent::Vibrato(value)) => violin.player().vibrato(value),
            Message::Sent(_, Sent::Sustain(down)) => violin.player().sustain(down),
            Message::Sent(_, Sent::Setting(number, value)) => {
                // The controller's value is the setting's position in its
                // range.
                let x = f32::from(value) / 127.0;
                let mut s = *violin.settings();
                match number {
                    7 => s.room.volume_db = room::Settings::volume_at(x),
                    10 => s.room = s.room.pan(1.98 * x - 0.99),
                    19 => s.notes.vibrato_rate = 3.0 + 6.0 * x,
                    _ => s.room.room_mix = 36.0 * x,
                }
                violin.set_settings(s);
            }
        }
    }
}

/// The frame each message arrives at. The reference host times a note at
/// `⌊t·rate⌋` in single precision; with `host_block` it keeps the last
/// message of each controller in a block and sends it at the block's start.
fn schedule(timed: Vec<(f64, Message)>, host_block: Option<u64>) -> Vec<(u64, Message)> {
    let mut merged: BTreeMap<(u64, (u8, u8)), Message> = BTreeMap::new();
    let mut out = Vec::with_capacity(timed.len());
    for (seconds, message) in timed {
        let frame = (seconds as f32 * RATE as f32).floor() as u64;
        match (host_block, message.controller()) {
            (Some(block), Some(controller)) => {
                merged.insert((frame / block * block, controller), message);
            }
            _ => out.push((frame, message)),
        }
    }
    out.extend(merged.into_iter().map(|((frame, _), message)| (frame, message)));
    // Controllers first within a frame: the host hands them over before
    // the block's notes.
    out.sort_by_key(|&(frame, message)| (frame, message.controller().is_none()));
    out
}

/// The reference's equaliser and harmonic peaks as they are when switched
/// on and left alone.
const FLAT: Tone = Tone { low_db: 0.0, mid_db: 0.0, mid_hz: 1200.0, high_db: 0.0 };
const PLAIN: Timbre = Timbre { harmonics: [2, 3], gains_db: [0.0; 2] };

/// Sets the reference instrument's parameter `name` to `value` in our
/// settings; `false` when the engine has no such setting yet.
fn set(s: &mut Settings, name: &str, value: &str) -> bool {
    let number = value.parse::<f32>().ok();
    match (name, value, number) {
        ("gesture_mode", "Bipolar", _) => s.controller.gesture = Gesture::Bipolar,
        ("gesture_mode", "Bowing", _) => s.controller.gesture = Gesture::Bowing,
        ("bowing_sensitivity", _, Some(v)) => s.controller.sensitivity = v,
        ("advanced_legato", "OFF", _) => s.notes.legato = Legato::Off,
        ("advanced_legato", "From 5th", _) => s.notes.legato = Legato::FromFifth,
        ("strings_model", "Virtual Adaptive Resizing (Mono)", _) => s.controller.string_model = StringModel::Single,
        // Settings that leave the reference's own render as it was: the
        // pan type and where the main volume sits only matter with its
        // room simulator, which this engine does not have; a phrase
        // rendered with the note-off velocity, the wind controller's
        // release or the expression's release muting on and off came out
        // the same (the first two sample for sample); the breath's
        // high-resolution threshold only acts on a 14-bit controller, and
        // the scale switch only on the reference's key switches.
        (
            "cavit_scale_ultimate"
            | "sustain_ramp"
            | "manual_bowing"
            | "breath_ctrl_hi_res_threshold"
            | "pan_pot_type"
            | "main_volume_processing"
            | "note_off_velocity_if_supported"
            | "wind_controller_release_mode"
            | "expression_string_release_muting",
            _,
            _,
        ) => {}
        ("breath_ctrl_mode", "ON", _) => {
            s.player.breath.get_or_insert_default();
        }
        ("breath_ctrl_attack_sens", _, Some(v)) => s.player.breath.get_or_insert_default().sensitivity = v,
        ("tremolo", "Slow", _) => s.tremolo.speed = Some(Speed::Slow),
        ("tremolo", "Fast", _) => s.tremolo.speed = Some(Speed::Fast),
        ("tremolo_mode", "Hz", _) => s.tremolo.pace = Pace::Hz,
        ("tremolo_mode", "Sync", _) => s.tremolo.pace = Pace::Beat,
        ("tremolo_mode", "Sync/Acc", _) => s.tremolo.pace = Pace::BeatAccented,
        ("tremolo_min_speed", _, Some(v)) => s.tremolo.least = v,
        ("bow_polyphony", "Mono Poly Release", _) => s.lines = Lines::Release,
        ("bow_polyphony", "Double", _) => s.lines = Lines::Double,
        ("bow_polyphony", "Double/Hold", _) => s.lines = Lines::Hold,
        ("bow_polyphony", "Auto", _) => s.lines = Lines::Auto,
        // The pair of strings, counted from the top string as 1.
        ("double_hold_string_selection", "Strings 4-3", _) => s.pair = 0,
        ("double_hold_string_selection", "Strings 3-2", _) => s.pair = 1,
        ("double_hold_string_selection", "Strings 2-1", _) => s.pair = 2,
        // The key switches.
        ("ks_octave", "C -2" | "C -1" | "C 0" | "C 1", _) => {
            let octave = ["C -2", "C -1", "C 0", "C 1"].iter().position(|&name| name == value).unwrap_or(0);
            s.keys.lowest = Some(12 * octave as u8);
        }
        ("ks_velocity_remap", _, Some(v)) => s.keys.remap = v,
        ("ks_midi_channel", _, Some(v)) => s.keys.channel = Some(v as u8),
        ("key_switches_page_switch", "Page 2", _) => s.keys.page = Page::Second,
        ("manual_bowing_keyswitch", "Bow Change", _) => s.keys.bow = BowKey::Change,
        ("manual_bowing_keyswitch", "Next Note", _) => s.keys.bow = BowKey::NextNote,
        ("micro_tuning_ks", "ON", _) => s.keys.micro = true,
        ("reset_micro_tuning_ks", "OFF", _) => s.keys.micro_reset = false,
        ("auto_poly_detection_time", _, Some(v)) => s.player.chord_window = f64::from(v) / 1000.0,
        ("mono_crossstring_muting", "1 sem", _) => s.notes.muting = Muting::Within(1),
        ("mono_crossstring_muting", "Exclude Harm", _) => s.notes.muting = Muting::ExceptConsonant,
        ("mono_crossstring_muting", "All", _) => s.notes.muting = Muting::Always,
        ("alternate_fingering", "Near the Bridge", _) => s.notes.position = Position::NearBridge,
        ("alternate_fingering", "Near the Nut + Open", _) => s.notes.position = Position::NearNut,
        ("bow_start", "Up Bow", _) => s.controller.start = 1.0,
        ("keep_bow_direction", "ON", _) => s.controller.strokes = Strokes::Keep,
        ("bow_lift", "On String", _) => s.controller.lift = Lift::OnString,
        ("bow_pressure", _, Some(v)) => s.controller.pressure = v,
        ("bow_pressure_accent", _, Some(v)) => s.controller.accent = v,
        ("attack_ramp_speed", _, Some(v)) => s.controller.onset_fade = v,
        ("interactive_bow_compensation", _, Some(v)) => s.controller.compensation = v,
        ("random_bow_amount", _, Some(v)) => s.controller.wander = v,
        ("dynamic_transitions", _, Some(v)) => {
            s.controller.transitions = v;
            s.notes.transitions = v;
        }
        ("staccato_interval_time", _, Some(v)) => {
            s.controller.staccato = v / 1000.0;
            s.player.slur_gap = f64::from(v) / 1000.0;
        }
        // The bow plays a hundredth further out than the setting.
        ("bow_pizz_position", _, Some(v)) => s.bow_position = f64::from(v) + 0.01,
        ("rosin", _, Some(v)) => s.rosin = v,
        ("bow_noise", _, Some(v)) => s.chain.bow_noise = v,
        ("string_resonance", _, Some(v)) => s.string_resonance = f64::from(v),
        ("open_strings", _, Some(v)) => s.chain.open_strings = v,
        ("random_finger", _, Some(v)) => s.notes.random_finger = v,
        ("vibrato_rate_hz", _, Some(v)) => s.notes.vibrato_rate = v,
        ("vibr_rand_rate", _, Some(v)) => s.notes.vibrato_random = v,
        ("vibrato_fade_in_ms", _, Some(v)) => s.notes.vibrato_fade = v / 1000.0,
        ("portamento_max_time", "OFF", _) => s.notes.portamento = None,
        ("portamento_max_time", _, Some(v)) => s.notes.portamento = Some(v),
        // The part of a glide before the hand shifts, in per cent; the rest comes after.
        ("portamsplit_ratio", _, Some(v)) => s.notes.glide_split = [v / 100.0, 1.0 - v / 100.0],
        ("portamento_control", "CC", _) => {
            if s.notes.glide_by == GlideBy::Velocity {
                s.notes.glide_by = GlideBy::Time(0.0);
            }
        }
        ("portamento_time", _, Some(v)) => s.notes.glide_by = GlideBy::Time(v),
        ("attack_control", "Vel. Hard", _) => s.player.attack = Attack::Hard,
        ("attack_control", "Expression", _) => s.player.attack = Attack::Expression,
        ("attack_control", "Mix Vel. Expr.", _) => s.player.attack = Attack::Mix,
        ("string_tuning", _, _) => {
            let names = ["D#2", "E2", "F2", "F#2", "G2", "G#2", "A2", "A#2", "B2"];
            let Some(at) = names.iter().position(|&n| n == value) else { return false };
            let shift = 51 + at as i32 - s.notes.open[0];
            s.notes.open = s.notes.open.map(|open| open + shift);
        }
        ("strings_3_4_interval" | "strings_2_3_interval" | "strings_1_2_interval", "4th" | "5th", _) => {
            let upper = ["strings_3_4_interval", "strings_2_3_interval", "strings_1_2_interval"]
                .iter()
                .position(|&n| n == name)
                .map_or(1, |pair| pair + 1);
            let interval = if value == "4th" { 5 } else { 7 };
            let shift = interval - (s.notes.open[upper] - s.notes.open[upper - 1]);
            for open in &mut s.notes.open[upper..] {
                *open += shift;
            }
        }
        ("midi_channel", _, Some(v)) => s.player.channel = Some(v as u8),
        ("manual_bowing_sustain_note", "Tremolo", _) => s.player.pedal_keys = PedalKeys::Tremolo,
        ("midi_profile", "MPE", _) => s.profile = Profile::Mpe,
        ("temperament", _, Some(v)) => s.notes.stretch = v,
        ("transpose", _, Some(v)) => s.player.transpose = v as i8,
        ("master_tune", _, Some(v)) => s.notes.master_tune = f64::from(v),
        ("pitch_bend_up", _, Some(v)) => s.notes.bend_range[1] = v,
        ("pitch_bend_down", _, Some(v)) => s.notes.bend_range[0] = v,
        ("harmonics", "2", _) => s.touch = Some(Touch::on_node(2)),
        ("harmonics", "3", _) => s.touch = Some(Touch::on_node(3)),
        ("harmonics", "4 Control", _) => {
            s.touch.get_or_insert(Touch::quarter(4.0));
        }
        ("harmonics_4_control", _, Some(v)) => s.touch = Some(Touch::quarter(f64::from(v))),
        ("play_mode", "Pizzicato", _) => s.play = Play::Plucked(Kind::Pizzicato),
        ("play_mode", "Col Legno", _) => s.play = Play::Plucked(Kind::ColLegno),
        ("pizz_c_legno_poly", "Mono String Crossing", _) => s.pluck.crossing = Crossing::Damped,
        ("pizz_c_legno_control", "Expression", _) => s.pluck.strength = Strength::Expression,
        ("pizz_c_legno_tone", _, Some(v)) => s.pluck.tone = v,
        ("pizzicato_fingerboard_interference", _, Some(v)) => s.pluck.interference = v,
        ("sordino", "ON", _) => s.chain.mute = Mute::On,
        ("eq_enabled", "ON", _) => {
            s.chain.tone.get_or_insert(FLAT);
        }
        ("eq_low_gain_db", _, Some(v)) => s.chain.tone.get_or_insert(FLAT).low_db = f64::from(v),
        ("eq_mid_gain_db", _, Some(v)) => s.chain.tone.get_or_insert(FLAT).mid_db = f64::from(v),
        ("eq_mid_freq_hz", _, Some(v)) => s.chain.tone.get_or_insert(FLAT).mid_hz = f64::from(v),
        ("eq_high_gain_db", _, Some(v)) => s.chain.tone.get_or_insert(FLAT).high_db = f64::from(v),
        ("timbral_correction", "ON", _) => {
            s.chain.timbre.get_or_insert(PLAIN);
        }
        ("harmonic_a_gain_db", _, Some(v)) => s.chain.timbre.get_or_insert(PLAIN).gains_db[0] = f64::from(v),
        ("harmonic_b_gain_db", _, Some(v)) => s.chain.timbre.get_or_insert(PLAIN).gains_db[1] = f64::from(v),
        ("harm_a", _, Some(v)) => s.chain.timbre.get_or_insert(PLAIN).harmonics[0] = v as u8,
        ("harm_b", _, Some(v)) => s.chain.timbre.get_or_insert(PLAIN).harmonics[1] = v as u8,
        ("pan_pot", _, Some(v)) => s.room = s.room.pan(v / 100.0),
        ("early_reflection_gain", _, Some(v)) => s.room.early_reflections = v,
        ("reverb_mix", _, Some(v)) => s.room.room_mix = v,
        ("reverb_time_s", _, Some(v)) => s.room.room_time = v,
        _ => return false,
    }
    true
}

/// Sets a pitch class's micro tuning, `micro_tuning_<class>` (ON or OFF)
/// or `micro_tuning_<class>_value` (cents).
fn set_micro(micro: &mut Micro, name: &str, value: &str) -> bool {
    const CLASSES: [&str; 12] =
        ["c", "c_sharp", "d", "d_sharp", "e", "f", "f_sharp", "g", "g_sharp", "a", "a_sharp", "b"];
    let Some(rest) = name.strip_prefix("micro_tuning_") else { return false };
    let (class, cents) = match rest.strip_suffix("_value") {
        Some(class) => (class, true),
        None => (rest, false),
    };
    let Some(at) = CLASSES.iter().position(|&c| c == class) else { return false };
    match (cents, value.parse::<f32>()) {
        (true, Ok(v)) => micro.cents[at] = v,
        (false, _) => micro.on[at] = value == "ON",
        (true, Err(_)) => return false,
    }
    true
}

/// The settings file's parts: the frame each starts at and its fields,
/// `name=value` in the reference's names.
fn parts(path: &str) -> Result<Vec<(u64, Vec<String>)>, Box<dyn std::error::Error>> {
    let mut out = Vec::new();
    for line in std::fs::read_to_string(path)?.lines() {
        let mut fields = line.split('\t');
        let seconds: f64 = fields.next().ok_or("a settings line without a time")?.parse()?;
        out.push(((seconds * f64::from(RATE)).round() as u64, fields.map(str::to_owned).collect()));
    }
    Ok(out)
}

/// The value of the field `name`.
fn field<'a>(fields: &'a [String], name: &str) -> Option<&'a str> {
    fields.iter().find_map(|field| field.strip_prefix(name)?.strip_prefix('='))
}

/// The settings `fields` ask for, from `start`; the fields this engine
/// does not have are returned beside them.
fn settings_of(fields: &[String], start: Settings) -> Result<(Settings, Vec<String>), Box<dyn std::error::Error>> {
    let mut settings = start;
    let missing: Vec<String> = fields
        .iter()
        .filter(|field| {
            let (name, value) = field.split_once('=').unwrap_or((field, ""));
            !(set(&mut settings, name, value)
                || set_micro(&mut settings.notes.micro, name, value)
                || matches!(name, "root" | "maqam" | "maqam_transpose"))
        })
        .cloned()
        .collect();
    // The micro tuning's twelve slots start at the root, unless the maqam
    // switch holds them at C, as it does while it transposes by note (the
    // default) and not by root.
    const ROOTS: [&str; 12] = ["C", "C#/Db", "D", "D#/Eb", "E", "F", "F#/Gb", "G", "G#/Ab", "A", "A#/Bb", "B"];
    let held = field(fields, "maqam") == Some("ON") && field(fields, "maqam_transpose") != Some("Root");
    settings.notes.micro.root = match field(fields, "root") {
        Some(root) if !held => ROOTS.iter().position(|&name| name == root).ok_or("a root that is no note")?,
        _ => 0,
    };
    // The breath's sensitivity alone does not switch the breath on.
    if field(fields, "breath_ctrl_mode") != Some("ON") {
        settings.player.breath = None;
    }
    // The single string takes the third string's stopped sharpness when
    // the way of playing is chosen after it.
    let at = |name: &str| fields.iter().position(|field| field.split('=').next() == Some(name));
    if let (Some(model), Some(play)) = (at("strings_model"), at("play_mode"))
        && model < play
        && settings.controller.string_model == StringModel::Single
    {
        settings.notes.single = Some(Single { stopped_as: 2, ..Single::default() });
    }
    Ok((settings, missing))
}

/// The body called `name` of the library's violin.
fn body(name: &str) -> Result<violin::body::Settings, Box<dyn std::error::Error>> {
    let files = library::Library::open(omnicoustic::library::default_dir().ok_or("no instrument library")?)?;
    let entry = files.violins().first().ok_or("the library has no violin")?;
    let model: Model = files.model(entry, library::ModelKind::Violin, |model: &Model| &model.identity)?;
    let body = model.bodies.iter().find(|body| body.name == name).ok_or("the violin has no body of that name")?;
    Ok(body.settings())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let flags = Args::from_env();
    let args = flags.positional(&["--tail", "--host-block", "--seed", "--feed", "--settings", "--body"]);
    let [midi_path, wav_path] = args.as_slice() else {
        return Err(
            "usage: violin_render IN.mid OUT.wav [--tail SECONDS] [--host-block FRAMES] [--seed N] [--feed OUT.f32] [--settings FILE] [--body NAME]"
                .into(),
        );
    };
    let tail: f64 = flags.number("--tail")?.unwrap_or(2.0);
    let file = MidiFile::parse(&std::fs::read(midi_path)?)?;
    let (timed, end) = file.timed(Message::read);
    let host_block: Option<u64> = flags.number("--host-block")?;
    let messages = schedule(timed, host_block);
    let frames = ((end + tail) * f64::from(RATE)) as usize;

    let mut start = Settings::default();
    if let Some(block) = host_block {
        start.room.host_block = block as usize;
    }
    if let Some(name) = flags.value("--body") {
        start.chain.body = body(&name)?;
    }
    let mut violin = Violin::new(start, flags.number("--seed")?.unwrap_or(1));
    let parts = flags.value("--settings").map(|path| parts(&path)).transpose()?.unwrap_or_default();
    let mut part = parts.iter().peekable();
    let mut next = messages.iter().peekable();
    let mut audio = Audio {
        sample_rate: RATE,
        left: Vec::with_capacity(frames),
        right: Vec::with_capacity(frames),
        strike_fallbacks: 0,
    };
    let feed_path = flags.value("--feed");
    let mut feed = Vec::new();
    for frame in 0..frames as u64 {
        if let Some((at, fields)) = part.next_if(|(at, _)| *at <= frame) {
            let (settings, missing) = settings_of(fields, start)?;
            violin.set_settings(settings);
            if !missing.is_empty() {
                println!("{:.3}\tnot ported\t{}", *at as f64 / f64::from(RATE), missing.join("\t"));
            }
        }
        while let Some((_, message)) = next.next_if(|(at, _)| *at <= frame) {
            message.play(&mut violin);
        }
        let [left, right] = violin.tick();
        audio.left.push(left);
        audio.right.push(right);
        if feed_path.is_some() {
            feed.extend(violin.fed().to_row().iter().flat_map(|v| v.to_le_bytes()));
        }
    }
    if let Some(path) = feed_path {
        std::fs::write(path, feed)?;
    }
    audio.write_wav(wav_path)?;
    println!("{wav_path}: {:.2} s, peak {:.4}", audio.seconds(), audio.peak());
    Ok(())
}
