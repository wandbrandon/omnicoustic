//! The parameters hosts see, their values (shared by the main and audio
//! threads), and the plugin's saved state.
use crate::error::Error;
use crate::instruments::INSTRUMENTS;
use crate::stream::Setup;
use crate::{OmniAudioProcessor, OmniMainThread};
use clack_extensions::params::*;
use clack_extensions::state::PluginStateImpl;
use clack_plugin::events::event_types::ParamValueEvent;
use clack_plugin::events::spaces::CoreEventSpace;
use clack_plugin::prelude::*;
use clack_plugin::stream::{InputStream, OutputStream};
use omnicoustic::session::Chosen;
use omnicoustic::{Patch, Preset};
use serde::{Deserialize, Serialize};
use std::ffi::CStr;
use std::fmt::Write as _;
use std::io::{Read, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};

pub const INSTRUMENT: ClapId = ClapId::new(1);
pub const VOLUME: ClapId = ClapId::new(2);
pub const HARDNESS: ClapId = ClapId::new(3);
pub const REVERB: ClapId = ClapId::new(4);

/// One parameter as hosts see it.
struct Spec {
    id: ClapId,
    name: &'static str,
    min: f64,
    max: f64,
    default: f64,
    /// Whole values only (a choice or a switch).
    stepped: bool,
}

const SPECS: [Spec; 4] = [
    Spec {
        id: INSTRUMENT,
        name: "Instrument",
        min: 0.,
        max: (INSTRUMENTS.len() - 1) as f64,
        default: 0.,
        stepped: true,
    },
    Spec { id: VOLUME, name: "Volume", min: -60., max: 12., default: 0., stepped: false },
    Spec { id: HARDNESS, name: "Hardness", min: -1., max: 1., default: 0., stepped: false },
    Spec { id: REVERB, name: "Reverb", min: 0., max: 1., default: 1., stepped: true },
];

/// Every parameter's id.
pub(crate) const PARAMETERS: [ClapId; SPECS.len()] = [INSTRUMENT, VOLUME, HARDNESS, REVERB];

fn spec(id: ClapId) -> Option<(usize, &'static Spec)> {
    SPECS.iter().enumerate().find(|(_, s)| s.id == id)
}

/// The parameter values, readable from any thread.
pub(crate) struct Values([AtomicU64; SPECS.len()]);

impl Values {
    pub(crate) fn new() -> Self {
        Values(SPECS.map(|s| AtomicU64::new(s.default.to_bits())))
    }

    pub(crate) fn get(&self, id: ClapId) -> f64 {
        spec(id).map_or(0., |(i, _)| f64::from_bits(self.0[i].load(Ordering::Relaxed)))
    }

    /// Sets a value, clamped to its range (and whole for a stepped one).
    /// A value that is not finite is ignored: the gain smoothing would keep
    /// a NaN for good.
    pub(crate) fn set(&self, id: ClapId, value: f64) {
        if !value.is_finite() {
            return;
        }
        if let Some((i, s)) = spec(id) {
            let v = value.clamp(s.min, s.max);
            let v = if s.stepped { v.round() } else { v };
            self.0[i].store(v.to_bits(), Ordering::Relaxed);
        }
    }

    pub(crate) fn handle(&self, event: &ParamValueEvent) {
        if let Some(id) = event.param_id() {
            self.set(id, event.value());
        }
    }

    /// The engine these values ask for.
    pub(crate) fn setup(&self) -> Setup {
        Setup {
            instrument: self.get(INSTRUMENT) as usize,
            hardness: (self.get(HARDNESS) * 100.).round() as i32,
            reverb: self.get(REVERB) >= 0.5,
        }
    }

    /// The output gain the Volume parameter asks for.
    pub(crate) fn gain(&self) -> f32 {
        10f64.powf(self.get(VOLUME) / 20.) as f32
    }
}

impl PluginMainThreadParams for OmniMainThread<'_> {
    fn count(&self) -> u32 {
        SPECS.len() as u32
    }

    fn get_info(&self, index: u32, info: &mut ParamInfoWriter) {
        let Some(s) = SPECS.get(index as usize) else { return };
        let mut flags = ParamInfoFlags::IS_AUTOMATABLE;
        if s.stepped {
            flags |= ParamInfoFlags::IS_STEPPED;
        }
        if s.id == INSTRUMENT {
            flags |= ParamInfoFlags::IS_ENUM;
        }
        info.set(&ParamInfo {
            id: s.id,
            flags,
            cookie: clack_plugin::utils::Cookie::default(),
            name: s.name.as_bytes(),
            module: b"",
            min_value: s.min,
            max_value: s.max,
            default_value: s.default,
        });
    }

    fn get_value(&self, id: ClapId) -> Option<f64> {
        spec(id).map(|_| self.shared.values.get(id))
    }

    fn value_to_text(&self, id: ClapId, value: f64, writer: &mut ParamDisplayWriter) -> std::fmt::Result {
        match id {
            INSTRUMENT => write!(writer, "{}", INSTRUMENTS.get(value.round() as usize).map_or("?", |i| i.0)),
            VOLUME => write!(writer, "{value:.1} dB"),
            HARDNESS => write!(writer, "{value:+.2}"),
            REVERB => write!(writer, "{}", if value >= 0.5 { "On" } else { "Off" }),
            _ => Err(std::fmt::Error),
        }
    }

    fn text_to_value(&self, id: ClapId, text: &CStr) -> Option<f64> {
        let text = text.to_str().ok()?.trim();
        match id {
            INSTRUMENT => INSTRUMENTS.iter().position(|i| i.0.eq_ignore_ascii_case(text)).map(|i| i as f64),
            VOLUME => text.trim_end_matches("dB").trim().parse().ok(),
            HARDNESS => text.parse().ok(),
            REVERB => match text.to_ascii_lowercase().as_str() {
                "on" | "1" => Some(1.),
                "off" | "0" => Some(0.),
                _ => None,
            },
            _ => None,
        }
    }

    fn flush(&self, input: &InputEvents, _output: &mut OutputEvents) {
        for event in input {
            if let Some(CoreEventSpace::ParamValue(e)) = event.as_core_event() {
                self.shared.values.handle(e);
            }
        }
    }
}

impl PluginAudioProcessorParams for OmniAudioProcessor<'_> {
    fn flush(&mut self, input: &InputEvents, _output: &mut OutputEvents) {
        for event in input {
            if let Some(CoreEventSpace::ParamValue(e)) = event.as_core_event() {
                self.shared.values.handle(e);
            }
        }
    }
}

/// The saved state: a tag, a version, how many parameters there are, each
/// one's id and value, then the instrument and preset as RON.
const STATE_TAG: &[u8; 4] = b"OMNI";
/// Version 4 saves the preset as a [`Patch`], of a keyed instrument or an
/// organ; version 3 saved a keyed instrument's preset bare. Version 2 saved
/// the trial's preset state, which is no longer read: its parameters load,
/// and the instrument parameter brings its instrument back.
const STATE_VERSION: u32 = 4;
const KEYED_STATE_VERSION: u32 = 3;

/// What a project keeps beyond the parameters: the preset as it was edited.
#[derive(Serialize, Deserialize)]
struct Saved<P = Patch> {
    id: String,
    chosen: Chosen,
    preset: P,
}

impl Saved {
    /// What a project of `version` saved, from its RON.
    fn read(version: u32, text: &str) -> Result<Self, ron::error::SpannedError> {
        if version == KEYED_STATE_VERSION {
            let Saved::<Preset> { id, chosen, preset } = ron::from_str(text)?;
            return Ok(Saved { id, chosen, preset: Patch::Keyed(preset) });
        }
        ron::from_str(text)
    }
}

impl PluginStateImpl for OmniMainThread<'_> {
    fn save(&self, output: &mut OutputStream) -> Result<(), PluginError> {
        output.write_all(STATE_TAG)?;
        output.write_all(&STATE_VERSION.to_le_bytes())?;
        output.write_all(&(SPECS.len() as u32).to_le_bytes())?;
        for s in &SPECS {
            output.write_all(&s.id.get().to_le_bytes())?;
            output.write_all(&self.shared.values.get(s.id).to_le_bytes())?;
        }
        // A project restored a moment ago saves what it asked for; a plain
        // load still on its way saves no preset (its instrument parameter
        // brings the instrument back).
        let now = self.shared.session.now();
        let saved = match now.switching {
            Some(s) => s.preset.map(|preset| Saved { id: s.id, chosen: s.chosen, preset }),
            None => now.preset.map(|preset| Saved { id: now.id, chosen: now.chosen, preset }),
        };
        if let Some(saved) = saved {
            let saved = ron::to_string(&saved).map_err(Error::WritePreset)?;
            output.write_all(saved.as_bytes())?;
        }
        Ok(())
    }

    fn load(&self, input: &mut InputStream) -> Result<(), PluginError> {
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        let body = bytes.strip_prefix(STATE_TAG).ok_or(Error::NotOurState)?;
        let (version, rest) = body.split_first_chunk::<4>().ok_or(Error::TruncatedState)?;
        // Before version 2: parameters only, as many as fit.
        let version = u32::from_le_bytes(*version);
        let (values, saved) = match version {
            1 => (rest, &[][..]),
            2 | KEYED_STATE_VERSION | STATE_VERSION => {
                let (count, rest) = rest.split_first_chunk::<4>().ok_or(Error::TruncatedState)?;
                let (values, saved) =
                    rest.split_at_checked(u32::from_le_bytes(*count) as usize * 12).ok_or(Error::TruncatedState)?;
                (values, if version == 2 { &[][..] } else { saved })
            }
            _ => return Err(Error::StateVersion(version).into()),
        };
        // What is playing goes first: the parameters then find it already there.
        if !saved.is_empty() {
            let text = std::str::from_utf8(saved).map_err(Error::PresetText)?;
            let saved = Saved::read(version, text).map_err(Error::ReadPreset)?;
            saved.preset.check().map_err(Error::Preset)?;
            self.shared.session.restore(&saved.id, saved.chosen, saved.preset);
        }
        // Each value is its parameter id then its value; unknown ids are skipped.
        for &[a, b, c, d, ref value @ ..] in values.as_chunks::<12>().0 {
            let id = u32::from_le_bytes([a, b, c, d]);
            let value = f64::from_le_bytes(*value);
            if let Some(id) = ClapId::from_raw(id) {
                self.shared.values.set(id, value);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The edited preset a project keeps reads back as it was. Skips
    /// without a library.
    #[test]
    fn a_saved_preset_reads_back() {
        let Ok(library) = omnicoustic::library::Library::open_default() else { return };
        let Some(&id) = library.instruments().first() else { return };
        let inst = library.instrument(id).unwrap();
        let name = inst.preset_names()[0].to_owned();
        let mut preset = inst.preset(&name).unwrap();
        preset.set("hammer_hardness", 0.3).unwrap();
        // As version 3 saved it, and as it is saved now.
        let keyed = Saved { id: id.to_owned(), chosen: Chosen::Factory(name), preset };
        let old = Saved::read(KEYED_STATE_VERSION, &ron::to_string(&keyed).unwrap()).unwrap();
        let read = Saved::read(STATE_VERSION, &ron::to_string(&old).unwrap()).unwrap();
        assert_eq!((read.id, read.chosen, read.preset), (keyed.id, keyed.chosen, Patch::Keyed(keyed.preset)));
    }
}
