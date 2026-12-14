//! Omnicoustic as an instrument plugin: a CLAP plugin (clack), whose binary
//! also exports VST3 and Audio Unit v2 entry points through free-audio's
//! clap-wrapper. `scripts/plugin/install.sh` builds and installs all three.
//!
//! MIDI notes and the pedals ([`MidiMessage`]) play the engine sample-accurately. The parameters are the instrument,
//! an output volume, the hammer hardness and the reverb switch; the rest of
//! the preset is edited in the window and saved with the project. The engine
//! (`stream`) prepares a new setup on a thread of its own and hands over to
//! it without stopping the notes that sound.
// `deny`, not `forbid`: clack's export macro allows it for the entry point.
#![deny(unsafe_code)]
use clack_extensions::audio_ports::*;
use clack_extensions::gui::PluginGui;
use clack_extensions::note_ports::*;
use clack_extensions::params::PluginParams;
use clack_extensions::state::PluginState;
use clack_plugin::events::event_types::{NoteExpressionType, ParamValueEvent};
use clack_plugin::events::spaces::CoreEventSpace;
use clack_plugin::events::{Match, Pckn};
use clack_plugin::prelude::*;
use omnicoustic::session::Session;
use omnicoustic::{Activity, MAX_STREAM_BLOCK, MidiMessage};
use std::sync::Arc;

mod error;
#[cfg(feature = "gpui-editor")]
#[path = "gui_gpui.rs"]
mod gui;
mod instruments;
mod params;
mod stream;
pub use instruments::INSTRUMENTS;
pub use params::{HARDNESS, INSTRUMENT, REVERB, VOLUME};

#[derive(Debug)]
pub struct Omnicoustic;

impl Plugin for Omnicoustic {
    type AudioProcessor<'a> = OmniAudioProcessor<'a>;
    type Shared<'a> = OmniShared;
    type MainThread<'a> = OmniMainThread<'a>;

    fn declare_extensions(builder: &mut PluginExtensions<Self>, _shared: Option<&OmniShared>) {
        builder
            .register::<PluginAudioPorts>()
            .register::<PluginNotePorts>()
            .register::<PluginParams>()
            .register::<PluginState>()
            .register::<PluginGui>();
    }
}

impl DefaultPluginFactory for Omnicoustic {
    fn get_descriptor() -> PluginDescriptor {
        use clack_plugin::plugin::features::*;
        PluginDescriptor::new("audio.omnicoustic.omnicoustic", "Omnicoustic")
            .with_vendor("Omnicoustic")
            .with_version(env!("CARGO_PKG_VERSION"))
            .with_description("Physically modelled pianos and instruments")
            .with_features([INSTRUMENT, STEREO])
    }

    fn new_shared(_host: HostSharedHandle) -> Result<OmniShared, PluginError> {
        let (values, activity) = (Arc::new(params::Values::new()), Arc::<Activity>::default());
        let host = Arc::new(stream::HostOutput::new(activity.clone()));
        let session = Session::start(INSTRUMENTS[0].1, host.clone());
        let watching = (values.clone(), session.clone(), host.clone());
        std::thread::Builder::new()
            .name("omnicoustic-host".into())
            .spawn(move || stream::watch(watching.0, watching.1, watching.2))
            .map_err(error::Error::EngineThread)?;
        Ok(OmniShared { values, activity, host, session })
    }

    fn new_main_thread<'a>(
        _host: HostMainThreadHandle<'a>,
        shared: &'a OmniShared,
    ) -> Result<OmniMainThread<'a>, PluginError> {
        Ok(OmniMainThread { shared, window: std::cell::RefCell::default() })
    }
}

/// The controllers a note's expressions play: its vibrato the mod wheel,
/// its expression the expression controller, its brightness an MPE key's
/// slide.
const MOD_WHEEL: u8 = 1;
const EXPRESSION: u8 = 11;
const SLIDE: u8 = 74;

/// The one key a host's note event names, if it is a MIDI key (0 to 127):
/// a wildcard or a key past the keyboard plays nothing.
fn midi_key(key: Match<u16>) -> Option<u8> {
    match key {
        Match::Specific(key) => u8::try_from(key).ok().filter(|key| *key < 128),
        Match::All => None,
    }
}

/// The channel a host's note event names (the mapping in force routes it
/// to an organ's keyboard); a wildcard
/// is the first.
fn midi_channel(channel: Match<u16>) -> u8 {
    channel.into_specific().map_or(0, |channel| (channel & 0x0f) as u8)
}

/// What the main and audio threads share: the parameter values, what is
/// played, for the editor to show, and the engine.
pub struct OmniShared {
    values: Arc<params::Values>,
    activity: Arc<Activity>,
    host: Arc<stream::HostOutput>,
    session: Session,
}

impl std::fmt::Debug for OmniShared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OmniShared").finish_non_exhaustive()
    }
}

impl PluginShared<'_> for OmniShared {}

impl Drop for OmniShared {
    fn drop(&mut self) {
        self.host.close();
    }
}

pub struct OmniMainThread<'a> {
    shared: &'a OmniShared,
    /// The editor, while the host has it open.
    window: std::cell::RefCell<gui::Open>,
}

impl<'a> std::fmt::Debug for OmniMainThread<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OmniMainThread").finish_non_exhaustive()
    }
}

impl<'a> PluginMainThread<'a, OmniShared> for OmniMainThread<'a> {}

pub struct OmniAudioProcessor<'a> {
    shared: &'a OmniShared,
    stream: stream::Stream,
    /// The parameters as the host last heard them.
    told: [f64; params::PARAMETERS.len()],
}

impl<'a> std::fmt::Debug for OmniAudioProcessor<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OmniAudioProcessor").finish_non_exhaustive()
    }
}

impl<'a> PluginAudioProcessor<'a, OmniShared, OmniMainThread<'a>> for OmniAudioProcessor<'a> {
    fn activate(
        _host: HostAudioProcessorHandle<'a>,
        _main_thread: &OmniMainThread,
        shared: &'a OmniShared,
        config: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        // A rate outside the engine's range, or not a number, is refused
        // here: the cast saturates and the range check then fails.
        let rate = config.sample_rate.round() as u32;
        if !omnicoustic::SAMPLE_RATES.contains(&rate) {
            return Err(error::Error::SampleRate(config.sample_rate).into());
        }
        shared.host.activate(rate);
        shared.session.again();
        let stream = stream::Stream::start(shared.host.clone(), config.sample_rate);
        Ok(OmniAudioProcessor { shared, stream, told: params::PARAMETERS.map(|id| shared.values.get(id)) })
    }

    fn deactivate(self, _main_thread: &OmniMainThread) {
        self.shared.host.deactivate();
    }

    fn process(&mut self, _process: Process, mut audio: Audio, events: Events) -> Result<ProcessStatus, PluginError> {
        let n = audio.frames_count() as usize;
        let mut port = audio.output_port(0).ok_or(error::Error::NoOutputPort)?;
        let mut channels = port.channels()?.into_f32().ok_or(error::Error::OutputFormat)?;
        let (mut first, mut rest) = channels.split_at_mut(1);
        let (Some(left), Some(right)) = (first.channel_mut(0), rest.channel_mut(0)) else {
            return Err(error::Error::NotStereo.into());
        };

        // Events are in time order: each goes to the chunk it falls in, at its offset there.
        let mut input = events.input.iter().peekable();
        let mut start = 0;
        while start < n {
            let len = (n - start).min(MAX_STREAM_BLOCK);
            while let Some(event) = input.next_if(|e| (e.header().time() as usize) < start + len) {
                let offset = (event.header().time() as usize).saturating_sub(start) as u32;
                self.handle(event, offset);
            }
            self.stream.swap();
            self.stream.render(
                &mut left[start..start + len],
                &mut right[start..start + len],
                self.shared.values.gain(),
            );
            start += len;
        }
        for (side, samples) in [&*left, &*right].into_iter().enumerate() {
            self.shared.activity.report_peak(side, samples[..n].iter().fold(0., |peak, s| s.abs().max(peak)));
        }
        // What the window changed, for the host to show.
        for (id, told) in params::PARAMETERS.into_iter().zip(&mut self.told) {
            let value = self.shared.values.get(id);
            if value != *told && events.output.try_push(ParamValueEvent::new(0, id, Pckn::match_all(), value)).is_ok() {
                *told = value;
            }
        }
        Ok(ProcessStatus::Continue)
    }
}

impl OmniAudioProcessor<'_> {
    fn handle(&mut self, event: &UnknownEvent, offset: u32) {
        let controls = self.stream.controls();
        match event.as_core_event() {
            Some(CoreEventSpace::ParamValue(e)) => {
                self.shared.values.handle(e);
                // The host knows the value it sent; the others may still be
                // the window's, to be told.
                if let Some(i) = e.param_id().and_then(|id| params::PARAMETERS.iter().position(|p| *p == id)) {
                    self.told[i] = self.shared.values.get(params::PARAMETERS[i]);
                }
            }
            Some(CoreEventSpace::NoteOn(e)) => {
                if let (true, Some(key)) = (e.port_index().matches(0u16), midi_key(e.key())) {
                    let velocity = (e.velocity() * 127.).round().clamp(1., 127.) as u8;
                    self.shared.activity.note_on(key, e.velocity() as f32);
                    let message = self.shared.host.keyboards.route(MidiMessage::NoteOn {
                        channel: midi_channel(e.channel()),
                        key,
                        velocity,
                    });
                    self.shared.host.heard.force_push(message);
                    if let Some(c) = controls {
                        c.apply(message, offset);
                    }
                }
            }
            Some(CoreEventSpace::NoteOff(e)) => {
                if let (true, Some(key)) = (e.port_index().matches(0u16), midi_key(e.key())) {
                    self.shared.activity.note_off(key);
                    let message = self.shared.host.keyboards.route(MidiMessage::NoteOff {
                        channel: midi_channel(e.channel()),
                        key,
                        velocity: 0,
                    });
                    self.shared.host.heard.force_push(message);
                    if let Some(c) = controls {
                        c.apply(message, offset);
                    }
                }
            }
            Some(CoreEventSpace::NoteChoke(e)) => {
                if let Some(key) = midi_key(e.key()) {
                    self.shared.activity.note_off(key);
                    let message = self.shared.host.keyboards.route(MidiMessage::NoteOff {
                        channel: midi_channel(e.channel()),
                        key,
                        velocity: 0,
                    });
                    self.shared.host.heard.force_push(message);
                    if let Some(c) = controls {
                        c.apply(message, offset);
                    }
                }
            }
            // A host that speaks CLAP's notes sends a key's pressure,
            // slide and bend as its expressions: the same messages an MPE
            // controller's MIDI gives, on the note's channel.
            Some(CoreEventSpace::NoteExpression(e)) => {
                let channel = midi_channel(e.channel());
                let seven_bits = |value: f64| (127.0 * value.clamp(0.0, 1.0)).round() as u8;
                let controller = |number: u8| MidiMessage::Controller { channel, number, value: seven_bits(e.value()) };
                let message = match e.expression_type() {
                    Some(NoteExpressionType::Pressure) => {
                        Some(MidiMessage::Pressure { channel, value: seven_bits(e.value()) })
                    }
                    Some(NoteExpressionType::Tuning) => {
                        Some(MidiMessage::Tuning { channel, semitones: e.value() as f32 })
                    }
                    Some(NoteExpressionType::Expression) => Some(controller(EXPRESSION)),
                    Some(NoteExpressionType::Vibrato) => Some(controller(MOD_WHEEL)),
                    Some(NoteExpressionType::Brightness) => Some(controller(SLIDE)),
                    // The level and the place are the output's, and a kind this
                    // build does not know is not played.
                    Some(_) | None => None,
                };
                if let (Some(message), Some(c)) = (message, controls) {
                    c.apply(message, offset);
                }
            }
            Some(CoreEventSpace::Midi(e)) => {
                if let Some(message) = MidiMessage::parse(&e.data()).map(|m| self.shared.host.keyboards.route(m)) {
                    self.shared.host.heard.force_push(message);
                    match message {
                        MidiMessage::NoteOn { key, velocity, .. } => {
                            self.shared.activity.note_on(key, velocity as f32 / 127.);
                        }
                        MidiMessage::NoteOff { key, .. } => self.shared.activity.note_off(key),
                        _ => {}
                    }
                    if let Some(c) = controls {
                        c.apply(message, offset);
                    }
                }
            }
            _ => {}
        }
    }
}

impl PluginAudioPortsImpl for OmniMainThread<'_> {
    fn count(&self, is_input: bool) -> u32 {
        if is_input { 0 } else { 1 }
    }

    fn get(&self, index: u32, is_input: bool, writer: &mut AudioPortInfoWriter) {
        if !is_input && index == 0 {
            writer.set(&AudioPortInfo {
                id: ClapId::new(1),
                name: b"main",
                channel_count: 2,
                flags: AudioPortFlags::IS_MAIN,
                port_type: Some(AudioPortType::STEREO),
                in_place_pair: None,
            });
        }
    }
}

impl PluginNotePortsImpl for OmniMainThread<'_> {
    fn count(&self, is_input: bool) -> u32 {
        if is_input { 1 } else { 0 }
    }

    fn get(&self, index: u32, is_input: bool, writer: &mut NotePortInfoWriter) {
        if is_input && index == 0 {
            // MIDI too: the pedals arrive as controller messages.
            writer.set(&NotePortInfo {
                id: ClapId::new(1),
                name: b"main",
                preferred_dialect: Some(NoteDialect::Clap),
                supported_dialects: NoteDialects::CLAP | NoteDialects::MIDI,
            });
        }
    }
}

clack_export_entry!(SinglePluginEntry<Omnicoustic>);
clap_wrapper::export_vst3!();
clap_wrapper::export_auv2!();
