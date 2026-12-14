//! The noises and the room in the engine: the library's organ rooms cover
//! every preset, the noises draw as many `rand()` values as the trial's
//! prepare, a key plays its press and release noises through the noise
//! lines, and the room rings on after the pipes and the case have stopped.

use library::Library;
use library::instrument::organ::Organ;
use library::preset::organ::OrganPreset;
use library::room::RoomSource;
use organ::audio::AudioBuf;
use organ::engine::reverb::OrganRoom;
use organ::engine::{
    Action, BuildError, BuiltPipe, CRand, Event, OrganEngine, PipeBuilder, PipeOutput, PipeRequest, PipeSite,
    PipeSynth, PipeVoice, ReverbStage, noise,
};

const LIBRARY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../library");

/// A pipe sounding a constant while held (0 for a silent organ).
#[derive(Default)]
struct HeldPipe {
    level: f32,
    sounding: bool,
}

impl PipeSynth for HeldPipe {
    fn set_wind(&mut self, _wind: &[f32]) {}
    fn render(&mut self, _tremulant: &AudioBuf, _on: bool) {}
    fn output(&mut self, out: &mut AudioBuf) {
        let level = if self.sounding { self.level } else { 0.0 };
        out.channel_mut(0).fill(level);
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

impl PipeVoice for HeldPipe {
    fn note_on(&mut self, _offset: u32, _velocity: f32, _retrigger: bool) {
        self.sounding = true;
    }
    fn note_off(&mut self, _offset: u32) -> bool {
        self.sounding = false;
        true
    }
    fn age(&self) -> f32 {
        if self.sounding { 1.0 } else { 0.0 }
    }
}

/// Pipes the placement can place (one channel each, at their key).
struct PlacedPipes {
    level: f32,
}

impl PipeBuilder for PlacedPipes {
    fn draws(&self, _request: &PipeRequest) -> u32 {
        0
    }
    fn build(&self, request: &PipeRequest, _rand: &mut CRand) -> Result<BuiltPipe, BuildError> {
        let output = PipeOutput { delay: 0, dry: 1.0, send: 0.0 };
        Ok(BuiltPipe {
            voice: Box::new(HeldPipe { level: self.level, sounding: false }),
            channels: 1,
            outputs: vec![vec![output]; request.output_channels],
            gain_db: 0.0,
        })
    }
    fn site(&self, request: &PipeRequest) -> Option<PipeSite> {
        Some(PipeSite { pitch: f64::from(request.key), open_end_m: None })
    }
}

fn library() -> (Library, Organ) {
    let library = Library::open(LIBRARY).expect("library/ opens");
    let organ = library.organ(&library.organs()[0]).expect("the organ reads");
    (library, organ)
}

fn preset(library: &Library, name: &str) -> OrganPreset {
    library
        .organ_presets()
        .iter()
        .map(|e| library.organ_preset(e).expect("the preset reads"))
        .find(|p| p.identity.name == name)
        .expect("the preset exists")
}

fn render(engine: &mut OrganEngine, events: &[Event], frames: usize) -> Vec<f32> {
    let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
    engine.render(events, &mut left, &mut right);
    left
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

#[test]
fn the_rooms_file_holds_every_room_the_presets_name() {
    let (library, _) = library();
    let rooms = library.organ_rooms().expect("the organ's rooms read");
    for entry in library.organ_presets() {
        let preset = library.organ_preset(entry).expect("the preset reads");
        let room = rooms.iter().find(|r| r.name == preset.reverb.room);
        assert!(
            room.is_some_and(|r| matches!(r.source, RoomSource::Synthesized(_))),
            "{}: room {:?}",
            preset.identity.name,
            preset.reverb.room
        );
    }
}

/// runtime.md: the noise manager draws 2 + 1016 values per configure pass.
#[test]
fn the_noises_draw_as_the_trial_does() {
    let (library, organ) = library();
    let preset = preset(&library, "Baroque Cathedral I");
    assert_eq!(noise::rand_draws(&organ, &preset), 2 + 1016);
}

/// The room convolves the send with its impulse at no latency.
#[test]
fn the_room_rings_from_its_send() {
    let (library, _) = library();
    let rooms = library.organ_rooms().expect("the organ's rooms read");
    let preset = preset(&library, "Baroque Cathedral I");
    let mut room = OrganRoom::new(&rooms, &preset, 48000.0, 64).expect("synthesises").expect("the reverb is on");
    assert_eq!(room.name, "Cathedral");
    let mut tail = Vec::new();
    for b in 0..1500 {
        for s in &mut room.send {
            s.fill(0.0);
            if b == 0 {
                s[0] = 1.0;
            }
        }
        let mut out = [vec![0.0f32; 64], vec![0.0f32; 64]];
        room.process(&mut out);
        tail.extend_from_slice(&out[0]);
    }
    assert!(tail.iter().all(|v| v.is_finite()));
    // The pre-delay (30 ms) is silent but for the resampler's ripple; the
    // room is still audible 1.5 s on.
    assert!(peak(&tail[..1300]) < 1e-9);
    assert!(peak(&tail[1500..20000]) > 1e-3);
    assert!(peak(&tail[72_000..76_800]) > 1e-5);
}

#[test]
fn a_key_plays_its_press_and_release_noises() {
    let (library, organ) = library();
    let preset = preset(&library, "Baroque Cathedral I");
    let mut engine = OrganEngine::new(&organ, &preset, 48000.0, &PlacedPipes { level: 0.0 }).expect("sets up");
    assert!(engine.divisions.noise.is_some(), "the noises are placed");
    let events = [
        Event { frame: 2000, action: Action::NoteOn { keyboard: 1, key: 60, velocity: 1.0 } },
        Event { frame: 24_000, action: Action::NoteOff { keyboard: 1, key: 60 } },
    ];
    let out = render(&mut engine, &events, 48_000);
    assert!(out.iter().all(|v| v.is_finite()));
    assert_eq!(peak(&out[..2000]), 0.0, "nothing before the key");
    let press = peak(&out[2000..12_000]);
    let release = peak(&out[24_000..34_000]);
    assert!(press > 1e-6 && press < 1.0, "press noise {press}");
    assert!(release > 1e-6 && release < 1.0, "release noise {release}");
}

#[test]
fn the_room_rings_on_after_the_pipes_and_the_case() {
    let (library, organ) = library();
    let mut preset = preset(&library, "Baroque Cathedral I");
    preset.noise_volume_db = -200.0;
    let rooms = library.organ_rooms().expect("the organ's rooms read");
    let events = [
        Event { frame: 0, action: Action::NoteOn { keyboard: 1, key: 60, velocity: 1.0 } },
        Event { frame: 9600, action: Action::NoteOff { keyboard: 1, key: 60 } },
    ];
    let mut tails = Vec::new();
    for with_room in [false, true] {
        let mut engine = OrganEngine::new(&organ, &preset, 48000.0, &PlacedPipes { level: 0.01 }).expect("sets up");
        if with_room {
            engine.set_rooms(&rooms).expect("the room synthesises");
            assert!(matches!(engine.output.reverb, ReverbStage::Room(_)));
        }
        let out = render(&mut engine, &events, 96_000);
        // 1.2 s after the release: the case resonance has gone.
        tails.push(peak(&out[67_200..96_000]));
    }
    assert!(tails[0] < 1e-6, "dry tail {}", tails[0]);
    assert!(tails[1] > 1e-5, "room tail {}", tails[1]);
}

/// The send bus runs through the same stages as the dry bus, the spatial
/// diffuser included (DivisionBuffers::render runs a diffuser on each bus,
/// configured alike), so one pipe's send is its dry signal times a constant.
/// Without the diffuser on the send bus the two decorrelate.
#[test]
fn the_send_bus_follows_the_dry_bus_through_the_diffuser() {
    let (library, organ) = library();
    let mut preset = preset(&library, "Baroque Cathedral I");
    preset.noise_volume_db = -200.0;
    let rooms = library.organ_rooms().expect("the organ's rooms read");
    let mut engine = OrganEngine::new(&organ, &preset, 48000.0, &PlacedPipes { level: 0.01 }).expect("sets up");
    engine.set_rooms(&rooms).expect("the room synthesises");
    assert!(engine.divisions.send.as_ref().is_some_and(|s| s.diffuser.is_some()), "the send bus has a diffuser");
    let events = [Event { frame: 0, action: Action::NoteOn { keyboard: 1, key: 60, velocity: 1.0 } }];
    let (mut left, mut right) = (vec![0.0f32; 64], vec![0.0f32; 64]);
    let mut series = vec![(Vec::new(), Vec::new()); engine.divisions.divisions * 2];
    for block in 0..300 {
        engine.render(if block == 0 { &events } else { &[] }, &mut left, &mut right);
        for (i, (dry, send)) in series.iter_mut().enumerate() {
            let (d, c) = (i / 2, i % 2);
            dry.extend_from_slice(engine.divisions.channel(d, c));
            send.extend_from_slice(engine.divisions.send_channel(d, c).expect("the send bus"));
        }
    }
    let mut compared = 0;
    for (dry, send) in &series {
        let both: f64 = dry.iter().zip(send).map(|(&d, &s)| f64::from(d) * f64::from(s)).sum();
        let dry_energy: f64 = dry.iter().map(|&d| f64::from(d) * f64::from(d)).sum();
        let send_energy: f64 = send.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
        if dry_energy > 0.0 && send_energy > 0.0 {
            let correlation = both / (dry_energy * send_energy).sqrt();
            assert!(correlation > 0.9999, "send against dry {correlation}");
            compared += 1;
        }
    }
    assert!(compared > 0, "a bus sounded");
}
