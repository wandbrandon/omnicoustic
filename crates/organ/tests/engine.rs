//! The engine around the pipes with a test synth: the church organ's
//! "Baroque Cathedral I" set up from the library, keys through the
//! couplers to ranks, voices starting and stopping at their sample
//! offsets, the case resonance's tail and the polyphony limit.

use library::Library;
use library::instrument::organ::Organ;
use library::preset::organ::OrganPreset;
use organ::audio::AudioBuf;
use organ::engine::{
    Action, BLOCK, BuildError, BuiltPipe, CRand, Event, OrganEngine, PipeBuilder, PipeOutput, PipeRequest, PipeSynth,
    PipeVoice,
};

/// A pipe that sounds a constant from its note-on offset to its note-off
/// offset, then stops.
#[derive(Default)]
struct TestPipe {
    level: f32,
    start: Option<u32>,
    stop: Option<u32>,
    sounding: bool,
}

impl PipeSynth for TestPipe {
    fn set_wind(&mut self, _wind: &[f32]) {}
    fn render(&mut self, _tremulant: &AudioBuf, _on: bool) {}
    fn output(&mut self, out: &mut AudioBuf) {
        let start = self.start.take().unwrap_or(0) as usize;
        let stop = self.stop.take().map_or(out.frames as usize, |s| s as usize);
        let level = self.level;
        let samples = out.channel_mut(0);
        samples.fill(0.0);
        if self.sounding || stop < samples.len() {
            samples[start..stop].fill(level);
        }
        if stop < samples.len() {
            self.sounding = false;
        }
    }
    fn is_finished(&self) -> bool {
        !self.sounding
    }
    fn is_dead(&self) -> bool {
        false
    }
    fn reset(&mut self) {
        self.sounding = false;
    }
}

impl PipeVoice for TestPipe {
    fn note_on(&mut self, offset: u32, _velocity: f32, _retrigger: bool) {
        self.start = Some(offset);
        self.sounding = true;
    }
    fn note_off(&mut self, offset: u32) -> bool {
        self.stop = Some(offset);
        true
    }
    fn age(&self) -> f32 {
        if self.sounding { 1.0 } else { 0.0 }
    }
}

const DELAY: u32 = 100;

struct TestPipes;

impl PipeBuilder for TestPipes {
    fn draws(&self, _request: &PipeRequest) -> u32 {
        1
    }
    fn build(&self, request: &PipeRequest, rand: &mut CRand) -> Result<BuiltPipe, BuildError> {
        rand.draw();
        // A level that names the rank's division, so the output says which played.
        let level = 0.001 * (1 + request.rank.division) as f32;
        let output = PipeOutput { delay: DELAY, dry: 1.0, send: 0.0 };
        Ok(BuiltPipe {
            voice: Box::new(TestPipe { level, ..TestPipe::default() }),
            channels: 1,
            outputs: vec![vec![output]; request.output_channels],
            gain_db: 0.0,
        })
    }
}

fn church_organ() -> (Organ, Vec<(String, OrganPreset)>) {
    let library = Library::open(concat!(env!("CARGO_MANIFEST_DIR"), "/../../library")).expect("library/ opens");
    let organ = library.organ(&library.organs()[0]).expect("the organ reads");
    let presets = library
        .organ_presets()
        .iter()
        .map(|e| {
            let p = library.organ_preset(e).expect("the preset reads");
            (p.identity.name.clone(), p)
        })
        .collect();
    (organ, presets)
}

fn baroque() -> (Organ, OrganPreset) {
    let (organ, presets) = church_organ();
    let preset = presets.into_iter().find(|(n, _)| n == "Baroque Cathedral I").expect("the preset exists").1;
    (organ, preset)
}

fn render(engine: &mut OrganEngine, events: &[Event], frames: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
    engine.render(events, &mut left, &mut right);
    (left, right)
}

/// Every factory preset sets up. "Progressive" names style F8TrFl in slot
/// 2.2, which the library's organ lacks: the original's style lookup answers
/// the first style then, so the slot holds that style's rank and the first
/// style's code counts for the slot's duplicates.
#[test]
fn every_factory_preset_sets_up() {
    let (organ, presets) = church_organ();
    for (name, preset) in &presets {
        let engine = OrganEngine::new(&organ, preset, 48000.0, &TestPipes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(!engine.ranks.is_empty(), "{name}: no ranks");
    }
}

#[test]
fn an_unknown_style_plays_the_first_style() {
    let (organ, presets) = church_organ();
    let progressive = &presets.iter().find(|(n, _)| n == "Progressive").expect("the preset exists").1;
    assert!(organ.style("F8TrFl").is_none());
    let ranks = organ::engine::setup::resolve_ranks(&organ, progressive).expect("sets up");
    let first = &organ.styles[0];
    let stolen = ranks
        .iter()
        .filter(|r| r.division == 2 && r.slot == 2)
        .map(|r| organ.stops[r.stop].code.as_str())
        .collect::<Vec<_>>();
    assert_eq!(stolen, first.members.iter().map(String::as_str).collect::<Vec<_>>());
}

#[test]
fn a_key_starts_its_ranks_at_its_offset_and_the_case_rings_after() {
    let (organ, mut preset) = baroque();
    preset.output.limiter.on = false;
    preset.volume_db = 0.0;
    let mut engine = OrganEngine::new(&organ, &preset, 48000.0, &TestPipes).expect("sets up");
    let at = 1000u64;
    let events = [
        Event { frame: at, action: Action::NoteOn { keyboard: 1, key: 60, velocity: 1.0 } },
        Event { frame: 9000, action: Action::NoteOff { keyboard: 1, key: 60 } },
    ];
    let (left, _right) = render(&mut engine, &events, 48000);
    // Nothing before the first pipe's delay.
    let first = left.iter().position(|&v| v != 0.0).expect("it sounds");
    assert_eq!(first as u64, at + u64::from(DELAY));
    // Sounding through the note, and a tail after it from the case
    // resonance, decaying.
    let after = 9000 + DELAY as usize + 200;
    let tail: f32 = left[after..after + 4800].iter().map(|v| v.abs()).sum();
    let later: f32 = left[after + 9600..after + 14400].iter().map(|v| v.abs()).sum();
    assert!(tail > 0.0, "no tail after the release");
    assert!(later < tail, "the tail does not decay");
    assert!(engine.voices.active.is_empty(), "pipes still active");
}

#[test]
fn renders_are_deterministic_and_block_aligned_events_land_alike() {
    let (organ, preset) = baroque();
    let events: Vec<Event> = (0..12)
        .flat_map(|i| {
            let key = 48 + 2 * i;
            [
                Event {
                    frame: 300 * i as u64 + 7,
                    action: Action::NoteOn { keyboard: (i % 4) as usize, key, velocity: 0.8 },
                },
                Event { frame: 300 * i as u64 + 5000, action: Action::NoteOff { keyboard: (i % 4) as usize, key } },
            ]
        })
        .collect::<Vec<_>>();
    let mut events = events;
    events.sort_by_key(|e| e.frame);
    let mut a = OrganEngine::new(&organ, &preset, 48000.0, &TestPipes).expect("sets up");
    let mut b = OrganEngine::new(&organ, &preset, 48000.0, &TestPipes).expect("sets up");
    let ra = render(&mut a, &events, 24000);
    // The same in host blocks of 256.
    let (mut l, mut r) = (vec![0.0; 24000 / 256 * 256], vec![0.0; 24000 / 256 * 256]);
    let mut used = 0;
    for (lc, rc) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        used += b.render(&events[used..], lc, rc);
    }
    assert_eq!(&ra.0[..l.len()], &l[..]);
    assert_eq!(&ra.1[..r.len()], &r[..]);
    assert_eq!(BLOCK, 64);
}

#[test]
fn the_polyphony_limit_steals_the_lowest_priority() {
    let (organ, preset) = baroque();
    let mut engine = OrganEngine::new(&organ, &preset, 48000.0, &TestPipes).expect("sets up");
    engine.voices.polyphony = 3;
    let events: Vec<Event> = (0..6)
        .map(|i| Event { frame: i, action: Action::NoteOn { keyboard: 2, key: 50 + i as u32, velocity: 1.0 } })
        .collect();
    render(&mut engine, &events, 64 * 4);
    let unstolen = engine.voices.active.iter().filter(|&&i| !engine.voices.pipes[i].generator.is_stolen()).count();
    assert!(unstolen <= 3, "{unstolen} voices sound over a limit of 3");
}

#[test]
fn a_coupler_sounds_the_coupled_division() {
    let (organ, mut preset) = baroque();
    // Only coupler 3 (keyboard 2 → division 1) on.
    preset.registration.couplers.fill(false);
    let mut engine = OrganEngine::new(&organ, &preset, 48000.0, &TestPipes).expect("sets up");
    let coupler = preset.couplers.iter().position(|c| c.from == 2 && c.to == 1).expect("a 2 → 1 coupler");
    let key = 60;
    let events = [
        Event { frame: 0, action: Action::Coupler { index: coupler, on: true } },
        Event { frame: 0, action: Action::NoteOn { keyboard: 2, key, velocity: 1.0 } },
    ];
    render(&mut engine, &events, 128);
    let divisions: std::collections::BTreeSet<usize> =
        engine.voices.active.iter().map(|&i| engine.voices.pipes[i].division).collect();
    assert!(divisions.contains(&2) && divisions.contains(&1), "divisions sounding: {divisions:?}");
}
