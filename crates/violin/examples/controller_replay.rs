//! Replays a recording of the reference's bow controller through ours, from a cold
//! start.
//!
//! `cargo run --release -p violin --example controller_replay -- IN.f32 OUT.f32`
//!
//! The input is rows of 32 little-endian floats. The first row holds the
//! settings: gesture (1 Expression, 2 Bipolar, 3 Bowing), pressure, accent,
//! transitions, compensation, wander, sensitivity, on string, start, keep
//! direction, mono, slowest and fastest smoothing, staccato, force corner,
//! onset fade. Every other row is one call: event (−1 rest, 0 a call, 1 a
//! note start then a call, 2 the same slurred), note, attack, speed input,
//! key held, bow position, held position, noise in −1..1, then per string
//! gate, settled cycles, frequency, period, ratio, glide.
//!
//! The output is rows of 23 floats per call: per string velocity, force,
//! friction, contact; then bow position, wander, pressure, speed, velocity,
//! moving.

use violin::controller::{
    Controller, Gesture, Input, Lift, NoteStart, STRINGS, Settings, StringModel, StringState, Strokes,
};
use violin::player::Stroke;

const COLUMNS: usize = 32;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (input, output) =
        (args.next().ok_or("usage: controller_replay IN.f32 OUT.f32")?, args.next().ok_or("OUT.f32")?);
    let values: Vec<f32> =
        std::fs::read(input)?.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let mut rows = values.chunks_exact(COLUMNS);
    let s = rows.next().ok_or("no settings row")?;
    let settings = Settings {
        tremolo: None,
        gesture: match s[0] as i32 {
            2 => Gesture::Bipolar,
            3 => Gesture::Bowing,
            _ => Gesture::Expression,
        },
        pressure: s[1],
        accent: s[2],
        transitions: s[3],
        compensation: s[4],
        wander: s[5],
        sensitivity: s[6],
        lift: if s[7] != 0.0 { Lift::OnString } else { Lift::Lifted },
        start: s[8],
        strokes: if s[9] != 0.0 { Strokes::Keep } else { Strokes::Alternate },
        string_model: if s[10] != 0.0 { StringModel::Single } else { StringModel::Four },
        smoothing: [s[11], s[12]],
        staccato: s[13],
        force_corner: s[14],
        onset_fade: s[15],
    };
    let mut controller = Controller::new(settings, 1);
    let mut out: Vec<f32> = Vec::new();
    for row in rows {
        let (event, speed) = (row[0] as i32, row[3]);
        if event < 0 {
            controller.rest(speed);
            continue;
        }
        if event > 0 {
            controller.note_start(
                NoteStart {
                    note: row[1] as i32,
                    attack: row[2],
                    stroke: if event == 2 { Stroke::Slurred } else { Stroke::Detached },
                },
                speed,
            );
        }
        let mut strings = [StringState::default(); STRINGS];
        for (string, v) in strings.iter_mut().zip(row[8..].chunks_exact(6)) {
            *string = StringState {
                gate: v[0],
                settled_cycles: v[1] as u32,
                frequency: v[2] as f64,
                period: v[3] as f64,
                ratio: v[4] as f64,
                glide: v[5],
            };
        }
        let input = Input {
            speed,
            key_held: row[4] != 0.0,
            bow_stays: false,
            turn: 1.0,
            bow_position: row[5] as f64,
            held_position: row[6] as f64,
            strings,
        };
        controller.tick_with(&input, row[7]);
        for drive in controller.strings() {
            out.extend([drive.velocity, drive.force, drive.friction, drive.contact]);
        }
        out.extend([
            controller.bow_position() as f32,
            controller.wander() as f32,
            controller.pressure(),
            controller.speed(),
            controller.velocity(),
            if controller.is_moving() { 1.0 } else { 0.0 },
            controller.pitch_offset(),
        ]);
    }
    std::fs::write(output, out.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>())?;
    Ok(())
}
