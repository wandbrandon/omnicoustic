//! The engine on `LibraryPipes`: flue pipes built from the library, their
//! `rand()` draws in the trial's order, the same render on any number of
//! threads, reeds refused by name, and the demo's muted keys sounding.

use library::Library;
use library::instrument::organ::Organ;
use library::preset::organ::OrganPreset;
use organ::engine::{
    Action, BuildError, BuiltPipe, CRand, EngineOptions, Event, LibraryPipes, OrganEngine, PipeBuilder, PipeRequest,
    PipeSite,
};
use std::cell::RefCell;

fn baroque() -> (Organ, OrganPreset) {
    let library = Library::open(concat!(env!("CARGO_MANIFEST_DIR"), "/../../library")).expect("library/ opens");
    let organ = library.organ(&library.organs()[0]).expect("the organ reads");
    let entry = library.organ_presets().iter().find(|e| e.name == "Baroque Cathedral I").expect("the preset");
    (organ, library.organ_preset(entry).expect("the preset reads"))
}

/// The preset with only the Gedact 8' (keyboard 3, slot 6) drawn.
fn gedact_only(preset: &mut OrganPreset) {
    for keyboard in &mut preset.keyboards {
        for slot in &mut keyboard.slots {
            slot.drawn = false;
        }
    }
    preset.keyboards[2].slots[5].drawn = true;
    preset.reverb.on = false;
    preset.noise_volume_db = -96.0;
}

/// A builder that records where each pipe's draws start.
struct Recording<'a> {
    inner: &'a LibraryPipes,
    starts: RefCell<Vec<(usize, usize, u32, u32)>>,
}

impl PipeBuilder for Recording<'_> {
    fn prepare(&self, requests: &[PipeRequest]) {
        self.inner.prepare(requests);
    }
    fn draws(&self, request: &PipeRequest) -> u32 {
        self.inner.draws(request)
    }
    fn site(&self, request: &PipeRequest) -> Option<PipeSite> {
        self.inner.site(request)
    }
    fn build(&self, request: &PipeRequest, rand: &mut CRand) -> Result<BuiltPipe, BuildError> {
        if self.inner.draws(request) > 0 {
            self.starts.borrow_mut().push((request.rank.division, request.rank.slot, request.key, rand.state()));
        }
        self.inner.build(request, rand)
    }
}

/// Every pipe of the trial's second configure pass that drew `rand()`
/// values (the capture of research/organ/hooks, when it has been made)
/// starts at the same place in the sequence in ours.
#[test]
fn the_pipes_draw_in_the_trial_s_order() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../target/organ/captures/Baroque_Cathedral_I/stop-3.06.k60/pipes.json"
    );
    let Ok(text) = std::fs::read_to_string(path) else {
        eprintln!("no capture at {path}: skipped");
        return;
    };
    // The second pass's records that drew, as (division, stop slot, key, first draw).
    let entries = json_entries(&text);
    let pass = entries.len() / 2;
    let trial: Vec<(usize, usize, u32, u64)> =
        entries[pass..].iter().filter(|e| e.3 > 0).map(|e| (e.0, e.1, e.2, e.4)).collect();
    assert!(trial.len() > 2000, "{} pipes drew", trial.len());

    let (organ, mut preset) = baroque();
    gedact_only(&mut preset);
    let pipes = LibraryPipes::new();
    let recording = Recording { inner: &pipes, starts: RefCell::new(Vec::new()) };
    OrganEngine::new(&organ, &preset, 48_000.0, &recording).expect("sets up");
    let ours = recording.starts.borrow();
    assert_eq!(ours.len(), trial.len(), "pipes that draw");
    let mut wrong = Vec::new();
    for (o, t) in ours.iter().zip(&trial) {
        let expected = CRand::after(t.3).state();
        if (o.0, o.1, o.2) != (t.0, t.1, t.2) || o.3 != expected {
            wrong.push((*o, *t));
        }
    }
    assert!(wrong.is_empty(), "{} of {} pipes differ, first {:?}", wrong.len(), ours.len(), wrong.first());
}

/// (division, stop slot, key, rand_count, rand_first) of each configure
/// call of a capture's pipes.json, read without a JSON library.
fn json_entries(text: &str) -> Vec<(usize, usize, u32, u32, u64)> {
    fn field(object: &str, name: &str) -> Option<u64> {
        let at = object.find(&format!("\"{name}\": "))? + name.len() + 4;
        let digits: String = object[at..].chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    }
    text.split("\"seq\":")
        .skip(1)
        .filter_map(|o| {
            Some((
                field(o, "division")? as usize,
                field(o, "stop")? as usize,
                field(o, "key")? as u32,
                field(o, "rand_count")? as u32,
                field(o, "rand_first")?,
            ))
        })
        .collect()
}

fn render(engine: &mut OrganEngine, events: &[Event], frames: usize) -> Vec<f32> {
    let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
    engine.render(events, &mut left, &mut right);
    left.extend(right);
    left
}

fn note(key: u32) -> [Event; 2] {
    [
        Event { frame: 1_000, action: Action::NoteOn { keyboard: 2, key, velocity: 0.8 } },
        Event { frame: 24_000, action: Action::NoteOff { keyboard: 2, key } },
    ]
}

#[test]
fn the_render_does_not_depend_on_the_thread_count() {
    let (organ, mut preset) = baroque();
    gedact_only(&mut preset);
    let run = |threads: usize| {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().expect("a pool");
        pool.install(|| {
            let pipes = LibraryPipes::new();
            let mut engine = OrganEngine::new(&organ, &preset, 48_000.0, &pipes).expect("sets up");
            render(&mut engine, &note(60), 32_768)
        })
    };
    let one = run(1);
    assert!(one.iter().any(|&x| x != 0.0), "the note sounds");
    assert!(one == run(5), "the same bits on one thread and on five");
}

#[test]
fn a_drawn_reed_sounds() {
    let (organ, mut preset) = baroque();
    gedact_only(&mut preset);
    // The pedal's Posaunen Bass 32' is a reed.
    let slot = preset.keyboards[0].slots.iter_mut().find(|s| s.stop.as_deref() == Some("R32PosB"));
    slot.expect("the pedal has a Posaunen Bass").drawn = true;
    let pipes = LibraryPipes::new();
    let mut engine = OrganEngine::new(&organ, &preset, 48_000.0, &pipes).expect("a drawn reed is built");
    let events = [
        Event { frame: 1_000, action: Action::NoteOn { keyboard: 0, key: 48, velocity: 0.8 } },
        Event { frame: 40_000, action: Action::NoteOff { keyboard: 0, key: 48 } },
    ];
    let out = render(&mut engine, &events, 49_152);
    assert!(out.iter().all(|x| x.is_finite()), "finite");
    assert!(out.iter().any(|&x| x.abs() > 1e-4), "the reed sounds");
}

#[test]
fn the_demo_s_muted_keys_sound_unless_the_trial_s_mute_is_on() {
    let (organ, mut preset) = baroque();
    gedact_only(&mut preset);
    let play = |options: EngineOptions| {
        let pipes = LibraryPipes::new();
        let mut engine = OrganEngine::with_options(&organ, &preset, 48_000.0, &pipes, options).expect("sets up");
        render(&mut engine, &note(42), 32_768)
    };
    let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(peak(&play(EngineOptions::default())) > 1e-4, "key 42 sounds in the product");
    assert_eq!(peak(&play(EngineOptions { trial_mute: true })), 0.0, "and is silent with the trial's mute");
}

/// The master gain is the organ's level (-32 dB for the church organ) plus
/// the preset's volume: the render of one Gedact note peaks near -37 dBFS,
/// as the trial's does (research/organ/notes/join.md).
#[test]
fn the_master_gain_carries_the_organ_s_level() {
    let (organ, mut preset) = baroque();
    gedact_only(&mut preset);
    preset.volume_db = 0.0;
    let pipes = LibraryPipes::new();
    let mut engine = OrganEngine::new(&organ, &preset, 48_000.0, &pipes).expect("sets up");
    let expected = 10f32.powf(organ.master.level_db / 20.0);
    assert!((engine.output.master.value / expected - 1.0).abs() < 1e-5, "{}", engine.output.master.value);
    let out = render(&mut engine, &note(60), 32_768);
    let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(peak > 0.005 && peak < 0.05, "peak {peak}");
}

/// A second engine from the same builder solves no autotune again: the
/// cache holds every result.
#[test]
fn a_second_build_is_served_from_the_autotune_cache() {
    let (organ, mut preset) = baroque();
    gedact_only(&mut preset);
    let pipes = LibraryPipes::new();
    let first = std::time::Instant::now();
    OrganEngine::new(&organ, &preset, 48_000.0, &pipes).expect("sets up");
    let first = first.elapsed();
    let held = pipes.cache().len();
    assert!(held > 1000, "{held} results");
    let second = std::time::Instant::now();
    OrganEngine::new(&organ, &preset, 48_000.0, &pipes).expect("sets up");
    let second = second.elapsed();
    assert_eq!(pipes.cache().len(), held, "nothing new was solved");
    eprintln!("first build {first:?}, second {second:?}, {held} autotunes held");
    assert!(second < first);
}
