//! Read-only diagnostic: which keys a factory preset's bank fails to
//! prepare, and why. Usage: key_failures PRESET (from the instrument library)
fn main() -> omnicoustic::cli::Result<()> {
    let name = std::env::args().nth(1).ok_or(omnicoustic::cli::Error::Usage("usage: key_failures PRESET"))?;
    let inst = omnicoustic::library::Library::open_default()?.find(&name)?;
    let preset = inst.preset(&name)?;
    let (_, report) =
        prepare::load_bank(inst.model(&preset)?, &preset, 48_000, None, None).map_err(omnicoustic::Error::from)?;
    let mut why: std::collections::BTreeMap<String, Vec<u8>> = std::collections::BTreeMap::new();
    for (k, e) in &report.failed {
        why.entry(e.to_string().chars().take(70).collect()).or_default().push(*k);
    }
    println!("{name}: {} keys ok, {} failed", report.keys.len(), report.failed.len());
    for (e, ks) in why {
        println!("  {e}: {ks:?}");
    }
    Ok(())
}
