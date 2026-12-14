//! Headless renderer, for every instrument of the library:
//!
//!   omnicoustic --preset "Shigeru Kawai SK-EX Warm" --midi in.mid --wav out.wav
//!   omnicoustic --preset "Baroque Cathedral I" --midi in.mid --wav out.wav
//!   omnicoustic --preset-file saved.ron --midi in.mid --wav out.wav
//!   omnicoustic --list-presets
//!
//! Instruments come from Omnicoustic's own library (`--library DIR`,
//! default [`omnicoustic::library::default_dir`]). The preset is found by name
//! across the library's instruments; `--instrument NAME` skips the search,
//! and `--preset-file FILE.ron` plays a saved preset on the instrument its
//! identity names. Output is 32-bit float stereo WAV at `--rate` (default
//! 48000).
//!
//! The options are the same for every instrument; one for a part an
//! instrument lacks does nothing:
//!
//! * `--tail SECONDS` renders that long past the MIDI file's end. Without
//!   it a keyed instrument rings out and an organ takes 3 seconds.
//! * `--polyphony N` sets Max Polyphony, `--threads N` the threads
//!   rendering voices or pipes (0: one per core).
//! * `--dry` plays without rooms, `--no-soundboard` without the per-mic
//!   soundboard impulses, `--no-noises` without the recorded action noises.
//! * `--trial-mute` silences an organ's demo-muted keys (42, 44, 46, 85,
//!   87, 90, 92, 94) as the trial does; by default they sound.
//! * `--verbose` reports the preparation and render times.
//!
//! An organ reads the MIDI file with the "Four keyboards" mapping (channel 1
//! the pedalboard, 2 to 4 the manuals); the others merge the channels.
//!
//! It exits non-zero, writing nothing, when the preset cannot be prepared.
use omnicoustic::cli::{Args, Error, Result};
use std::time::Instant;

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args = Args::from_env();
    let library = args.library()?;

    if args.flag("--list-presets") {
        for name in library.instruments() {
            for preset in library.presets(name) {
                println!("{preset}\t{name}");
            }
        }
        return Ok(());
    }

    let (inst, patch) =
        args.patch(&library)?.ok_or_else(|| Error::Missing("--preset NAME or --preset-file FILE.ron".into()))?;

    let midi = args.need("--midi")?;
    let wav = args.need("--wav")?;
    let rate: u32 = args.number("--rate")?.unwrap_or(48_000);
    if let Some(bits) = args.value("--bit-depth").filter(|b| b != "32") {
        return Err(Error::BitDepth(bits));
    }
    let tail: Option<f64> = args.number("--tail")?;
    let verbose = args.flag("--verbose");
    let file = omnicoustic::MidiFile::parse(
        &std::fs::read(&midi).map_err(|source| omnicoustic::Error::ReadFile { path: midi.clone(), source })?,
    )?;

    let started = Instant::now();
    let mut player = inst.play(&patch, rate)?;
    if verbose {
        eprintln!("{} / {}: prepared in {:.2} s", inst.name(), patch.name(), started.elapsed().as_secs_f64());
    }
    if let Some(voices) = args.number("--polyphony")? {
        player.set_polyphony(voices);
    }
    if let Some(threads) = args.number("--threads")? {
        player.set_threads(threads);
    }
    if let omnicoustic::Reverb::Unavailable(why) = player.reverb() {
        eprintln!("note: reverb bypassed: {why}");
    }

    let started = Instant::now();
    let audio = player.render_file(&file, tail);
    if verbose {
        let (took, seconds) = (started.elapsed().as_secs_f64(), audio.left.len() as f64 / f64::from(rate));
        eprintln!("rendered {seconds:.1} s in {took:.2} s ({:.1}% of real time)", 100.0 * took / seconds);
    }
    audio.write_wav(&wav)?;
    if audio.strike_fallbacks > 0 {
        eprintln!(
            "warning: {} strikes fell back to a velocity layer (their voice could not be prepared).",
            audio.strike_fallbacks
        );
    }
    Ok(())
}
