//! Read-only diagnostic: the per-key runtime parameters the instrument
//! prepares (damper, damping time, re-strike damping, window, string cap).
//! Usage: key_params PRESET KEY... (a factory preset of the instrument library)
fn main() -> omnicoustic::cli::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let inst = omnicoustic::library::Library::open_default()?.find(&a[1])?;
    let preset = inst.preset(&a[1])?;
    let (bank, report) = prepare::load_bank(inst.model(&preset)?, &preset, 48_000, None, None)?;
    println!("prepared {} keys, failed {:?}", report.prepared, report.failed.iter().take(3).collect::<Vec<_>>());
    let s = &bank.sustain_response;
    let harp = report.harp.as_ref();
    println!(
        "harp network {:?} floor held {:?}, error {:?}",
        harp.ok().map(|h| h.setup.strings.iter().flatten().count()),
        harp.ok().map(|h| h.setup.floor_held),
        harp.err()
    );
    println!("woosh {:?} harp reverb error {:?}", report.woosh, harp.ok().and_then(|h| h.reverb_note.as_ref()));
    println!("sustain response at 0, 64, 127: {:.3} {:.3} {:.3}", s[0], s[64], s[127]);
    for k in &a[2..] {
        let key: u8 = k.parse().map_err(|_| omnicoustic::cli::Error::Usage("the keys are MIDI numbers"))?;
        let p = bank.key_params(key);
        if let Ok(h) = harp {
            println!(
                "key {key}: harp string {:?} sends {:?}",
                h.setup.strings[key as usize], h.setup.sends[key as usize]
            );
        }
        println!(
            "key {key}: damping_time {:.5} max {:.2} damper {:?}\n   band {:?}\n   coupling {:?}",
            p.damping_time, p.max_seconds, p.damper, p.damper_band, p.damper_coupling
        );
        println!("   re-strike {} dB, window {} s, string cap {:?}", p.restrike_db, p.restrike_window, p.string_cap);
    }
    Ok(())
}
