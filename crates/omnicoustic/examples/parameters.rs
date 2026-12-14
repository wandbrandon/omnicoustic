//! Lists a preset's scalar parameters.
//!
//!   cargo run -p omnicoustic --example parameters -- [PRESET]
//!
//! PRESET is a factory preset of the instrument library (default: the
//! k2's first).
use omnicoustic::library::Library;

fn main() -> omnicoustic::Result<()> {
    let library = Library::open_default()?;
    let (inst, name) = match std::env::args().nth(1) {
        Some(name) => (library.find(&name)?, name),
        None => (library.instrument("k2")?, library.presets("k2")[0].to_owned()),
    };
    let preset = inst.preset(&name)?;
    println!("{} / {}", inst.name(), preset.identity.name);
    for p in preset.parameters() {
        println!("{:<28} {:<30} {:>14}   [{} .. {}] default {}", p.identifier, p.name, p.text, p.min, p.max, p.default);
    }
    Ok(())
}
