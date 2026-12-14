//! Checks the chain and the output stage against a recording of the reference's: runs them on the
//! recorded inputs and writes, per tick, our dry signal and the two
//! outputs as float32.
//!
//! `cargo run --release -p violin --example chain_probe -- TABLE.f32 OUT.f32 [SEED]`
//!
//! The seed starts the chain's hiss: two seeds show how far its random
//! draws alone move a comparison.

use violin::chain::{Chain, Input};
use violin::instrument::Settings;
use violin::room::Room;

/// Floats per tick in the table: 14 inputs, then the recorded outputs.
const COLUMNS: usize = 24;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let usage = "usage: chain_probe TABLE.f32 OUT.f32 [SEED]";
    let (table, out) = (args.next().ok_or(usage)?, args.next().ok_or(usage)?);
    let seed: u32 = args.next().map_or(Ok(1), |s| s.parse())?;
    let floats: Vec<f32> =
        std::fs::read(table)?.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();

    let settings = Settings::default();
    let mut chain = Chain::new(settings.chain, settings.open_strings(), seed);
    let mut room = Room::new(settings.room);
    let mut bytes = Vec::with_capacity(floats.len() / COLUMNS * 12);
    for row in floats.chunks_exact(COLUMNS) {
        let inputs: &[f32; Input::COLUMNS] = row[..Input::COLUMNS].try_into()?;
        let dry = chain.tick(&Input::from_row(inputs));
        let [left, right] = room.tick(dry);
        for v in [dry, left, right] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
    std::fs::write(out, bytes)?;
    Ok(())
}
