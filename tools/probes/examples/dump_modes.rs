//! Read-only diagnostic: the prepared A4 modes of the k2's first factory
//! preset (from the instrument library).
fn main() -> omnicoustic::Result<()> {
    let library = omnicoustic::library::Library::open_default()?;
    let inst = library.instrument("k2")?;
    let preset = inst.preset(library.presets("k2")[0])?;
    let p = prepare::note::reference_note::Provisional::default();
    for (row, f, d, a) in prepare::note::reference_note::mode_table(inst.model(&preset)?, &preset, &p)? {
        println!("{row:2} f={f:9.2} damp={d:10.5} t60={:9.2}s amp={a:.5}", 6.9078 / d);
    }
    Ok(())
}
