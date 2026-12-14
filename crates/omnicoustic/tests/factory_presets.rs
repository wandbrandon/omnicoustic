//! Every factory preset of the instrument library loads and prepares a
//! player at 48 kHz. Prints one line per preset (its instrument, its keys,
//! the keys left out, the reverb and the harp's state) to compare runs.
use omnicoustic::library::Library;
use std::sync::Mutex;

#[test]
#[ignore = "prepares all 800 presets (about a minute)"]
fn every_factory_preset_prepares() {
    let library = Library::open_default().unwrap();
    let queue = Mutex::new(library.instruments());
    let lines = Mutex::new(Vec::new());
    let failed = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, std::num::NonZero::get).min(8) {
            scope.spawn(|| {
                loop {
                    let Some(name) = queue.lock().unwrap().pop() else { return };
                    let inst = library.instrument(name).unwrap_or_else(|e| panic!("{name}: {e}"));
                    for preset in inst.preset_names() {
                        let result = inst.preset(preset).and_then(|p| inst.player(&p, 48_000));
                        let line = match &result {
                            Ok(p) => format!(
                                "{name}\t{preset}\tok keys={} skipped={} reverb={:?} harp={:?} notes={}",
                                p.keys().len(),
                                p.skipped().len(),
                                p.reverb(),
                                p.harp_error().map(ToString::to_string),
                                p.soundboard_notes().len()
                            ),
                            Err(e) => format!("{name}\t{preset}\tERR {e}"),
                        };
                        if result.is_err() {
                            failed.lock().unwrap().push(line.clone());
                        }
                        lines.lock().unwrap().push(line);
                    }
                }
            });
        }
    });
    let mut lines = lines.into_inner().unwrap();
    lines.sort();
    for line in &lines {
        println!("{line}");
    }
    let failed = failed.into_inner().unwrap();
    assert_eq!(lines.len(), 800, "the library's factory presets");
    assert!(failed.is_empty(), "{} presets do not prepare:\n{}", failed.len(), failed.join("\n"));
}

/// [`Library::playing`] finds a factory preset's own instrument: among all
/// the library's instruments, each preset's identity picks one of the
/// instrument the index files it under.
#[test]
fn every_factory_preset_identity_picks_its_instrument() {
    let files = library::Library::open(omnicoustic::library::default_dir().unwrap()).unwrap();
    let identities: Vec<_> = files.instruments().iter().map(|e| e.identity.clone()).collect();
    for entry in files.presets() {
        let preset = files.preset(entry).unwrap();
        let own = files.instruments().iter().find(|e| e.folder == entry.instrument).unwrap();
        let picked = preset.identity.instrument_in(&identities).map(|i| &identities[i].name);
        assert_eq!(picked, Some(&own.identity.name), "{}", entry.name);
    }
}
