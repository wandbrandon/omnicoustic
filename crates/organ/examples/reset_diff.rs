//! Which fields of a flue voice a reset leaves different after a played
//! note (scratch tool of research/organ/notes/join.md): the Gedact 8' key
//! 55 of "Baroque Cathedral I" is configured and reset, played for a second
//! and run out, reset again, and the two states are compared line by line
//! through `Debug`.
use library::Library;
use library::instrument::organ::Pipe;
use organ::audio::AudioBuf;
use organ::engine::{PipeSynth, PipeVoice};
use organ::flue::setup::{NOISE_SEED_BASE, PipeContext, Tuning, build_voice};
use organ::libc_rand::CRand;

fn main() -> Result<(), String> {
    let library = Library::open(concat!(env!("CARGO_MANIFEST_DIR"), "/../../library")).map_err(|e| e.to_string())?;
    let organ = library.organ(&library.organs()[0]).map_err(|e| e.to_string())?;
    let entry = library.organ_presets().iter().find(|e| e.name == "Baroque Cathedral I").ok_or("preset")?.clone();
    let preset = library.organ_preset(&entry).map_err(|e| e.to_string())?;
    let tuning = Tuning::new(preset.tuning.diapason_hz, preset.tuning.temperament);
    let slot = &preset.keyboards[2].slots[5];
    let stop = organ.stops.iter().find(|s| Some(s.code.as_str()) == slot.stop.as_deref()).ok_or("stop")?;
    let Pipe::Flue(_) = &stop.pipe else { return Err("flue".into()) };
    let cx = PipeContext {
        slot,
        temperament: &preset.tuning.temperament_cents,
        tuning: &tuning,
        constants: &organ.pipes,
        wind_source: 0,
        host_rate: 48_000.0,
        host_frames: 64,
        noise_seed: NOISE_SEED_BASE,
        division: 2,
        stop_slot: 5,
    };
    let mut voice = build_voice(stop, 55 - stop.compass.low, &cx, &mut CRand::default()).map_err(|e| e.to_string())?;
    voice.reset();
    let before = voice.clone();
    let frames = 64u32;
    let wind = vec![0.0f32; 64];
    let tremulant = AudioBuf { channels: 1, frames, data: vec![0.0; 64] };
    let channels = voice.output.channels;
    let mut out = AudioBuf { channels, frames, data: vec![0.0; (channels * frames) as usize] };
    voice.note_on(0, 1.0, false);
    let mut block = 0;
    loop {
        if block == 750 {
            voice.note_off(0);
        }
        PipeSynth::set_wind(&mut voice, &wind);
        PipeSynth::render(&mut voice, &tremulant, false);
        PipeSynth::output(&mut voice, &mut out);
        block += 1;
        if voice.is_finished() || block > 20_000 {
            break;
        }
    }
    eprintln!("finished after {block} blocks");
    voice.reset();
    let (a, b) = (format!("{before:#?}"), format!("{voice:#?}"));
    let (la, lb): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
    // The path of each differing line: the field names of its open blocks.
    let mut path: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (x, y) in la.iter().zip(&lb) {
        let t = x.trim();
        if t.ends_with('{') || t.ends_with('[') || t.ends_with('(') {
            path.push(t.split(':').next().unwrap_or(t).trim().to_owned());
        }
        if x != y {
            let leaf = t.split(':').next().unwrap_or(t).trim();
            let key = format!("{} > {}", path.join("."), leaf);
            if !seen.contains(&key) {
                println!("{key}: {} -> {}", t, y.trim());
                seen.push(key);
            }
        }
        if t.starts_with('}') || t.starts_with(']') || t.starts_with(')') {
            path.pop();
        }
    }
    println!("{} lines compared, lengths {} {}", la.len().min(lb.len()), la.len(), lb.len());
    Ok(())
}
