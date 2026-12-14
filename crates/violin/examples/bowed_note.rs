//! Renders one bowed note of the note table, the controller, the string
//! and the bow (no body) to a mono 44.1 kHz float WAV, to hear and measure
//! them on their own.
//!
//! `cargo run --release -p violin --example bowed_note -- OUT.wav [MIDI note] [seconds] [name=value ...]`
//!
//! The names: expression (the controller's speed input, about 3..127),
//! attack, velocity, vibrato (0..1), position (the bow position setting),
//! rosin, noise, resonance, loss_base. The defaults are what the reference holds on
//! an A4 at expression 80. The speed input rises to its value over the
//! first 0.1 s and the key is released half a second before the end.

use violin::STRING_RATE;
use violin::bow::BowControl;
use violin::controller::{self, Controller, MODEL_RATE, STRINGS, StringState};
use violin::hand::Fingers;
use violin::notes::{self, NoteStart, NoteTable};
use violin::player::Stroke;
use violin::string::StringControl;
use violin::voice::{Bowed, Voice};

/// The speed input at expression 0.
const REST_INPUT: f32 = 3.048;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (settings, plain): (Vec<String>, Vec<String>) = std::env::args().skip(1).partition(|a| a.contains('='));
    let mut args = plain.into_iter();
    let path = args.next().ok_or("usage: bowed_note OUT.wav [note] [seconds] [name=value ...]")?;
    let note: i32 = args.next().map_or(Ok(69), |s| s.parse())?;
    let seconds: f64 = args.next().map_or(Ok(3.0), |s| s.parse())?;

    let (mut expression, mut attack, mut velocity, mut vibrato) = (74.803f32, 50.92f32, 80.0f32, 0.01f32);
    let (mut position, mut loss_base, mut resonance) = (0.11, 1240.0, 0.985);
    let mut bow = BowControl {
        touch: None,
        velocity: 0.0,
        force: 0.0,
        contact: 1.0,
        stick: 0.464,
        force_level: 0.5,
        rosin: 0.0,
        noise: 0.5,
        frequency: 440.0,
        period_steps: 300.0,
        position: 0.085,
        hair: 0.13,
        peak: 0.558,
    };
    for setting in &settings {
        let (name, value) = setting.split_once('=').ok_or("name=value")?;
        let value: f64 = value.parse()?;
        match name {
            "expression" => expression = value as f32,
            "attack" => attack = value as f32,
            "velocity" => velocity = value as f32,
            "vibrato" => vibrato = value as f32,
            "position" => position = value,
            "rosin" => bow.rosin = value as f32,
            "noise" => bow.noise = value as f32,
            "resonance" => resonance = value,
            "loss_base" => loss_base = value,
            _ => return Err(format!("unknown setting {name}").into()),
        }
    }

    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav = hound::WavWriter::create(&path, spec)?;
    let mut table = NoteTable::new(notes::Settings::default(), 3);
    let mut controller = Controller::new(controller::Settings::default(), 2);
    let number = table.settings().string_for(note);
    let mut voice = Voice::new(1);
    // The controller rests for 0.1 s before the note, as in a render.
    for _ in 0..4410 {
        controller.rest(REST_INPUT);
    }
    controller.note_start(controller::NoteStart { note, attack, stroke: Stroke::Detached }, REST_INPUT);
    table.start(NoteStart {
        note,
        second: None,
        fingers: Fingers::On(number),
        bow_on: true,
        velocity,
        stroke: Stroke::Detached,
    });
    let frames = (seconds * MODEL_RATE) as usize;
    let release = ((seconds - 0.5) * MODEL_RATE) as usize;
    for n in 0..frames {
        let rise = (n as f32 / (0.1 * MODEL_RATE as f32)).min(1.0);
        let key_held = n < release;
        table.tick(&notes::Input {
            key_held,
            latched: false,
            bend: 0.0,
            pitch_offset: controller.pitch_offset(),
            vibrato,
            interference: 0.0,
        });
        let mut strings = [StringState::default(); STRINGS];
        for (state, held) in strings.iter_mut().zip(table.strings()) {
            *state = StringState {
                gate: held.gate,
                settled_cycles: 0,
                frequency: held.frequency,
                period: held.period,
                ratio: held.ratio,
                glide: held.glide,
            };
        }
        strings[number].settled_cycles = voice.settled_cycles();
        controller.tick(&controller::Input {
            speed: REST_INPUT + (expression - REST_INPUT) * rise,
            key_held,
            bow_stays: false,
            turn: 1.0,
            bow_position: position,
            held_position: table.reach(),
            strings,
        });
        // The voice's ringing tail is not ported: a string counts as
        // running while it is bowed.
        let running = std::array::from_fn(|i| table.strings()[i].gate > 0.5 && controller.is_moving());
        table.place_bow(controller.bow_position(), controller.wander(), running);

        let (held, drive) = (table.strings()[number], controller.strings()[number]);
        if table.bow_placed() {
            voice.place_bow(held.bow_position);
        }
        let string = StringControl {
            touch: None,
            open_period: table.settings().open_period(number),
            period: held.period,
            bow_position: held.bow_position,
            contact: drive.contact,
            resonance,
            loss_corner: StringControl::loss_corner(number, held.frequency, loss_base, drive.contact, held.stop),
        };
        bow.contact = drive.contact;
        bow.velocity = drive.velocity;
        bow.force = drive.force;
        bow.stick = drive.stick();
        bow.force_level = controller.pressure();
        bow.frequency = held.frequency as f32;
        bow.period_steps = (STRING_RATE * held.period) as f32;
        bow.position = held.bow_position as f32;
        wav.write_sample(voice.tick(Bowed::Yes, &string, &bow)[violin::STEPS - 1])?;
    }
    wav.finalize()?;
    Ok(())
}
