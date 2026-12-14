//! Runs the note table on recorded inputs, to check it against the reference.
//!
//! `cargo run --release -p violin --example notes_replay -- IN.f32 OUT.f64`
//!
//! The input is rows of 20 floats, one per tick: event (0 none, 1 a
//! detached note starts, 2 a slurred one), note, second: None, fingers: Fingers::On(string), bow_on: true, velocity, the
//! finger's random offset; key held, pitch wheel, the bow's pitch offset,
//! vibrato depth; the random draws for the wobble, the vibrato's rate and
//! its depth (NaN where the tick draws none); the controller's bow
//! position and wander, a spare column, the vibrato rate setting; each string's contact, negative
//! where its voice does not run. The output is
//! rows of 32 doubles: per string gate, frequency, period, glide, ratio,
//! bow position and loss corner; then the note's string, the vibrato, and
//! the string-changed and bow-placed flags.

use violin::controller::STRINGS;
use violin::hand::Fingers;
use violin::notes::{Input, NoteStart, NoteTable, Settings};
use violin::player::Stroke;
use violin::string::StringControl;

const ROW: usize = 20;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (input, output) = (args.next().ok_or("IN.f32")?, args.next().ok_or("OUT.f64")?);
    let rows: Vec<f32> =
        std::fs::read(input)?.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let mut table = NoteTable::new(Settings::default(), 1);
    let mut out: Vec<f64> = Vec::with_capacity(rows.len() / ROW * 32);
    for row in rows.chunks_exact(ROW) {
        if row[0] > 0.0 {
            let start = NoteStart {
                note: row[1] as i32,
                second: None,
                fingers: Fingers::On(row[2] as usize),
                bow_on: true,
                velocity: row[3],
                stroke: if row[0] == 2.0 { Stroke::Slurred } else { Stroke::Detached },
            };
            table.start_with(start, row[4]);
        }
        table.set_settings(Settings { vibrato_rate: row[15], ..*table.settings() });
        let input = Input {
            key_held: row[5] != 0.0,
            latched: false,
            bend: row[6],
            pitch_offset: row[7],
            vibrato: row[8],
            interference: 0.0,
        };
        let mut draws = row[9..12].iter().copied().filter(|d| !d.is_nan());
        table.tick_with(&input, &mut || draws.next().expect("a draw the recording did not make"));
        table.place_bow(row[12] as f64, row[13] as f64, std::array::from_fn(|i| row[16 + i] >= 0.0));
        for (i, string) in table.strings().iter().enumerate() {
            let corner = StringControl::loss_corner(i, string.frequency, 1240.0, row[16 + i].abs(), string.stop);
            out.extend([
                string.gate as f64,
                string.frequency,
                string.period,
                string.glide as f64,
                string.ratio,
                string.bow_position,
                corner,
            ]);
        }
        debug_assert_eq!(STRINGS, 4);
        out.extend([
            table.string() as f64,
            table.vibrato() as f64,
            if table.string_changed() { 1.0 } else { 0.0 },
            if table.bow_placed() { 1.0 } else { 0.0 },
        ]);
    }
    std::fs::write(output, out.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>())?;
    Ok(())
}
