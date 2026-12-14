//! The flue set-up on the repository's library: every flue pipe of the
//! church organ built into a voice through a factory preset's slot, and one
//! real pipe built and played through the generator.

use library::Library;
use library::instrument::organ::{Organ, Pipe};
use library::preset::organ::{OrganPreset, Slot};
use organ::audio::AudioBuf;
use organ::engine::{PipeSynth, PipeVoice};
use organ::flue::FlueVoice;
use organ::flue::setup::{NOISE_SEED_BASE, PipeContext, PipeModel, SetupError, Tuning, build_voice, configure};
use organ::generator::{PipeGenerator, PipeState};
use organ::libc_rand::CRand;
use std::time::Instant;

fn library() -> Library {
    Library::open(concat!(env!("CARGO_MANIFEST_DIR"), "/../../library")).expect("library/ opens")
}

fn church_organ(library: &Library, preset: Option<&str>) -> (Organ, OrganPreset) {
    let [entry] = library.organs() else { panic!("one organ") };
    let organ = library.organ(entry).expect("the organ reads");
    let entries = library.organ_presets();
    let entry = match preset {
        Some(name) => entries.iter().find(|e| e.name == name).unwrap_or_else(|| panic!("the preset {name}")),
        None => entries.first().expect("a factory preset"),
    };
    (organ, library.organ_preset(entry).expect("the preset reads"))
}

fn tuning(preset: &OrganPreset) -> Tuning {
    Tuning::new(preset.tuning.diapason_hz, preset.tuning.temperament)
}

fn context<'a>(
    organ: &'a Organ,
    preset: &'a OrganPreset,
    slot: &'a Slot,
    tuning: &'a Tuning,
    division: u32,
) -> PipeContext<'a> {
    PipeContext {
        slot,
        temperament: &preset.tuning.temperament_cents,
        tuning,
        constants: &organ.pipes,
        wind_source: 0,
        host_rate: 48000.0,
        host_frames: 64,
        noise_seed: NOISE_SEED_BASE,
        division,
        stop_slot: 0,
    }
}

#[test]
fn every_flue_pipe_builds_a_voice() {
    let library = library();
    let (organ, preset) = church_organ(&library, None);
    let tuning = tuning(&preset);
    let slot = preset.keyboards.iter().flat_map(|k| &k.slots).find(|s| s.stop.is_some()).expect("a drawn slot");
    let cx = context(&organ, &preset, slot, &tuning, 1);
    let (mut pipes, mut voices, mut silent, mut windway, mut demo_muted) = (0, 0, 0, 0, 0);
    let (mut model_time, mut voice_time) = (0.0f64, 0.0f64);
    for stop in &organ.stops {
        let Pipe::Flue(flue) = &stop.pipe else { continue };
        if stop.compass.disabled {
            continue;
        }
        for index in 0..=stop.compass.high - stop.compass.low {
            let t = Instant::now();
            let model = PipeModel::build(stop, flue, index, &cx)
                .unwrap_or_else(|e| panic!("{} key index {index}: {e}", stop.code));
            model_time += t.elapsed().as_secs_f64();
            pipes += 1;
            assert!(model.fundamental.is_finite() && model.fundamental > 0.0, "{}: f0", stop.code);
            if [42, 44, 46, 85, 87, 90, 92, 94].contains(&model.key) {
                demo_muted += 1;
            }
            let t = Instant::now();
            match configure::configure(&model, &mut CRand::default()) {
                Ok(voice) => {
                    voices += 1;
                    assert!(voice.jet.delay_coefficient.is_finite() && voice.regime.margin > 0.0, "{}", stop.code);
                }
                // The original asserts on the windway jet's 0/0 gain-table scale.
                Err(SetupError::TableScale) => windway += 1,
                Err(SetupError::InvalidPipe) => silent += 1,
                Err(e) => panic!("{} key index {index}: {e}", stop.code),
            }
            voice_time += t.elapsed().as_secs_f64();
        }
    }
    eprintln!(
        "{pipes} flue pipes: {voices} voices, {silent} silent (modes, autotune or jet delay), {windway} windway \
         (not configurable, as in the original), {demo_muted} on the demo's muted keys"
    );
    eprintln!(
        "build {:.2} ms and configure {:.3} ms per pipe on average ({:.1} s in all)",
        1e3 * model_time / pipes as f64,
        1e3 * voice_time / pipes as f64,
        model_time + voice_time
    );
    assert!(pipes > 5000 && voices * 10 > pipes * 7);
    assert!(demo_muted > 0);
}

/// The lag, in samples, of the strongest normalised autocorrelation peak
/// with a lag between `min` and `max`, refined by a parabola, and the
/// correlation there.
fn period(x: &[f32], min: usize, max: usize) -> (f64, f64) {
    let corr = |lag: usize| -> f64 {
        let n = x.len() - lag;
        let (mut xy, mut xx, mut yy) = (0.0f64, 0.0f64, 0.0f64);
        for i in 0..n {
            let (a, b) = (x[i] as f64, x[i + lag] as f64);
            xy += a * b;
            xx += a * a;
            yy += b * b;
        }
        xy / (xx * yy).sqrt()
    };
    let c: Vec<f64> = (0..=max + 1).map(|l| if l >= min.saturating_sub(1) { corr(l) } else { 0.0 }).collect();
    let best = (min..=max).max_by(|&a, &b| c[a].total_cmp(&c[b])).expect("a lag");
    let (l, m, r) = (c[best - 1], c[best], c[best + 1]);
    (best as f64 + 0.5 * (l - r) / (l - 2.0 * m + r), m)
}

#[test]
fn a_real_pipe_sounds_at_its_pitch() {
    let library = library();
    let (organ, preset) = church_organ(&library, Some("Baroque Cathedral I"));
    let tuning = tuning(&preset);
    // The Prinzipal 8' of the first manual (keyboard 0 is the pedal).
    let (division, slot) = preset
        .keyboards
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(k, kb)| kb.slots.iter().find(|s| s.stop.as_deref() == Some("F8Pzpl")).map(|s| (k as u32, s)))
        .expect("a Prinzipal 8' on a manual");
    let stop = organ.stops.iter().find(|s| s.code == "F8Pzpl").expect("the stop");
    let Pipe::Flue(flue) = &stop.pipe else { panic!("a flue") };
    let cx = context(&organ, &preset, slot, &tuning, division);
    let key_index = 60 - stop.compass.low;
    let t = Instant::now();
    let model = PipeModel::build(stop, flue, key_index, &cx).expect("the model builds");
    let mut voice: FlueVoice = build_voice(stop, key_index, &cx, &mut CRand::default()).expect("the voice builds");
    eprintln!("Prinzipal 8' key 60 built in {:.2} ms", t.elapsed().as_secs_f64() * 1e3);
    assert!(model.valid);
    voice.reset();
    voice.note_on(0, 1.0, false);
    let channels = voice.output.channels;
    let frames = 64u32;
    let mut generator = PipeGenerator {
        key: voice.key,
        synth: voice,
        state: PipeState::Sounding { held: true },
        output: AudioBuf { channels, frames, data: vec![0.0; (channels * frames) as usize] },
        tremulant: AudioBuf { channels: 1, frames, data: vec![0.0; frames as usize] },
        ..PipeGenerator::default()
    };
    generator.gain.set_frames(1.0, 0.0);
    // Two seconds at the nominal wind.
    let rate = 48000.0;
    let wind = vec![0.5f32; frames as usize];
    let mut out: Vec<f32> = Vec::new();
    for _ in 0..(2.0 * rate / frames as f64) as usize {
        generator.render_block(&wind);
        let b = &generator.output;
        out.extend(
            (0..frames as usize).map(|n| (0..channels as usize).map(|c| b.data[c * frames as usize + n]).sum::<f32>()),
        );
    }
    assert!(out.iter().all(|x| x.is_finite()), "finite");
    assert!(!generator.synth.dead, "the pipe did not blow up");
    let tail = &out[out.len() - (rate as usize / 2)..];
    let rms = (tail.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / tail.len() as f64).sqrt();
    let expected = model.fundamental;
    let (lag, correlation) = period(tail, (rate / (expected * 1.2)) as usize, (rate / (expected / 1.2)) as usize);
    let pitch = rate / lag;
    let cents = 1200.0 * (pitch / expected).log2();
    eprintln!(
        "steady rms {rms:.4}; period correlation {correlation:.6}; pitch {pitch:.3} Hz against the model's f0 \
         {expected:.3} Hz ({cents:+.2} cents), jet frequency {:.3} Hz",
        model.autotune.jet_frequency
    );
    assert!(rms > 1e-3, "it sounds");
    assert!(correlation > 0.99, "periodic");
    // The oscillation settles a little off the nominal pitch (the jet's
    // delay and the modes' inharmonicity); a quarter-tone bounds it.
    assert!(cents.abs() < 25.0, "at its pitch");
}
