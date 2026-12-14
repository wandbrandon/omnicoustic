//! The violin as an instrument of the API: its model and presets, the
//! players it prepares, and a player's stream.
//!
//! The engine ([`::violin`]) runs at 44.1 kHz whatever the host's rate
//! is; its output is brought to the host's rate by a running resampler,
//! and then passes the preset's room, one of the library's as a piano's
//! is ([`prepare::room`]), on its plain stereo output.
//!
//! What plays it:
//! * the keys, on the channel the preset names or on any, the key
//!   switches among them;
//! * the expression on controller 11 or 2 (a breath controller's), the
//!   vibrato depth on 1, the main volume on 7, the pan on 10 and the
//!   vibrato rate on 19, as the reference violin maps them, the sustain pedal and
//!   the pitch wheel;
//! * under the MPE profile, of the channel whose key went down last (and
//!   of the first channel, the zone's own): its pressure as the
//!   expression, its controller 74 as the bow's pressure, its bend (the
//!   wheel's, or a host's tuning in semitones).
use crate::control::{Control, ControlId, ControlKind, Declares, Panel, Place};
use crate::player::{LIVE_BLOCK, Voices};
use crate::preset::{Switch, Works};
use crate::stream::{MidiMessage, Sink, Source};
use crate::{Audio, Error, MidiFile, Patch, Result, Reverb, Score, Timing};
use ::library::ModelKind;
use ::library::files::PresetEntry;
use ::violin::controller::MODEL_RATE;
use ::violin::instrument::{Profile, Settings, Violin};
use ::violin::preset::{Model, Preset};
use ::violin::room;
use crossbeam_queue::ArrayQueue;
use dsp::resample::stream::Stream;
use effects::reverb::RoomReverb;
use engine::{CONVOLVER_BLOCK, PedalInput, Priority};
use prepare::room::RoomSetup;
use std::sync::Arc;

/// Seconds a file render runs past the file's end when none are asked for.
const FILE_TAIL: f64 = 2.0;
/// Messages a stream holds between two blocks.
const QUEUE: usize = 1024;
/// The resampler's quality: the periods of the lower rate its filter
/// spans either side, as the engines' other resamplers have it.
const QUALITY: usize = 10;
/// Where the instrument's random wander starts: every player's the same,
/// so a render is the same each time.
const SEED: u32 = 1;

/// The controllers, as the reference violin maps them.
const VIBRATO: u8 = 1;
const BREATH: u8 = 2;
const VOLUME: u8 = 7;
const PAN: u8 = 10;
const EXPRESSION: u8 = 11;
const VIBRATO_RATE: u8 = 19;
/// An MPE key's slide.
const SLIDE: u8 = 74;

/// A violin of the library: its model, its factory presets (read when
/// asked for) and the rooms.
pub(crate) struct ViolinWorks {
    files: ::library::Library,
    model: Arc<Model>,
    presets: Vec<PresetEntry>,
    rooms: Arc<Vec<::library::Room>>,
}

impl ViolinWorks {
    /// The violin `entry` of `files`, without rooms.
    pub(crate) fn open(files: &::library::Library, entry: &::library::files::InstrumentEntry) -> Result<Self> {
        let presets = files.violin_presets().iter().filter(|p| p.instrument == entry.folder).cloned().collect();
        let model: Model = files.model(entry, ModelKind::Violin, |model: &Model| &model.identity)?;
        Ok(ViolinWorks { files: files.clone(), model: Arc::new(model), presets, rooms: Arc::default() })
    }
}

impl Works for ViolinWorks {
    fn preset_names(&self) -> Vec<&str> {
        self.presets.iter().map(|p| p.name.as_str()).collect()
    }

    /// Read from the library.
    fn patch(&self, name: &str) -> Option<Result<Patch>> {
        let entry = self.presets.iter().find(|p| p.name == name)?;
        let preset = self.files.preset_of(entry, ModelKind::Violin, |preset: &Preset| &preset.identity.name);
        Some(preset.map(Patch::Violin).map_err(Error::from))
    }

    fn saved(&self, text: &str) -> Result<Patch> {
        crate::user_presets::violin_from_ron(text)
    }

    /// Synthesises the preset's room (a fraction of a second the first
    /// time); a room that cannot be set up leaves the player dry.
    fn play(&self, _name: &str, patch: &Patch, sample_rate: u32) -> Result<Box<dyn Voices>> {
        let preset = patch.violin().ok_or(Error::Unusable("a preset of another kind on a violin"))?;
        let settings = preset.settings(&self.model);
        let (room, reverb) = match prepare::room::room_setup(&self.rooms, &preset.reverb, 2, sample_rate) {
            Ok(Some(room)) => {
                let name = room.name().to_owned();
                (Some(Arc::new(room)), Reverb::Room(name))
            }
            Ok(None) => (None, Reverb::Off),
            Err(error) => (None, Reverb::Unavailable(error.to_string())),
        };
        // The keys that sound: from the lowest string's open note to the
        // top of the range, as the keys' transposition places them.
        let transpose = i32::from(settings.player.transpose);
        let notes = settings.notes.open[0]..=i32::from(settings.player.range[1]);
        let keys = notes.filter_map(|note| u8::try_from(note - transpose).ok().filter(|key| *key < 128)).collect();
        Ok(Box::new(ViolinPlayer {
            model: self.model.clone(),
            settings,
            hands: [preset.expression, preset.vibrato],
            room,
            reverb,
            sample_rate,
            keys,
        }))
    }

    fn set_rooms(&mut self, rooms: Vec<::library::Room>) {
        self.rooms = Arc::new(rooms);
    }

    /// A violin has none of the parts the switches leave out.
    fn set_switch(&mut self, _switch: Switch, _on: bool) {}

    fn panel(&self) -> Panel {
        Panel::of(Hands { model: self.model.clone() })
    }
}

/// A control the violin declares: what the hands hold between the notes
/// (each a parameter of the preset that plays without preparing again),
/// and the body it is given.
#[derive(Debug, Clone, Copy, PartialEq)]
enum ViolinControl {
    Expression,
    Vibrato,
    /// One of the model's bodies, by its place: a switch, and the one
    /// switched on is the preset's.
    Body(usize),
}

impl ViolinControl {
    /// The controls of `model`, in the order they are numbered.
    fn all(model: &Model) -> Vec<ViolinControl> {
        let bodies = (0..model.bodies.len()).map(ViolinControl::Body);
        [ViolinControl::Expression, ViolinControl::Vibrato].into_iter().chain(bodies).collect()
    }

    fn controller(self) -> Option<u8> {
        match self {
            ViolinControl::Expression => Some(EXPRESSION),
            ViolinControl::Vibrato => Some(VIBRATO),
            ViolinControl::Body(_) => None,
        }
    }
}

/// The violin's controls, for a window.
struct Hands {
    model: Arc<Model>,
}

impl Declares for Hands {
    fn controls(&self, patch: &Patch) -> Vec<Control> {
        let Some(preset) = patch.violin() else { return Vec::new() };
        let hand = |rest| ControlKind::Dial { min: 0.0, max: 1.0, rest };
        let described = ViolinControl::all(&self.model).into_iter().enumerate().map(|(i, control)| {
            let (name, place, kind, value) = match control {
                ViolinControl::Expression => {
                    ("Expression".to_owned(), Place::Parameter("expression"), hand(0.5), preset.expression)
                }
                ViolinControl::Vibrato => {
                    ("Vibrato".to_owned(), Place::Parameter("vibrato_depth"), hand(0.0), preset.vibrato)
                }
                ViolinControl::Body(index) => {
                    let name = self.model.bodies[index].name.clone();
                    let chosen = f32::from(u8::from(name == preset.body));
                    (name, Place::Group("Body"), ControlKind::Switch, chosen)
                }
            };
            Control {
                id: ControlId(i as u32),
                name,
                place,
                kind,
                value,
                controller: control.controller(),
                settings: Vec::new(),
            }
        });
        described.collect()
    }

    /// A body switched on becomes the preset's; switching one off leaves
    /// it, as a violin is never without a body.
    fn set(&self, patch: &mut Patch, id: ControlId, value: f32) {
        let Some(preset) = patch.violin_mut() else { return };
        match ViolinControl::all(&self.model).get(id.index()) {
            Some(ViolinControl::Expression) => preset.expression = value.clamp(0.0, 1.0),
            Some(ViolinControl::Vibrato) => preset.vibrato = value.clamp(0.0, 1.0),
            Some(ViolinControl::Body(index)) if value >= 0.5 => preset.body.clone_from(&self.model.bodies[*index].name),
            Some(ViolinControl::Body(_)) | None => {}
        }
    }
}

/// A violin preset set up at one sample rate.
#[derive(Clone)]
struct ViolinPlayer {
    model: Arc<Model>,
    /// The engine's settings, with the preset's body.
    settings: Settings,
    /// Where the expression and the vibrato rest, 0..1.
    hands: [f32; 2],
    /// The preset's room, synthesised for this rate; none when it is off
    /// or could not be set up.
    room: Option<Arc<RoomSetup>>,
    reverb: Reverb,
    sample_rate: u32,
    keys: Vec<u8>,
}

impl ViolinPlayer {
    /// A fresh instrument playing, its room's convolver at `priority`.
    fn playing(&self, priority: Priority) -> Playing {
        let mut violin = Violin::new(self.settings, SEED);
        let [expression, vibrato] = self.hands.map(seven_bits);
        violin.player().expression(expression);
        violin.player().vibrato(vibrato);
        let rate = || Stream::new(MODEL_RATE as u32, self.sample_rate, QUALITY);
        // A room that set up at preparation builds here too; if its
        // convolver cannot start now, the stream plays dry.
        let room = self.room.as_ref().and_then(|room| room.plain(self.sample_rate, priority).ok());
        Playing {
            violin,
            model: self.model.clone(),
            settings: self.settings,
            rate: [rate(), rate()],
            room,
            waiting: [Vec::with_capacity(2 * CONVOLVER_BLOCK), Vec::with_capacity(2 * CONVOLVER_BLOCK)],
            block: [vec![0.0; CONVOLVER_BLOCK], vec![0.0; CONVOLVER_BLOCK]],
            left: 0,
            clock: 0,
            events: Vec::with_capacity(QUEUE),
        }
    }

    /// Renders `frames` frames of `messages` (sorted, on host frames).
    fn render_messages(&self, messages: Vec<(u64, MidiMessage)>, frames: usize) -> Audio {
        let mut playing = self.playing(Priority::Ordinary);
        playing.events = messages;
        let (mut left, mut right) = (vec![0.0f32; frames], vec![0.0f32; frames]);
        playing.render(&mut left, &mut right);
        Audio { sample_rate: self.sample_rate, left, right, strike_fallbacks: 0 }
    }

    fn open_stream(&self) -> (ViolinSink, ViolinSource) {
        let queue = Arc::new(ArrayQueue::new(QUEUE));
        (ViolinSink { queue: queue.clone() }, ViolinSource { playing: self.playing(Priority::Audio), queue })
    }
}

/// A control's position, 0..1, as a controller's seven bits.
fn seven_bits(position: f32) -> u8 {
    (127.0 * position.clamp(0.0, 1.0)).round() as u8
}

impl Voices for ViolinPlayer {
    fn boxed(&self) -> Box<dyn Voices> {
        Box::new(self.clone())
    }

    /// The strings are the polyphony: nothing to set.
    fn set_polyphony(&mut self, _voices: usize) {}

    /// The instrument runs on the thread that renders it.
    fn set_threads(&mut self, _threads: usize) {}

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn keys(&self) -> &[u8] {
        &self.keys
    }

    fn reverb(&self) -> &Reverb {
        &self.reverb
    }

    fn render(&self, score: &Score, _stages: Option<usize>) -> (Audio, Option<engine::StageEnergy>) {
        let messages = score.messages(self.sample_rate).into_iter().map(|(frame, message)| (frame as u64, message));
        (self.render_messages(messages.collect(), score.length_frames(self.sample_rate)), None)
    }

    /// Every channel as the preset takes it, to the file's end and `tail`
    /// seconds more ([`FILE_TAIL`] without one).
    fn render_file(&self, file: &MidiFile, tail: Option<f64>) -> Audio {
        let (messages, end) = file.timed_frames_to_end(self.sample_rate, MidiMessage::parse);
        let frames = ((end + tail.unwrap_or(FILE_TAIL)) * f64::from(self.sample_rate)).ceil() as usize;
        self.render_messages(messages, frames)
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
                sink.send(messages[next].1, messages[next].0.saturating_sub(pos) as u32);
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

/// A violin playing: the instrument, what brings its output to the host's
/// rate, and the room.
struct Playing {
    violin: Violin,
    model: Arc<Model>,
    /// The settings as the controllers have left them.
    settings: Settings,
    /// Each side's resampler.
    rate: [Stream; 2],
    room: Option<RoomReverb>,
    /// Each side's frames at the host's rate that do not fill a block yet.
    waiting: [Vec<f32>; 2],
    /// The last block, through the room, and how many of its last frames
    /// are still to be given out.
    block: [Vec<f32>; 2],
    left: usize,
    /// Host frames put into blocks so far.
    clock: u64,
    /// Messages not yet reached, by host frame.
    events: Vec<(u64, MidiMessage)>,
}

impl Playing {
    /// The host frame the next frame given out is.
    fn given(&self) -> u64 {
        self.clock - self.left as u64
    }

    /// A message to play at host frame `frame`, after those already
    /// waiting for that frame. A full list drops it.
    fn schedule(&mut self, frame: u64, message: MidiMessage) {
        if self.events.len() < self.events.capacity() {
            let at = self.events.partition_point(|(waiting, _)| *waiting <= frame);
            self.events.insert(at, (frame, message));
        }
    }

    /// Whether `channel`'s controllers play. The engine counts channels
    /// from 1.
    fn hears(&self, channel: u8) -> bool {
        self.violin.hears(channel + 1)
    }

    /// Changes the settings in place.
    fn set(&mut self, change: impl FnOnce(&mut Settings)) {
        change(&mut self.settings);
        self.violin.set_settings(self.settings);
    }

    fn controller(&mut self, channel: u8, number: u8, value: u8) {
        if !self.hears(channel) {
            return;
        }
        // The controller's value is the setting's position in its range.
        let x = f32::from(value) / 127.0;
        match number {
            EXPRESSION | BREATH => self.violin.player().expression(value),
            VIBRATO => self.violin.player().vibrato(value),
            VOLUME => self.set(|s| s.room.volume_db = room::Settings::volume_at(x)),
            PAN => self.set(|s| s.room = s.room.pan(1.98 * x - 0.99)),
            VIBRATO_RATE => self.set(|s| s.notes.vibrato_rate = 3.0 + 6.0 * x),
            SLIDE if self.settings.profile == Profile::Mpe => {
                self.set(|s| s.controller.pressure = x);
            }
            _ => {}
        }
    }

    fn control(&mut self, id: ControlId, value: f32) {
        match ViolinControl::all(&self.model).get(id.index()) {
            Some(ViolinControl::Expression) => self.violin.player().expression(seven_bits(value)),
            Some(ViolinControl::Vibrato) => self.violin.player().vibrato(seven_bits(value)),
            Some(ViolinControl::Body(index)) if value >= 0.5 => {
                let body = self.model.bodies[*index].settings();
                self.set(|s| s.chain.body = body);
            }
            Some(ViolinControl::Body(_)) | None => {}
        }
    }

    /// Plays `message` now. The engine counts channels from 1.
    fn apply(&mut self, message: MidiMessage) {
        match message {
            MidiMessage::NoteOn { channel, key, velocity } => {
                self.violin.key_down(channel + 1, key, velocity);
            }
            MidiMessage::NoteOff { channel, key, .. } => self.violin.key_up(channel + 1, key),
            MidiMessage::Pedal(PedalInput::Cc64, value) => self.violin.player().sustain(value >= 0.5),
            MidiMessage::PitchBend { channel, value } => self.violin.bend(channel + 1, value),
            // The wheel's position that bends by the interval: a part of
            // the range on that side.
            MidiMessage::Tuning { channel, semitones } => {
                let [down, up] = self.settings.notes.bend_range;
                let range = if semitones < 0.0 { down } else { up };
                self.violin.bend(channel + 1, if range > 0.0 { semitones / range } else { 0.0 });
            }
            MidiMessage::Pressure { channel, value }
                if self.settings.profile == Profile::Mpe && self.hears(channel) =>
            {
                self.violin.player().expression(value);
            }
            MidiMessage::Controller { channel, number, value } => self.controller(channel, number, value),
            MidiMessage::Control { id, value } => self.control(id, value),
            MidiMessage::AllOff => self.violin.player().release_all(),
            MidiMessage::Pedal(..)
            | MidiMessage::Pressure { .. }
            | MidiMessage::Program { .. }
            | MidiMessage::Unplayed => {}
        }
    }

    /// The next block: the instrument ticks until its output fills one at
    /// the host's rate, each message played before the tick that reaches
    /// its frame, and the block passes the room.
    fn fill(&mut self) {
        let size = self.block[0].len();
        let mut used = 0;
        while self.waiting[0].len() < size {
            let now = self.clock + self.waiting[0].len() as u64;
            while let Some(&(_, message)) = self.events.get(used).filter(|(frame, _)| *frame <= now) {
                self.apply(message);
                used += 1;
            }
            let sides = self.violin.tick();
            for ((rate, waiting), side) in self.rate.iter_mut().zip(&mut self.waiting).zip(sides) {
                rate.push(side, |y| waiting.push(y));
            }
        }
        self.events.drain(..used);
        for (block, waiting) in self.block.iter_mut().zip(&mut self.waiting) {
            block.copy_from_slice(&waiting[..size]);
            waiting.drain(..size);
        }
        if let Some(room) = &mut self.room {
            room.process(&mut self.block);
        }
        self.clock += size as u64;
        self.left = size;
    }

    /// Renders the next frames into `left` and `right` (equal lengths).
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let size = self.block[0].len();
        let mut at = 0;
        while at < left.len() {
            if self.left == 0 {
                self.fill();
            }
            let take = self.left.min(left.len() - at);
            let from = size - self.left;
            left[at..at + take].copy_from_slice(&self.block[0][from..from + take]);
            right[at..at + take].copy_from_slice(&self.block[1][from..from + take]);
            self.left -= take;
            at += take;
        }
    }
}

/// Where a stream's messages wait for its next block.
struct ViolinSink {
    queue: Arc<ArrayQueue<(u32, MidiMessage)>>,
}

impl Sink for ViolinSink {
    fn send(&self, message: MidiMessage, offset: u32) {
        let _ = self.queue.push((offset, message));
    }
}

/// The instrument of a stream.
struct ViolinSource {
    playing: Playing,
    queue: Arc<ArrayQueue<(u32, MidiMessage)>>,
}

impl Source for ViolinSource {
    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        // Each message takes effect its offset after the frame given out
        // next, and one block later: the frames of the block in hand are
        // already made, and a message that could only reach the next one
        // would land early or late by where the host's blocks fall.
        let next = self.playing.given() + CONVOLVER_BLOCK as u64;
        while let Some((offset, message)) = self.queue.pop() {
            self.playing.schedule(next + u64::from(offset), message);
        }
        self.playing.render(left, right);
    }

    fn sounding(&self) -> bool {
        self.playing.violin.sounding() || !self.playing.events.is_empty()
    }
}
