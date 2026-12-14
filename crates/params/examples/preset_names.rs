//! Read-only diagnostic: the parameter at each preset state offset.
//! Usage: preset_names OFFSET...
fn main() -> Result<(), std::num::ParseIntError> {
    for a in std::env::args().skip(1) {
        let off = u32::from_str_radix(a.trim_start_matches("0x"), 16)?;
        match params::table::preset_field(off) {
            Some((e, t)) => println!("+{off:#x}: {} (type {t})", e.long),
            None => println!("+{off:#x}: -"),
        }
    }
    Ok(())
}
