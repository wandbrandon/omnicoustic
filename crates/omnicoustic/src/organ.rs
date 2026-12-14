//! The pipe organ as an instrument of the API: its data, the players it
//! prepares, and a player's stream.
use crate::control::{Control, ControlId, ControlKind, Declares, Panel, Place, Setting};
use crate::player::{LIVE_BLOCK, Voices};
use crate::preset::{Switch, Works};
use crate::stream::{MidiMessage, Sink, Source};
use crate::{Audio, Error, MAIN_KEYBOARD, Mapping, MidiFile, Patch, Result, Reverb, Score, Timing};
use ::library::files::PresetEntry;
use ::library::instrument::organ::Organ;
use ::library::parameters::organ::stop_identifier;
use ::library::preset::organ::OrganPreset;
use crossbeam_queue::ArrayQueue;
use engine::PedalInput;
use organ::engine::midi::{EXPRESSION, MOD_WHEEL};
use organ::engine::{
    Action, EngineOptions, Event, HOST_BLOCK, LibraryPipes, OrganEngine, TuneCaches, midi, registration,
};
use std::sync::{Arc, Mutex, PoisonError};

/// Seconds an organ's file render runs past the file's end when none are
/// asked for ([`crate::Player::render_file`]).
const FILE_TAIL: f64 = 3.0;

/// Console messages a stream holds between two blocks.
const QUEUE: usize = 1024;

/// An organ of the library: its stops, its factory presets (read when
/// asked for) and its rooms.
pub(crate) struct OrganWorks {
    files: ::library::Library,
    organ: Arc<Organ>,
    presets: Vec<PresetEntry>,
    rooms: Arc<Vec<::library::Room>>,
    /// The autotunes solved so far, for every player of this organ.
    tunes: Arc<TuneCaches>,
    options: EngineOptions,
}

impl OrganWorks {
    /// The organ `entry` of `files`, with the library's organ rooms.
    pub(crate) fn open(files: &::library::Library, entry: &::library::files::InstrumentEntry) -> Result<Self> {
        let presets = files.organ_presets().iter().filter(|p| p.instrument == entry.folder).cloned().collect();
        Ok(OrganWorks {
            files: files.clone(),
            organ: Arc::new(files.organ(entry)?),
            presets,
            rooms: Arc::new(files.organ_rooms()?),
            tunes: Arc::default(),
            options: EngineOptions::default(),
        })
    }

    /// Sets `preset` up at `sample_rate`: every pipe of its stops, drawn or
    /// not (about two seconds the first time, less once its autotunes are
    /// solved).
    fn player(&self, preset: &OrganPreset, sample_rate: u32) -> Result<OrganPlayer> {
        let mut player = OrganPlayer {
            organ: self.organ.clone(),
            preset: Arc::new(preset.clone()),
            rooms: self.rooms.clone(),
            tunes: self.tunes.clone(),
            sample_rate,
            options: self.options,
            threads: None,
            polyphony: None,
            keys: Vec::new(),
            reverb: Reverb::Off,
            first: Arc::new(Mutex::new(FirstEngine::Handed)),
        };
        let engine = player.build()?;
        let mut keys: Vec<u8> = engine.ranks.iter().flat_map(organ::engine::Rank::keys).map(|key| key as u8).collect();
        keys.sort_unstable();
        keys.dedup();
        player.keys = keys;
        player.reverb = match (preset.reverb.on, engine.bypassed().is_empty()) {
            (false, _) => Reverb::Off,
            (true, true) => Reverb::Room(preset.reverb.room.clone()),
            (true, false) => Reverb::Unavailable(engine.bypassed().join("; ")),
        };
        *player.first.lock().unwrap_or_else(PoisonError::into_inner) = FirstEngine::Kept(Box::new(engine));
        Ok(player)
    }
}

impl Works for OrganWorks {
    fn preset_names(&self) -> Vec<&str> {
        self.presets.iter().map(|p| p.name.as_str()).collect()
    }

    /// Read from the library.
    fn patch(&self, name: &str) -> Option<Result<Patch>> {
        let entry = self.presets.iter().find(|p| p.name == name)?;
        Some(self.files.organ_preset(entry).map(Patch::Organ).map_err(Error::from))
    }

    fn saved(&self, text: &str) -> Result<Patch> {
        crate::user_presets::organ_from_ron(text)
    }

    fn play(&self, _name: &str, patch: &Patch, sample_rate: u32) -> Result<Box<dyn Voices>> {
        let preset = patch.organ().ok_or(Error::Unusable("a preset of another kind on an organ"))?;
        Ok(Box::new(self.player(preset, sample_rate)?))
    }

    fn set_rooms(&mut self, rooms: Vec<::library::Room>) {
        self.rooms = Arc::new(rooms);
    }

    fn set_switch(&mut self, switch: Switch, on: bool) {
        match switch {
            Switch::TrialMute => self.options.trial_mute = on,
            Switch::Soundboard | Switch::Noises => {}
        }
    }

    fn panel(&self) -> Panel {
        Panel::of(Console { organ: self.organ.clone() })
    }

    /// As the trial starts: every channel on the second manual.
    fn played(&self) -> Mapping {
        Mapping::One { keyboard: MAIN_KEYBOARD }
    }
}

/// A control of the console, as a preset's parts number it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum ConsoleControl {
    Stop {
        keyboard: usize,
        slot: usize,
    },
    Coupler(usize),
    MonoCoupler(usize),
    Tremulant(usize),
    Tutti,
    /// An expression box's pedal, from closed (0) to open (1).
    Expression(usize),
    Crescendo,
    Volume,
}

/// A stop's voicing, as its parameters end and as the console labels them.
const STOP_SETTINGS: [(&str, &str); 7] = [
    ("volume", "Volume"),
    ("detune", "Detune"),
    ("chiff", "Chiff"),
    ("brightness", "Brightness"),
    ("air_noise", "Air noise"),
    ("wind_jitter", "Wind"),
    ("tremulant", "Tremulant"),
];
/// A tremulant's motion, the same way.
const TREMULANT_SETTINGS: [(&str, &str); 4] =
    [("rate", "Rate"), ("depth", "Depth"), ("shape", "Shape"), ("skew", "Skew")];

/// The keyboards as couplers write them, the pedalboard first.
const KEYBOARDS: [&str; 4] = ["P", "I", "II", "III"];
/// The mono couplers: the lowest note of the manuals on the pedal's stops,
/// and the highest of the second manual on the third's or the first's.
const MONO: [&str; 4] = ["Bass II", "Bass all", "Melody III", "Melody I"];
const BOXES: [&str; 3] = ["Box 1", "Box 2", "Box 3"];

impl ConsoleControl {
    /// The console of `preset`, in the order its controls are numbered
    /// ([`ControlId`]): what it has depends on the preset's parts, not on
    /// how they stand.
    fn all(preset: &OrganPreset) -> Vec<ConsoleControl> {
        let stops = preset.keyboards.iter().enumerate().flat_map(|(keyboard, k)| {
            let placed = k.slots.iter().enumerate().filter(|(_, slot)| slot.stop.is_some());
            placed.map(move |(slot, _)| ConsoleControl::Stop { keyboard, slot })
        });
        let registration = &preset.registration;
        stops
            .chain((0..preset.couplers.len()).map(ConsoleControl::Coupler))
            .chain((0..registration.mono_couplers.len().min(MONO.len())).map(ConsoleControl::MonoCoupler))
            .chain((0..preset.tremulants.len().min(registration.tremulants.len())).map(ConsoleControl::Tremulant))
            .chain([ConsoleControl::Tutti])
            .chain((0..preset.expression.len().min(BOXES.len())).map(ConsoleControl::Expression))
            .chain([ConsoleControl::Crescendo, ConsoleControl::Volume])
            .collect()
    }

    /// What the engine is told when the control goes to `value`.
    fn action(self, value: f32) -> Action {
        let on = value >= 0.5;
        match self {
            ConsoleControl::Stop { keyboard, slot } => Action::Stop { keyboard, slot, on },
            ConsoleControl::Coupler(index) => Action::Coupler { index, on },
            ConsoleControl::MonoCoupler(index) => Action::MonoCoupler { index, on },
            ConsoleControl::Tremulant(index) => Action::Tremulant { index, on },
            ConsoleControl::Tutti => Action::Tutti { on },
            ConsoleControl::Expression(swell_box) => Action::Expression { swell_box, value },
            ConsoleControl::Crescendo => Action::Crescendo { value },
            ConsoleControl::Volume => Action::Volume { db: value },
        }
    }

    fn value(self, preset: &OrganPreset) -> f32 {
        let registration = &preset.registration;
        let switch = |on: bool| if on { 1.0 } else { 0.0 };
        let at = |switches: &[bool], i: usize| switch(switches.get(i).copied().unwrap_or(false));
        match self {
            ConsoleControl::Stop { keyboard, slot } => {
                switch(preset.keyboards.get(keyboard).and_then(|k| k.slots.get(slot)).is_some_and(|s| s.drawn))
            }
            ConsoleControl::Coupler(i) => at(&registration.couplers, i),
            ConsoleControl::MonoCoupler(i) => at(&registration.mono_couplers, i),
            ConsoleControl::Tremulant(i) => at(&registration.tremulants, i),
            ConsoleControl::Tutti => switch(registration.tutti),
            ConsoleControl::Expression(b) => registration.expression_pedals.get(b).copied().unwrap_or(1.0),
            ConsoleControl::Crescendo => registration.crescendo_pedal,
            ConsoleControl::Volume => preset.volume_db,
        }
    }

    fn name(self, organ: &Organ, preset: &OrganPreset) -> String {
        match self {
            // As the console labels it: the style's family and footage.
            ConsoleControl::Stop { keyboard, slot } => {
                let code = preset.keyboards.get(keyboard).and_then(|k| k.slots.get(slot)).and_then(|s| s.stop.as_ref());
                let style = code.and_then(|code| organ.style(code));
                style.map_or_else(|| code.cloned().unwrap_or_default(), |s| format!("{} {}", s.family, s.footage))
            }
            // As organists write it: the keyboard whose stops are borrowed,
            // then the one that plays them, and the pitch when it is not at
            // the unison.
            ConsoleControl::Coupler(i) => preset.couplers.get(i).map_or_else(String::new, |coupler| {
                let short = |k: u32| KEYBOARDS.get(k as usize).copied().unwrap_or("?");
                let pitch = match coupler.transpose {
                    0 => "",
                    12 => " 4′",
                    -12 => " 16′",
                    _ => " ±",
                };
                format!("{}/{}{pitch}", short(coupler.to), short(coupler.from))
            }),
            ConsoleControl::MonoCoupler(i) => MONO.get(i).copied().unwrap_or("Solo").to_owned(),
            ConsoleControl::Tremulant(i) => format!("{}", i + 1),
            ConsoleControl::Tutti => "Tutti".to_owned(),
            ConsoleControl::Expression(b) => BOXES.get(b).copied().unwrap_or("Box").to_owned(),
            ConsoleControl::Crescendo => "Crescendo".to_owned(),
            ConsoleControl::Volume => "Volume".to_owned(),
        }
    }

    /// The controller that plays it, as the trial's mappings have them: the
    /// mod wheel the crescendo, the expression controller the first box.
    fn controller(self) -> Option<u8> {
        match self {
            ConsoleControl::Crescendo => Some(MOD_WHEEL),
            ConsoleControl::Expression(0) => Some(EXPRESSION),
            _ => None,
        }
    }

    /// The preset's parameters that are the control's own: a stop's
    /// voicing, a tremulant's motion.
    fn settings(self, preset: &OrganPreset) -> Vec<Setting> {
        let found = |label: &'static str, identifier: String| {
            let parameter = preset.parameter(&identifier).ok()?.identifier;
            Some(Setting { label, parameter })
        };
        match self {
            ConsoleControl::Stop { keyboard, slot } => STOP_SETTINGS
                .iter()
                .filter_map(|(part, label)| found(label, stop_identifier(keyboard, slot, part)))
                .collect(),
            ConsoleControl::Tremulant(index) => TREMULANT_SETTINGS
                .iter()
                .filter_map(|(part, label)| found(label, format!("tremulant_{}_{part}", index + 1)))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn place(self) -> Place {
        match self {
            ConsoleControl::Stop { keyboard, .. } => Place::Keyboard(keyboard),
            ConsoleControl::Coupler(_) => Place::Group("Couplers"),
            ConsoleControl::MonoCoupler(_) => Place::Group("Solo couplers"),
            ConsoleControl::Tremulant(_) => Place::Group("Tremulants"),
            ConsoleControl::Tutti => Place::Group("All stops"),
            ConsoleControl::Expression(_) | ConsoleControl::Crescendo => Place::Group("Pedals"),
            ConsoleControl::Volume => Place::Parameter("volume"),
        }
    }

    /// A pedal rests with its box open, the crescendo off; the volume's
    /// range is its parameter's.
    fn kind(self, preset: &OrganPreset) -> ControlKind {
        match self {
            ConsoleControl::Expression(_) => ControlKind::Dial { min: 0.0, max: 1.0, rest: 1.0 },
            ConsoleControl::Crescendo => ControlKind::Dial { min: 0.0, max: 1.0, rest: 0.0 },
            ConsoleControl::Volume => {
                let (min, max) = preset.parameter("volume").map_or((0.0, 0.0), |p| (p.min, p.max));
                ControlKind::Dial { min, max, rest: 0.0 }
            }
            ConsoleControl::Stop { .. }
            | ConsoleControl::Coupler(_)
            | ConsoleControl::MonoCoupler(_)
            | ConsoleControl::Tremulant(_)
            | ConsoleControl::Tutti => ControlKind::Switch,
        }
    }
}

/// The console's controls, for a window.
struct Console {
    organ: Arc<Organ>,
}

impl Declares for Console {
    fn controls(&self, patch: &Patch) -> Vec<Control> {
        let Some(preset) = patch.organ() else { return Vec::new() };
        let described = ConsoleControl::all(preset).into_iter().enumerate().map(|(i, control)| Control {
            id: ControlId(i as u32),
            name: control.name(&self.organ, preset),
            place: control.place(),
            kind: control.kind(preset),
            value: control.value(preset),
            controller: control.controller(),
            settings: control.settings(preset),
        });
        described.collect()
    }

    fn set(&self, patch: &mut Patch, id: ControlId, value: f32) {
        let Some(preset) = patch.organ_mut() else { return };
        if let Some(control) = ConsoleControl::all(preset).get(id.index()) {
            registration::apply(preset, control.action(value));
        }
    }
}

/// An organ preset set up at one sample rate.
#[derive(Clone)]
struct OrganPlayer {
    organ: Arc<Organ>,
    preset: Arc<OrganPreset>,
    rooms: Arc<Vec<::library::Room>>,
    tunes: Arc<TuneCaches>,
    sample_rate: u32,
    options: EngineOptions,
    /// The threads its pipes render on, when set ([`crate::Player::set_threads`]):
    /// unset, an offline render takes one and a stream the engine's default.
    threads: Option<usize>,
    /// Max Polyphony, when set; unset, the engine's own.
    polyphony: Option<usize>,
    /// The keys with pipes.
    keys: Vec<u8>,
    reverb: Reverb,
    first: Arc<Mutex<FirstEngine>>,
}

/// The engine the preparation built to prove the preset sets up. The first
/// render or stream takes it; later ones build their own, the same way.
enum FirstEngine {
    Kept(Box<OrganEngine>),
    Handed,
}

impl OrganPlayer {
    fn build(&self) -> Result<OrganEngine> {
        let pipes = LibraryPipes::sharing(self.tunes.clone());
        let mut engine =
            OrganEngine::with_options(&self.organ, &self.preset, self.sample_rate as f32, &pipes, self.options)?;
        engine.set_rooms(&self.rooms)?;
        Ok(engine)
    }

    /// A fresh engine: the one the preparation built, the first time.
    fn engine(&self) -> Box<OrganEngine> {
        let first =
            std::mem::replace(&mut *self.first.lock().unwrap_or_else(PoisonError::into_inner), FirstEngine::Handed);
        let mut engine = match first {
            FirstEngine::Kept(engine) => engine,
            FirstEngine::Handed => Box::new(self.build().expect("the preparation built this engine before")),
        };
        if let Some(polyphony) = self.polyphony {
            engine.voices.polyphony = polyphony;
        }
        engine
    }

    /// Renders `frames` frames of `events` (sorted, on host frames) in the
    /// engine's host blocks.
    fn render_events(&self, events: &[Event], frames: usize) -> Audio {
        let mut engine = self.engine();
        if let Some(threads) = self.threads {
            engine.set_threads(threads, engine::Priority::Ordinary);
        }
        let block = HOST_BLOCK * engine.upsampling as usize;
        let padded = frames.div_ceil(block) * block;
        let (mut left, mut right) = (vec![0.0f32; padded], vec![0.0f32; padded]);
        let mut used = 0;
        for (l, r) in left.chunks_mut(block).zip(right.chunks_mut(block)) {
            used += engine.render(&events[used..], l, r);
        }
        left.truncate(frames);
        right.truncate(frames);
        Audio { sample_rate: self.sample_rate, left, right, strike_fallbacks: 0 }
    }

    /// The player's stream: what takes its messages and what renders it,
    /// its pipes on as many threads as the engine takes by default.
    fn open_stream(&self) -> (OrganSink, OrganSource) {
        let mut engine = self.engine();
        engine.set_threads(self.threads.unwrap_or(0), engine::Priority::Audio);
        let queue = Arc::new(ArrayQueue::new(QUEUE));
        let size = engine.block();
        let source = OrganSource {
            engine,
            queue: queue.clone(),
            events: Vec::with_capacity(QUEUE),
            block: [vec![0.0; size], vec![0.0; size]],
            left: 0,
        };
        (OrganSink { queue, console: ConsoleControl::all(&self.preset) }, source)
    }
}

impl Voices for OrganPlayer {
    fn boxed(&self) -> Box<dyn Voices> {
        Box::new(self.clone())
    }

    fn set_polyphony(&mut self, voices: usize) {
        self.polyphony = Some(voices);
    }

    fn set_threads(&mut self, threads: usize) {
        self.threads = Some(threads);
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn keys(&self) -> &[u8] {
        &self.keys
    }

    fn reverb(&self) -> &Reverb {
        &self.reverb
    }

    /// Renders `score`, whose notes have no channel, on the main keyboard.
    fn render(&self, score: &Score, _stages: Option<usize>) -> (Audio, Option<engine::StageEnergy>) {
        let events: Vec<Event> = score
            .messages(self.sample_rate)
            .into_iter()
            .filter_map(|(frame, message)| Some(Event { frame: frame as u64, action: action(on_manual(message))? }))
            .collect();
        (self.render_events(&events, score.length_frames(self.sample_rate)), None)
    }

    /// Each channel on its keyboard, to the file's end and `tail` seconds
    /// more ([`FILE_TAIL`] without one), rounded up to whole host blocks.
    fn render_file(&self, file: &MidiFile, tail: Option<f64>) -> Audio {
        let tail = tail.unwrap_or(FILE_TAIL);
        let (messages, end) = file.timed_frames_to_end(self.sample_rate, |m| Some(m.to_vec()));
        let frames = ((end + tail) * f64::from(self.sample_rate)).ceil() as usize;
        self.render_events(&midi::events_at_frames(&messages), frames.div_ceil(HOST_BLOCK) * HOST_BLOCK)
    }

    fn timing(&self, score: &Score) -> Timing {
        let block = LIVE_BLOCK;
        let (sink, mut source) = self.open_stream();
        let messages = score.messages(self.sample_rate);
        let frames = score.length_frames(self.sample_rate);
        let (mut l, mut r) = (vec![0f32; block], vec![0f32; block]);
        let mut next = 0;
        Timing::measure(block, self.sample_rate, frames, |pos| {
            while next < messages.len() && messages[next].0 < pos + block {
                sink.send(on_manual(messages[next].1), messages[next].0.saturating_sub(pos) as u32);
                next += 1;
            }
            source.process(&mut l, &mut r);
        })
    }

    fn stream(&self) -> Vec<(Box<dyn Sink>, Box<dyn Source>)> {
        let (sink, source) = self.open_stream();
        vec![(Box::new(sink), Box::new(source))]
    }
}

/// A note without a channel's meaning (a score's) on the main keyboard.
fn on_manual(message: MidiMessage) -> MidiMessage {
    match message {
        MidiMessage::NoteOn { key, velocity, .. } => MidiMessage::NoteOn { channel: MAIN_KEYBOARD, key, velocity },
        MidiMessage::NoteOff { key, velocity, .. } => MidiMessage::NoteOff { channel: MAIN_KEYBOARD, key, velocity },
        other => other,
    }
}

/// What a message of the keys and the pedal inputs does at the console:
/// a note plays its channel's keyboard (0 the pedalboard, 1 to 3 the
/// manuals; what a device sends is routed there first,
/// [`crate::Mapping`]), a program change recalls a combination,
/// controller 64 is the sustain and 66 the sostenuto. The controllers of
/// declared controls are the sink's to place.
fn action(message: MidiMessage) -> Option<Action> {
    match message {
        MidiMessage::NoteOn { channel, key, velocity } => midi::four_keyboards(&[0x90 | channel, key, velocity]),
        MidiMessage::NoteOff { channel, key, .. } => midi::four_keyboards(&[0x80 | channel, key, 0]),
        MidiMessage::Pedal(PedalInput::Cc64, value) => Some(Action::Sustain { value }),
        MidiMessage::Pedal(PedalInput::Cc66, value) => Some(Action::Sostenuto { value }),
        MidiMessage::Program { channel, program } => midi::four_keyboards(&[0xc0 | channel, program]),
        MidiMessage::Pedal(..)
        | MidiMessage::PitchBend { .. }
        | MidiMessage::Controller { .. }
        | MidiMessage::Pressure { .. }
        | MidiMessage::Tuning { .. }
        | MidiMessage::Unplayed
        | MidiMessage::Control { .. } => None,
        MidiMessage::AllOff => Some(Action::AllNotesOff),
    }
}

/// Where a stream's messages wait for its next block.
struct OrganSink {
    queue: Arc<ArrayQueue<(u32, Action)>>,
    /// The console's controls, by their number.
    console: Vec<ConsoleControl>,
}

impl OrganSink {
    /// What a controller does: it plays the console's control that has it,
    /// a pedal from 0 to 1.
    fn controller(&self, number: u8, value: u8) -> Option<Action> {
        let control = self.console.iter().find(|control| control.controller() == Some(number))?;
        Some(control.action(f32::from(value) / 127.0))
    }
}

impl Sink for OrganSink {
    fn send(&self, message: MidiMessage, offset: u32) {
        let action = match message {
            MidiMessage::Control { id, value } => self.console.get(id.index()).map(|control| control.action(value)),
            MidiMessage::Controller { number, value, .. } => self.controller(number, value),
            played => action(played),
        };
        if let Some(action) = action {
            let _ = self.queue.push((offset, action));
        }
    }
}

/// The engine of a stream. It renders whole internal blocks; a host block
/// of another length takes what it needs and the rest waits for the next.
struct OrganSource {
    engine: Box<OrganEngine>,
    queue: Arc<ArrayQueue<(u32, Action)>>,
    /// Events not yet reached, by frame.
    events: Vec<Event>,
    /// The engine's last block, and how many of its last frames are still
    /// to be given out.
    block: [Vec<f32>; 2],
    left: usize,
}

impl Source for OrganSource {
    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let began = std::time::Instant::now();
        // Each message takes effect its offset after the frame the engine
        // renders next, and after those already waiting for that frame.
        // A full list leaves the rest in the queue for the next block.
        while self.events.len() < self.events.capacity()
            && let Some((offset, action)) = self.queue.pop()
        {
            let frame = self.engine.clock() + u64::from(offset);
            let at = self.events.partition_point(|e| e.frame <= frame);
            self.events.insert(at, Event { frame, action });
        }
        let size = self.block[0].len();
        let (mut at, mut used) = (0, 0);
        while at < left.len() {
            if self.left == 0 {
                let [l, r] = &mut self.block;
                used += self.engine.render(&self.events[used..], l, r);
                self.left = size;
            }
            let take = self.left.min(left.len() - at);
            let from = size - self.left;
            left[at..at + take].copy_from_slice(&self.block[0][from..from + take]);
            right[at..at + take].copy_from_slice(&self.block[1][from..from + take]);
            self.left -= take;
            at += take;
        }
        self.events.drain(..used);
        // The next block is due when this one has played.
        let rate = f64::from(self.engine.sample_rate) * f64::from(self.engine.upsampling);
        self.engine.rest(began + std::time::Duration::from_secs_f64(left.len() as f64 / rate));
    }

    fn sounding(&self) -> bool {
        self.engine.sounding() || !self.events.is_empty()
    }
}
