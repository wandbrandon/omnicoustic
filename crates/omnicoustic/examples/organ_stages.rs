//! Dumps, block by block, what one organ pipe and the final mix do for a
//! MIDI file, as raw f32 files, to compare with a capture of the trial
//! (research/organ/hooks):
//!
//!   cargo run --release -p omnicoustic --example organ_stages -- \
//!     PRESET.ron NOTE.mid OUT_PREFIX DIVISION SLOT KEY
//!
//! Writes OUT_PREFIX.pipe.f32 (the pipe's generator output, 64 frames per
//! block), OUT_PREFIX.bus.f32 (division DIVISION's bus after the
//! delay lines, case and EQ, channel 0 then 1 per block) and
//! OUT_PREFIX.left.f32 / .right.f32 (the engine's output). It prints the runs
//! of blocks the pipe was active in.
use omnicoustic::cli::Args;
use organ::engine::{BLOCK, EngineOptions, LibraryPipes, OrganEngine, midi};

fn write(path: &str, data: &[f32]) -> Result<(), String> {
    let bytes: Vec<u8> = data.iter().flat_map(|x| x.to_le_bytes()).collect();
    std::fs::write(path, bytes).map_err(|e| format!("{path}: {e}"))
}

fn main() -> Result<(), String> {
    let flags = Args::from_env();
    let args = flags.positional(&[]);
    let [preset, midi_path, prefix, division, slot, key] = args.as_slice() else {
        return Err("PRESET.ron NOTE.mid OUT_PREFIX DIVISION SLOT KEY".into());
    };
    let (division, slot, key): (usize, usize, u32) =
        (division.parse().map_err(|_| "DIVISION")?, slot.parse().map_err(|_| "SLOT")?, key.parse().map_err(|_| "KEY")?);
    let dir = omnicoustic::library::default_dir().ok_or("no library")?;
    let files = library::Library::open(&dir).map_err(|e| e.to_string())?;
    let organ = files.organ(&files.organs()[0]).map_err(|e| e.to_string())?;
    let text = std::fs::read_to_string(preset).map_err(|e| e.to_string())?;
    let preset: library::preset::organ::OrganPreset = ron::from_str(&text).map_err(|e| e.to_string())?;
    let bytes = std::fs::read(midi_path).map_err(|e| e.to_string())?;
    let file = omnicoustic::MidiFile::parse(&bytes).map_err(|e| e.to_string())?;
    let (_, end) = file.timed(|m| Some(m.to_vec()));
    let events = midi::events_at_frames(&file.timed_frames(48_000, |m| Some(m.to_vec())).0);
    let pipes = LibraryPipes::new();
    let options = EngineOptions { trial_mute: flags.flag("--trial-mute") };
    let mut engine =
        OrganEngine::with_options(&organ, &preset, 48_000.0, &pipes, options).map_err(|e| e.to_string())?;
    let rank = engine
        .ranks
        .iter()
        .position(|r| r.division == division && r.slot == slot)
        .ok_or("no rank at that division and slot")?;
    let index = engine.voices.rank_start[rank] + engine.ranks[rank].index(key).ok_or("key outside the rank")?;
    {
        let p = &engine.voices.pipes[index];
        eprintln!(
            "delays {:?} dry {:?} send {:?}",
            p.delays,
            p.dry.iter().map(|c| c.iter().map(|r| r.value).collect::<Vec<_>>()).collect::<Vec<_>>(),
            p.send.iter().map(|c| c.iter().map(|r| r.value).collect::<Vec<_>>()).collect::<Vec<_>>()
        );
    }
    let blocks = ((end + 3.0) * 48_000.0 / BLOCK as f64).ceil() as usize;
    let (mut pipe, mut bus, mut left, mut right) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut active: Vec<bool> = Vec::new();
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut used = 0;
    for _ in 0..blocks {
        used += engine.render(&events[used..], &mut l, &mut r);
        pipe.extend_from_slice(&engine.voices.pipes[index].generator.output.data[..BLOCK]);
        active.push(engine.voices.pipes[index].generator.is_active());
        bus.extend_from_slice(engine.divisions.channel(division, 0));
        bus.extend_from_slice(engine.divisions.channel(division, 1));
        left.extend_from_slice(&l);
        right.extend_from_slice(&r);
    }
    // The blocks after which the pipe was active, as runs: (first, last).
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (b, &a) in active.iter().enumerate() {
        match runs.last_mut() {
            Some(run) if a && run.1 + 1 == b => run.1 = b,
            _ if a => runs.push((b, b)),
            _ => {}
        }
    }
    eprintln!("active block runs (render order, 64 frames): {runs:?}");
    write(&format!("{prefix}.pipe.f32"), &pipe)?;
    write(&format!("{prefix}.bus.f32"), &bus)?;
    write(&format!("{prefix}.left.f32"), &left)?;
    write(&format!("{prefix}.right.f32"), &right)
}
