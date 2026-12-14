//! Which preset parameters change our render: for each scalar parameter of a
//! preset, set it to another value, render a short passage and compare with
//! the unchanged render. A parameter whose change leaves the audio identical
//! is one the engine does not model (or not for this instrument).
//!
//!   cargo run --release -p probes --example param_effects -- [--only ID,ID...] [--midi OUT.mid] [INSTRUMENT_FILE PRESET]...
//!
//! Parameters that only act behind a switch (bounce, monophonic mode,
//! vibrato, tremolo, the condition seed) are tested with the switch on, in both the reference
//! and the changed render. The passage has loud and soft notes, both pedals
//! and releases. Reads Omnicoustic's library. Prints one TSV line per
//! parameter: preset, identifier, gate, from, to, relative RMS difference,
//! verdict. `--midi` also writes the passage as a MIDI file, for playing the
//! same notes on the trial.
use omnicoustic::library::Library;
use omnicoustic::parameters::Kind;
use omnicoustic::{Parameter, Preset, Score};

/// The switch a parameter acts behind, and the value that turns it on.
fn gate(id: &str) -> Option<(&'static str, f32)> {
    if id.starts_with("bounce_") && id != "bounce_switch" {
        Some(("bounce_switch", 1.))
    } else if id.starts_with("nfx_monophonic_") {
        Some(("nfx_monophonic", 1.))
    } else if id == "nfx_lfo_phase" || id == "nfx_vibrato_offset" {
        Some(("nfx_vibrato", 0.5))
    } else if id == "condition_seed" {
        Some(("condition", 5.))
    } else if id == "nfx_tremolo_phase" {
        Some(("nfx_tremolo_depth", 0.5))
    } else {
        None
    }
}

/// A value clearly different from the current one, inside the range.
fn other_value(p: &Parameter) -> Option<f32> {
    let (lo, hi) = (p.min.max(-1e6), p.max.min(1e6));
    if !(hi > lo) {
        return None;
    }
    match p.kind {
        Kind::Switch | Kind::Integer if hi - lo <= 1. => Some(if p.value >= 0.5 { lo } else { hi }),
        Kind::Integer | Kind::Switch => Some(if p.value + 1. <= hi { p.value + 1. } else { p.value - 1. }),
        Kind::Continuous => {
            let span = hi - lo;
            let up = p.value + 0.3 * span;
            Some(if up <= hi { up } else { p.value - 0.3 * span })
        }
    }
}

fn score() -> Score {
    // Low, middle and high notes, a chord under the sustain pedal, the soft
    // pedal once, soft notes (velocity 30) and releases, so dampers, pedals,
    // the velocity layers and ringing all play.
    let mut s = Score::new(120.).tail(1.0);
    for (beat, note, vel) in [
        (0., "C2", 90),
        (0.5, "C4", 90),
        (0.5, "E4", 90),
        (0.5, "G4", 90),
        (1.0, "C6", 90),
        (2.0, "A3", 90),
        (2.5, "E3", 30),
        (2.5, "C5", 30),
        (3.0, "G4", 60),
    ] {
        s = s.note(beat, 0.75, note, vel).expect("note names");
    }
    s.pedal(0.4, 1.8).soft_at(0.9, 1.2)
}

fn rms_diff(a: &omnicoustic::Audio, b: &omnicoustic::Audio) -> f64 {
    let n = a.left.len().min(b.left.len());
    let (mut d, mut e) = (0f64, 0f64);
    for i in 0..n {
        for (x, y) in [(a.left[i], b.left[i]), (a.right[i], b.right[i])] {
            d += ((x - y) as f64).powi(2);
            e += (x as f64).powi(2);
        }
    }
    (d / e.max(1e-30)).sqrt()
}

fn main() {
    let flags = omnicoustic::cli::Args::from_env();
    let args = flags.positional(&["--only", "--midi"]);
    let only: Option<Vec<String>> = flags.value("--only").map(|list| list.split(',').map(str::to_owned).collect());
    if let Some(path) = flags.value("--midi") {
        std::fs::write(&path, score().to_midi()).expect("write the MIDI file");
        if args.is_empty() {
            return;
        }
    }
    let pairs: Vec<(String, String)> = if args.is_empty() {
        vec![("d4".into(), "NY Steinway D Classical".into())]
    } else {
        args.chunks(2).map(|c| (c[0].to_owned(), c[1].to_owned())).collect()
    };
    let lib = Library::open_default().expect("instrument library");
    let score = score();
    println!("preset\tparameter\tgate\tfrom\tto\trel_rms_diff\tverdict");
    for (file, preset_name) in pairs {
        let inst = lib.instrument(&file).expect("instrument file");
        let base = inst.preset(&preset_name).expect("preset");
        let render = |p: &Preset| inst.player(p, 48_000).map(|pl| pl.render(&score));
        let again = render(&base).expect("base render");
        let noise = rms_diff(&render(&base).expect("base render"), &again);
        eprintln!("{preset_name}: base renders differ by {noise:.2e} between runs");
        for p in base.parameters() {
            if only.as_ref().is_some_and(|o| !o.iter().any(|id| id == p.identifier)) {
                continue;
            }
            // The reference has the parameter's gate on too, so only the parameter differs.
            let mut reference = base.clone();
            let gate_text = match gate(p.identifier) {
                Some((g, v)) if reference.set(g, v).is_ok() => format!("{g}={v}"),
                _ => String::new(),
            };
            let Ok(p) = reference.parameter(p.identifier) else { continue };
            let Some(v) = other_value(&p) else { continue };
            let mut changed = reference.clone();
            if changed.set(p.identifier, v).is_err() {
                continue;
            }
            let reference_audio = if gate_text.is_empty() { Ok(again.clone()) } else { render(&reference) };
            let (d, verdict) = match (reference_audio, render(&changed)) {
                (Ok(r), Ok(a)) => {
                    let d = rms_diff(&r, &a);
                    (d, if d <= noise.max(1e-7) * 2. { "IGNORED" } else { "changes" })
                }
                (Err(e), _) | (_, Err(e)) => {
                    eprintln!("{} = {v}: {}", p.identifier, e);
                    (f64::NAN, "error")
                }
            };
            println!("{preset_name}\t{}\t{gate_text}\t{}\t{v}\t{d:.3e}\t{verdict}", p.identifier, p.value);
        }
    }
}
