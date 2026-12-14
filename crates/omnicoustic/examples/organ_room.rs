//! Dumps, call by call, the reverb path of our engine for a MIDI file, as raw
//! f32 files, to compare with a capture of the trial's reverb path
//! (research/organ/hooks/room_capture.py):
//!
//!   cargo run --release -p omnicoustic --example organ_room -- \
//!     PRESET.ron NOTE.mid OUT_PREFIX
//!
//! Writes OUT_PREFIX.send.f32 (the send bus summed over the divisions, channel
//! 0 then 1 per 64-frame block), OUT_PREFIX.wet.f32 (the room's output) and
//! OUT_PREFIX.dry.f32 (the divisions' dry sum), and prints the room's impulse
//! length.
use omnicoustic::cli::Args;
use organ::engine::{BLOCK, EngineOptions, LibraryPipes, OrganEngine, midi};

fn write(path: &str, data: &[f32]) -> Result<(), String> {
    let bytes: Vec<u8> = data.iter().flat_map(|x| x.to_le_bytes()).collect();
    std::fs::write(path, bytes).map_err(|e| format!("{path}: {e}"))
}

fn main() -> Result<(), String> {
    let flags = Args::from_env();
    let args = flags.positional(&[]);
    let [preset, midi_path, prefix] = args.as_slice() else {
        return Err("PRESET.ron NOTE.mid OUT_PREFIX".into());
    };
    let dir = omnicoustic::library::default_dir().ok_or("no library")?;
    let files = library::Library::open(&dir).map_err(|e| e.to_string())?;
    let organ = files.organ(&files.organs()[0]).map_err(|e| e.to_string())?;
    let text = std::fs::read_to_string(preset).map_err(|e| e.to_string())?;
    let preset: library::preset::organ::OrganPreset = ron::from_str(&text).map_err(|e| e.to_string())?;
    let bytes = std::fs::read(midi_path).map_err(|e| e.to_string())?;
    let file = omnicoustic::MidiFile::parse(&bytes).map_err(|e| e.to_string())?;
    let (messages, end) = file.timed(|m| Some(m.to_vec()));
    let events = midi::events(&messages, 48_000.0);
    let pipes = LibraryPipes::new();
    let options = EngineOptions { trial_mute: flags.flag("--trial-mute") };
    let mut engine =
        OrganEngine::with_options(&organ, &preset, 48_000.0, &pipes, options).map_err(|e| e.to_string())?;
    let rooms = files.organ_rooms().map_err(|e| e.to_string())?;
    engine.set_rooms(&rooms).map_err(|e| e.to_string())?;
    let blocks = ((end + 3.0) * 48_000.0 / BLOCK as f64).ceil() as usize;
    let (mut send, mut wet, mut dry) = (Vec::new(), Vec::new(), Vec::new());
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut used = 0;
    for _ in 0..blocks {
        used += engine.render(&events[used..], &mut l, &mut r);
        for c in 0..2 {
            let mut sum = vec![0.0f32; BLOCK];
            for d in 0..engine.divisions.divisions {
                for (y, x) in sum.iter_mut().zip(engine.divisions.channel(d, c)) {
                    *y += *x;
                }
            }
            dry.extend_from_slice(&sum);
        }
        if let organ::engine::ReverbStage::Room(room) = &engine.output.reverb {
            send.extend_from_slice(&room.send[0]);
            send.extend_from_slice(&room.send[1]);
            wet.extend_from_slice(&room.wet[0]);
            wet.extend_from_slice(&room.wet[1]);
        }
    }
    write(&format!("{prefix}.send.f32"), &send)?;
    write(&format!("{prefix}.wet.f32"), &wet)?;
    write(&format!("{prefix}.dry.f32"), &dry)
}
