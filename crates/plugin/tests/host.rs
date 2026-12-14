//! The plugin loaded through the CLAP interface, the way hosts load it
//! (clack-host, in process): notes and pedals as events, parameters as
//! automation, state saved and restored. The VST3 and Audio Unit builds
//! wrap this same plugin; `scripts/plugin/install.sh --validate` checks the
//! Audio Unit with Apple's auval. Needs Omnicoustic's instrument library
//! (skipped without it).
use clack_extensions::params::PluginParams;
use clack_extensions::state::PluginState;
use clack_host::events::event_types::{MidiEvent, NoteOffEvent, NoteOnEvent, ParamValueEvent};
use clack_host::events::{Match, Pckn};
use clack_host::prelude::*;
use clack_plugin::entry::SinglePluginEntry;
use omnicoustic_plugin::{HARDNESS, INSTRUMENT, INSTRUMENTS, Omnicoustic, REVERB};
use std::time::{Duration, Instant};

const BLOCK: u32 = 512;
const RATE: f64 = 48_000.;
const BLOCKS_PER_SECOND: u32 = RATE as u32 / BLOCK;

struct TestHost;
struct TestShared;
struct TestMainThread;

impl HostHandlers for TestHost {
    type Shared<'a> = TestShared;
    type MainThread<'a> = TestMainThread;
    type AudioProcessor<'a> = ();
}

impl SharedHandler<'_> for TestShared {
    fn request_restart(&self) {}
    fn request_process(&self) {}
    fn request_callback(&self) {}
}

impl MainThreadHandler<'_> for TestMainThread {}

fn instance() -> PluginInstance<TestHost> {
    let path = std::ffi::CString::new(env!("CARGO_MANIFEST_DIR")).expect("a path without a NUL");
    instance_of(&PluginEntry::load_from_clack::<SinglePluginEntry<Omnicoustic>>(&path).expect("the entry loads"))
}

fn instance_of(entry: &PluginEntry) -> PluginInstance<TestHost> {
    let info = HostInfo::new("omnicoustic tests", "Omnicoustic", "", "0").expect("host strings without a NUL");
    PluginInstance::<TestHost>::new(|_| TestShared, |_| TestMainThread, entry, c"audio.omnicoustic.omnicoustic", &info)
        .expect("the plugin instantiates")
}

/// A started plugin and its buffers.
struct Running {
    processor: StartedPluginAudioProcessor<TestHost>,
    outputs: AudioPorts,
    left: Vec<f32>,
    right: Vec<f32>,
    frames: u64,
}

impl Running {
    fn start(instance: &mut PluginInstance<TestHost>) -> Self {
        let config = PluginAudioConfiguration { sample_rate: RATE, min_frames_count: 1, max_frames_count: BLOCK };
        let processor =
            instance.activate(|_, _| (), config).expect("activate").start_processing().expect("start processing");
        Running {
            processor,
            outputs: AudioPorts::with_capacity(2, 1),
            left: vec![0.; BLOCK as usize],
            right: vec![0.; BLOCK as usize],
            frames: 0,
        }
    }

    /// One block with `events` (in time order); returns its peak.
    fn block(&mut self, events: &EventBuffer) -> f32 {
        let inputs = InputAudioBuffers::empty();
        let mut outputs = self.outputs.with_output_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_output_only([&mut self.left[..], &mut self.right[..]].into_iter()),
        }]);
        self.processor
            .process(&inputs, &mut outputs, &events.as_input(), &mut OutputEvents::void(), Some(self.frames), None)
            .expect("process");
        self.frames += BLOCK as u64;
        self.left.iter().chain(&self.right).fold(0f32, |m, v| m.max(v.abs()))
    }

    fn quiet(&mut self) -> f32 {
        self.block(&EventBuffer::new())
    }
}

fn note(on: bool, time: u32, key: u16) -> EventBuffer {
    let mut events = EventBuffer::new();
    push_note(&mut events, on, time, key);
    events
}

fn push_note(events: &mut EventBuffer, on: bool, time: u32, key: u16) {
    let at = Pckn::new(0u16, 0u16, key, Match::All);
    if on {
        events.push(&NoteOnEvent::new(time, at, 0.8));
    } else {
        events.push(&NoteOffEvent::new(time, at, 0.));
    }
}

fn param(id: ClapId, value: f64) -> EventBuffer {
    let mut events = EventBuffer::new();
    events.push(&ParamValueEvent::new(0, id, Pckn::match_all(), value));
    events
}

/// Plays `key` every half second of wall time until it sounds (the worker
/// prepares the instrument meanwhile); returns the loudest block.
fn until_it_sounds(run: &mut Running, key: u16) -> f32 {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(30) {
        let peak = press(run, key);
        if peak > 0.01 {
            return peak;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    0.
}

fn library() -> bool {
    let ok = omnicoustic::library::Library::open_default().is_ok();
    if !ok {
        eprintln!("no instrument library: skipped");
    }
    ok
}

/// A built bundle on its own, with no library anywhere else: `package.sh` runs
/// this without `$OMNICOUSTIC_LIBRARY` and with `$OMNICOUSTIC_BUNDLE_BINARY`
/// set to the binary of a bundle copied out of the repository.
#[test]
#[ignore = "needs a built bundle copied out of the repository; package.sh runs it"]
fn a_bundle_copied_alone_plays() {
    assert!(std::env::var_os("OMNICOUSTIC_LIBRARY").is_none(), "a library outside the bundle would prove nothing");
    let binary = std::env::var("OMNICOUSTIC_BUNDLE_BINARY").expect("OMNICOUSTIC_BUNDLE_BINARY is required");
    let repository = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).canonicalize().unwrap();
    let inside = std::path::Path::new(&binary).canonicalize().expect("the bundle's binary").starts_with(&repository);
    assert!(!inside, "a bundle inside the repository could play its library/ instead of its own");
    // Safety: our own plugin binary.
    let entry = unsafe { PluginEntry::load(&binary) }.expect("the bundle loads");
    let mut instance = instance_of(&entry);
    let mut run = Running::start(&mut instance);
    assert!(until_it_sounds(&mut run, 60) > 0.01, "no sound after 30 s");
}

#[test]
fn notes_sound_and_instruments_switch() {
    if !library() {
        return;
    }
    let mut instance = instance();
    let mut run = Running::start(&mut instance);
    assert!(until_it_sounds(&mut run, 60) > 0.01, "no sound after 30 s");

    // A chord as CLAP notes inside the block, the sustain pedal as MIDI.
    let mut chord = EventBuffer::new();
    chord.push(&MidiEvent::new(0, 0, [0xb0, 64, 127]));
    for (time, key) in [(100, 60), (101, 64), (350, 67)] {
        push_note(&mut chord, true, time, key);
    }
    let peak = (0..40).map(|i| if i == 0 { run.block(&chord) } else { run.quiet() }).fold(0f32, f32::max);
    assert!(peak > 0.01, "the chord is silent (peak {peak})");
    let mut release = EventBuffer::new();
    release.push(&MidiEvent::new(0, 0, [0xb0, 120, 0]));
    run.block(&release);

    // A note as MIDI sounds and stops like a CLAP one.
    for _ in 0..800 {
        run.quiet();
    }
    let mut on = EventBuffer::new();
    on.push(&MidiEvent::new(0, 0, [0x90, 72, 100]));
    let peak = (0..20).map(|i| if i == 0 { run.block(&on) } else { run.quiet() }).fold(0f32, f32::max);
    assert!(peak > 0.01, "a MIDI note is silent (peak {peak})");
    let mut off = EventBuffer::new();
    off.push(&MidiEvent::new(0, 0, [0x80, 72, 0]));
    run.block(&off);

    // Another instrument, as automation of the Instrument parameter. The
    // harp starts at C1: A0 sounds on the piano, then falls silent once the
    // harp has taken over, while C4 still sounds.
    for _ in 0..800 {
        run.quiet();
    }
    assert!(press(&mut run, 21) > 0.01, "A0 is silent on the piano");
    // Two of the keys the trial's demo models mute, rebuilt from their neighbours.
    for key in [42, 85] {
        assert!(press(&mut run, key) > 0.01, "key {key} is silent on the piano");
    }
    let harp = INSTRUMENTS.iter().position(|i| i.1 == "harp").expect("the harp") as f64;
    run.block(&param(INSTRUMENT, harp));
    let start = Instant::now();
    let mut harp_plays = false;
    while start.elapsed() < Duration::from_secs(30) && !harp_plays {
        for _ in 0..800 {
            run.quiet();
        }
        harp_plays = press(&mut run, 21) < 1e-4 && press(&mut run, 60) > 0.01;
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(harp_plays, "the harp never took over");
}

/// One note pressed for 20 blocks and released; returns its loudest block.
fn press(run: &mut Running, key: u16) -> f32 {
    let peak = (0..20).map(|i| if i == 0 { run.block(&note(true, 0, key)) } else { run.quiet() }).fold(0f32, f32::max);
    run.block(&note(false, 0, key));
    peak
}

/// A change of setting while a note is held hands over without a gap: the
/// held note rings on and stops when released.
#[test]
fn held_notes_ring_through_a_change() {
    if !library() {
        return;
    }
    let mut instance = instance();
    let mut run = Running::start(&mut instance);
    assert!(until_it_sounds(&mut run, 60) > 0.01, "no sound after 30 s");
    for _ in 0..400 {
        run.quiet();
    }

    // Hold C3 (it sustains for many seconds), turn the hardness, and keep
    // playing for two seconds of wall time: the worker prepares and hands over meanwhile.
    run.block(&note(true, 0, 48));
    run.block(&param(HARDNESS, 0.5));
    let start = Instant::now();
    let mut quietest = f32::MAX;
    while start.elapsed() < Duration::from_secs(2) {
        quietest = quietest.min(run.quiet());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(quietest > 1e-3, "the held note dropped out (quietest block {quietest})");

    // Released, the note fades and the stream goes silent again.
    run.block(&note(false, 0, 48));
    let start = Instant::now();
    while run.quiet() > 0. && start.elapsed() < Duration::from_secs(20) {}
    assert_eq!(run.quiet(), 0., "the released note never left");
}

/// Parameter values survive a save and a load into a fresh instance.
#[test]
fn state_round_trips() {
    let mut first = instance();
    let mut run = Running::start(&mut first);
    let mut changes = param(INSTRUMENT, 7.);
    changes.push(&ParamValueEvent::new(0, HARDNESS, Pckn::match_all(), -0.25));
    run.block(&changes);
    let mut saved = Vec::new();
    let state: PluginState = first.plugin_handle().get_extension().expect("state");
    state.save(&first.plugin_handle(), &mut saved).expect("save");

    let mut second = instance();
    let state: PluginState = second.plugin_handle().get_extension().expect("state");
    state.load(&second.plugin_handle(), &mut &saved[..]).expect("load");
    let params: PluginParams = second.plugin_handle().get_extension().expect("params");
    assert_eq!(params.get_value(&second.plugin_handle(), INSTRUMENT), Some(7.));
    assert_eq!(params.get_value(&second.plugin_handle(), HARDNESS), Some(-0.25));
}

/// The Reverb switch changes what new notes sound like: off, the tail after
/// a short note is shorter. Measured over the same note, with the engine
/// handed over in between.
#[test]
fn the_reverb_switch_changes_the_tail() {
    if !library() {
        return;
    }
    let mut instance = instance();
    let mut run = Running::start(&mut instance);
    assert!(until_it_sounds(&mut run, 60) > 0.01, "no sound after 30 s");

    // Waits out what is ringing, then plays a short note and returns the
    // level of the half second that starts half a second after its release.
    fn tail(run: &mut Running) -> f32 {
        let start = Instant::now();
        while run.quiet() > 0. && start.elapsed() < Duration::from_secs(30) {}
        run.block(&note(true, 0, 60));
        for _ in 0..BLOCKS_PER_SECOND / 10 {
            run.quiet();
        }
        run.block(&note(false, 0, 60));
        for _ in 0..BLOCKS_PER_SECOND / 2 {
            run.quiet();
        }
        (0..BLOCKS_PER_SECOND / 2).map(|_| run.quiet()).fold(0f32, f32::max)
    }
    // Lets the worker hand over: it only needs wall time and blocks going by.
    fn settle(run: &mut Running) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            run.quiet();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    let wet = tail(&mut run);
    run.block(&param(REVERB, 0.));
    settle(&mut run);
    let dry = tail(&mut run);
    run.block(&param(REVERB, 1.));
    settle(&mut run);
    let wet_again = tail(&mut run);
    eprintln!("tail peak: wet {wet:.2e}, dry {dry:.2e}, wet again {wet_again:.2e}");
    assert!(wet > dry * 1.5, "reverb off barely changed the tail: on {wet}, off {dry}");
    assert!(wet_again > dry * 1.5, "reverb back on did not return: on {wet_again}, off {dry}");
}
