//! Für Elise (opening section) through the recovered synthesis.
//!
//!   cargo run --release -p omnicoustic --example fur_elise -- --wav fur_elise.wav
//!   cargo run --release -p omnicoustic --example fur_elise -- --preset NAME
//!   cargo run --release -p omnicoustic --example fur_elise -- --list
//!   cargo run --release -p omnicoustic --example fur_elise -- --set diapason=415 --set character=1.5
//!
//! Instruments and rooms come from the instrument library (`--library DIR`,
//! default `omnicoustic::library::default_dir`). `--preset NAME` is a factory
//! preset, found by name (on `--instrument NAME` when given, as
//! `omnicoustic` reads it: `omnicoustic::cli`); `--preset-file FILE.ron` a saved preset (a user
//! preset, or a trial preset converted by `research/ptq`'s `fxp-preset`),
//! played on the instrument its identity names. Without either, the preset
//! is the first factory preset of `--instrument` (default k2), and `--list`
//! lists that instrument's presets. --dry skips the rooms.
//! --no-soundboard leaves out the per-mic soundboard impulses, --no-noises
//! the recorded action noises. --stages prints the soundboard-stage RMS
//! (with --wav).
//! --layer N renders only part N of a layered preset (at its own level).
//! --timing runs the score through the live path without a device and
//! reports each block's cost against its real-time budget.
//! --polyphony N sets Max Polyphony (default 96).
//! It renders offline at 48 kHz and plays nothing; the app plays live.
//! `--no-play` is accepted and changes nothing.
use omnicoustic::Score;
use omnicoustic::cli::Args;

/// Quarter notes per minute; one bar of 3/8 is six sixteenths.
const BPM: f64 = 76.0;
const SIXTEENTH: f64 = 0.25;
const BAR: f64 = 6.0 * SIXTEENTH;

/// Each bar is six sixteenth slots; a slot is "-" or notes joined by "+".
/// Notes below C4 are the left hand: held to the end of the bar, under the
/// pedal. Right-hand notes last until the next right-hand note.
const PICKUP: &str = "- - - - E5 D#5";
const THEME: [&str; 7] = [
    "E5 D#5 E5 B4 D5 C5",
    "A4+A2 E3 A3 C4 E4 A4",
    "B4+E2 E3 G#3 E4 G#4 B4",
    "C5+A2 E3 A3 E4 E5 D#5",
    "E5 D#5 E5 B4 D5 C5",
    "A4+A2 E3 A3 C4 E4 A4",
    "B4+E2 E3 G#3 E4 C5 B4",
];
const FIRST_ENDING: &str = "A4+A2 E3 A3 - E5 D#5";
const EPISODE: [&str; 6] = [
    "A4+A2 E3 A3 B4 C5 D5",
    "E5+C3 G3 C4 G4 F5 E5",
    "D5+G2 G3 B3 F4 E5 D5",
    "C5+A2 E3 A3 E4 D5 C5",
    "B4+E2 E3 G#3 E4 E5 D#5",
    "E5 D#5 E5 D#5 E5 D#5",
];
const FINAL: &str = "A4+A2 E3 A3 - - -";

fn bars() -> Vec<(&'static str, u8)> {
    // (bar, right-hand velocity)
    let mut b = vec![(PICKUP, 58)];
    b.extend(THEME.iter().map(|s| (*s, 60)));
    b.push((FIRST_ENDING, 58));
    b.extend(THEME.iter().map(|s| (*s, 62)));
    b.extend(EPISODE.iter().enumerate().map(|(i, s)| (*s, if (1..4).contains(&i) { 72 } else { 62 })));
    b.extend(THEME.iter().map(|s| (*s, 58)));
    b.push((FINAL, 52));
    b
}

fn fur_elise() -> omnicoustic::Result<Score> {
    let mut score = Score::new(BPM).tail(4.0);
    // Right-hand onsets first, so each note can run to the next one.
    let mut right: Vec<(f64, &str, u8)> = Vec::new();
    for (index, (bar, velocity)) in bars().into_iter().enumerate() {
        let start = index as f64 * BAR;
        let mut left_hand = false;
        for (slot, cell) in bar.split_whitespace().enumerate() {
            let beat = start + slot as f64 * SIXTEENTH;
            for name in cell.split('+').filter(|n| *n != "-") {
                if omnicoustic::midi_note(name)? < 60 {
                    left_hand = true;
                    let accent = if slot == 0 { 50 } else { 42 };
                    score = score.note(beat, start + BAR - beat, name, accent)?;
                } else {
                    let accent = if slot == 0 { velocity + 6 } else { velocity };
                    right.push((beat, name, accent));
                }
            }
        }
        if left_hand {
            score = score.pedal(start + 0.05, start + BAR - 0.02);
        }
    }
    for (i, &(beat, name, velocity)) in right.iter().enumerate() {
        let end = right.get(i + 1).map_or(beat + 2.0 * BAR, |n| n.0);
        score = score.note(beat, (end - beat) * 0.98, name, velocity)?;
    }
    Ok(score)
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> omnicoustic::cli::Result<()> {
    let args = Args::from_env();
    let value = |flag: &str| args.value(flag);
    let library = args.library()?;
    let (inst, preset) = match args.preset(&library)? {
        Some((inst, preset)) => (inst, Some(preset)),
        None => {
            let mut inst = library.instrument(&value("--instrument").unwrap_or_else(|| "k2".to_owned()))?;
            args.switch(&mut inst);
            (inst, None)
        }
    };
    if let Some(path) = value("--midi-out") {
        std::fs::write(&path, fur_elise()?.to_midi())
            .map_err(|source| omnicoustic::Error::WriteFile { path: path.clone(), source })?;
        println!("Wrote {path}.");
        return Ok(());
    }
    if args.flag("--list") {
        for name in inst.preset_names() {
            println!("{name}");
        }
        return Ok(());
    }
    let mut preset = match preset {
        Some(preset) => preset,
        None => inst.preset(
            inst.preset_names().first().ok_or_else(|| omnicoustic::Error::NoPresets(inst.name().to_owned()))?,
        )?,
    };
    if let Some(n) = value("--layer") {
        let n: usize =
            n.parse().map_err(|_| omnicoustic::cli::Error::NotANumber { flag: "--layer".into(), value: n.clone() })?;
        let mut parts = preset.parts();
        if n >= parts.len() {
            return Err(omnicoustic::cli::Error::NoLayer { index: n, parts: parts.len() });
        }
        preset = parts.swap_remove(n).0.clone();
    }
    for assignment in args.values("--set") {
        let assignment = assignment.ok_or(omnicoustic::cli::Error::Usage("--set needs IDENTIFIER=VALUE"))?;
        let (id, v) =
            assignment.split_once('=').ok_or(omnicoustic::cli::Error::Usage("--set needs IDENTIFIER=VALUE"))?;
        let v: f32 = v
            .parse()
            .map_err(|_| omnicoustic::cli::Error::NotANumber { flag: "--set".into(), value: assignment.into() })?;
        preset.set(id, v).map_err(omnicoustic::Error::from)?;
        let p = preset.parameter(id).map_err(omnicoustic::Error::from)?;
        println!("{} = {}", p.name, p.text);
    }
    let sample_rate = 48_000;

    let started = std::time::Instant::now();
    let mut player = inst.player(&preset, sample_rate)?;
    player.set_polyphony(args.number("--polyphony")?.unwrap_or(prepare::DEFAULT_POLYPHONY));
    println!(
        "{} / {}: {} keys prepared at {sample_rate} Hz in {} ms.",
        inst.name(),
        preset.identity.name,
        player.keys().len(),
        started.elapsed().as_millis()
    );
    if let Some((key, why)) = player.skipped().first() {
        println!("{} keys not playable (first: {key}: {why}).", player.skipped().len());
    }
    match player.reverb() {
        omnicoustic::Reverb::Room(room) => println!("Reverb: {room}."),
        omnicoustic::Reverb::Unavailable(why) => println!("Reverb off: {why}."),
        omnicoustic::Reverb::Off => println!("Reverb off (preset)."),
    }
    for note in player.soundboard_notes() {
        println!("Soundboard: {note}.");
    }
    println!("Still provisional:");
    for item in omnicoustic::provisional_report() {
        println!("  - {item}");
    }

    let score = match value("--midi") {
        Some(path) => omnicoustic::Score::from_midi(
            &std::fs::read(&path).map_err(|source| omnicoustic::Error::ReadFile { path: path.clone(), source })?,
        )?,
        None => fur_elise()?,
    };
    if args.flag("--timing") {
        let t = player.timing(&score);
        println!(
            "Live path: {} blocks of {} frames ({:.2} ms each): median {:.2}, p99 {:.2}, worst {:.2} of the budget; {} over it.",
            t.blocks.len(),
            t.block,
            t.budget * 1e3,
            t.quantile(0.5),
            t.quantile(0.99),
            t.quantile(1.0),
            t.overruns()
        );
        // Seconds of the score with blocks over budget, and the worst there.
        let per_second = (1.0 / t.budget).round() as usize;
        let spots: Vec<String> = t
            .blocks
            .chunks(per_second.max(1))
            .enumerate()
            .filter_map(|(s, c)| {
                let over = c.iter().filter(|&&x| x > t.budget).count();
                (over > 0).then(|| format!("{s}s:{over}x{:.1}", c.iter().fold(0f64, |m, &x| m.max(x)) / t.budget))
            })
            .collect();
        if !spots.is_empty() {
            println!("Over budget (second: blocks x worst): {}", spots.join(" "));
        }
        return Ok(());
    }
    if let Some(path) = value("--wav") {
        let audio = if args.flag("--stages") {
            // Soundboard-stage RMS at unit master gain (compare with
            // research/lldb-hooks/stage6b_hook.py).
            // --stages-layer N: the stages of part N of a layered preset.
            let part = value("--stages-layer").map_or(0, |v| v.parse().unwrap_or(0));
            let (audio, st) = player.render_with_part_stages(&score, part);
            let rms = |v: &[f64]| {
                v.iter().map(|e| format!("{:.3e}", (e / st.frames.max(1) as f64).sqrt())).collect::<Vec<_>>().join(" ")
            };
            for (g, m) in st.group_inputs.iter().enumerate() {
                println!("stage group {g} input rms {}", rms(m));
            }
            println!("stage soundboard rms {}", rms(&st.soundboard));
            println!("stage dry rms {}", rms(&st.dry));
            if let Some(path) = value("--harp-in") {
                let bytes: Vec<u8> = st.harp_input.iter().flat_map(|v| v.to_le_bytes()).collect();
                std::fs::write(&path, bytes)
                    .map_err(|source| omnicoustic::Error::WriteFile { path: path.clone(), source })?;
            }
            if let Some(path) = value("--harp-out") {
                let bytes: Vec<u8> = st.harp_samples.iter().flat_map(|v| v.to_le_bytes()).collect();
                std::fs::write(&path, bytes)
                    .map_err(|source| omnicoustic::Error::WriteFile { path: path.clone(), source })?;
            }
            if let Some(path) = value("--groups-out") {
                // Interleaved f32, group-major (group * mics + mic).
                let frames = st.group_input_samples.first().map_or(0, Vec::len);
                let mut bytes = Vec::with_capacity(frames * st.group_input_samples.len() * 4);
                for t in 0..frames {
                    for c in &st.group_input_samples {
                        bytes.extend_from_slice(&c[t].to_le_bytes());
                    }
                }
                std::fs::write(&path, bytes)
                    .map_err(|source| omnicoustic::Error::WriteFile { path: path.clone(), source })?;
            }
            if let Some(path) = value("--base-out") {
                // Interleaved f32, one channel per mic: the mic buffer the
                // soundboard adds into.
                let frames = st.mic_base_samples.first().map_or(0, Vec::len);
                let mut bytes = Vec::with_capacity(frames * st.mic_base_samples.len() * 4);
                for t in 0..frames {
                    for c in &st.mic_base_samples {
                        bytes.extend_from_slice(&c[t].to_le_bytes());
                    }
                }
                std::fs::write(&path, bytes)
                    .map_err(|source| omnicoustic::Error::WriteFile { path: path.clone(), source })?;
            }
            for (flag, chans) in [("--fx-in-out", &st.effects_input), ("--room-in-out", &st.room_input)] {
                if let Some(path) = value(flag) {
                    // Interleaved f32, one channel per mic: the effect chain's
                    // input, or the room's (the chain's output).
                    let frames = chans.first().map_or(0, Vec::len);
                    let mut bytes = Vec::with_capacity(frames * chans.len() * 4);
                    for t in 0..frames {
                        for c in chans {
                            bytes.extend_from_slice(&c[t].to_le_bytes());
                        }
                    }
                    std::fs::write(&path, bytes)
                        .map_err(|source| omnicoustic::Error::WriteFile { path: path.clone(), source })?;
                }
            }
            if let Some(path) = value("--mics-out") {
                // Interleaved f32, one channel per mic: the FinalMixer input.
                let frames = st.mixer_input.first().map_or(0, Vec::len);
                let mut bytes = Vec::with_capacity(frames * st.mixer_input.len() * 4);
                for t in 0..frames {
                    for c in &st.mixer_input {
                        bytes.extend_from_slice(&c[t].to_le_bytes());
                    }
                }
                std::fs::write(&path, bytes)
                    .map_err(|source| omnicoustic::Error::WriteFile { path: path.clone(), source })?;
            }
            audio
        } else {
            player.render(&score)
        };
        audio.write_wav(&path)?;
        println!("Wrote {path} ({:.1} s, peak {:.3}).", audio.seconds(), audio.peak());
        if audio.strike_fallbacks > 0 {
            eprintln!(
                "warning: {} strikes fell back to a velocity layer (their voice could not be prepared).",
                audio.strike_fallbacks
            );
        }
    }
    Ok(())
}
