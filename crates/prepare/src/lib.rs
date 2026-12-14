#![forbid(unsafe_code)]
//! A library instrument and preset in, what the engine (`runtime`) plays
//! out: [`prepare`] builds one engine's voice bank ([`load_bank`]), output
//! chain, soundboard, room, string network and mic mix.
//!
//! Tuning, mode weights, the note-on timbre stage and voice level come from
//! the voice path (`note::reference_note`): every key is solved once and
//! each MIDI velocity gets its own voice through the note-on stage, so no
//! velocity scaling or loudness normalisation is applied here. Each key
//! carries its lifecycle data (`note::key_lifecycle`) and its damper noise
//! (`note::damper_noise`).
use dsp::math::db_to_gain;
use effects::microphones::active_mics;
use engine::{HarpSetup, OutputConfig, VoiceBank};
use library::{Instrument, Preset};
use std::sync::Arc;

mod bank;
mod celeste;
mod damper_woosh;
mod error;
mod guitar;
mod harp;
mod mic_models;
pub mod mic_setup;
mod nfx;
pub mod noises;
pub mod note;
mod output;
pub mod percussion;
pub mod polynet;
pub mod room;
pub mod soundboard;
mod spectrum_eq;
pub use bank::{BankReport, load_bank, spatap_mic_seed};
pub use error::Error;
pub use harp::BuiltHarp;
pub use output::{DEFAULT_POLYPHONY, engine_config, safety_clamp};
use output::{harp_spatap, output_config, soundboard_config};

/// What an instrument brings to every preparation besides the model.
#[derive(Debug)]
pub struct Sources<'a> {
    /// The instrument's name, which errors name.
    pub name: &'a str,
    /// The reverb rooms presets name; none: every preparation is dry.
    pub rooms: &'a [library::Room],
    /// Convolve the mics with the soundboard impulses.
    pub soundboard: bool,
    /// Play the recorded action noises (hammer knock, key release, pedal).
    pub noises: bool,
    /// The instrument's models of the model's name after it, in register
    /// order: a harpsichord's further registers (Ruckers U8', 4' after L8'),
    /// a hand pan's mallets after its hands.
    pub registers: &'a [&'a Instrument],
    /// The preset as one part of a layered preset.
    pub layer: Option<Layer>,
}

/// One part of a layered preset: its own engine.
#[derive(Debug, Clone, Copy)]
pub struct Layer {
    /// The part's index, which seeds its strike generator.
    pub index: u32,
    /// The part's master-gain factor, ahead of its limiter
    /// ([`OutputConfig::level`]).
    pub level: f32,
}

/// What a prepared reverb plays.
#[derive(Clone, Debug, PartialEq)]
pub enum Reverb {
    /// Through this built-in room.
    Room(String),
    /// Nothing: the preset has it off.
    Off,
    /// Nothing, though the preset has it on: why.
    Unavailable(String),
}

/// One engine's prepared parts.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub bank: Arc<VoiceBank>,
    pub output: OutputConfig,
    /// The sympathetic-string / soundboard network, or why it is missing.
    pub harp: Result<HarpSetup, Error>,
    pub reverb: Reverb,
    /// Stand-ins used and stages left out, for the report.
    pub notes: Vec<String>,
    /// The most modes any voice has.
    pub max_modes: usize,
    /// MIDI keys with prepared voices.
    pub keys: Vec<u8>,
    /// Keys that could not be prepared, with the reason.
    pub skipped: Vec<(u8, Error)>,
}

/// Prepares every playable key of `preset` on `instrument` at
/// `sample_rate`, with the rest of one engine's setup: the output chain,
/// soundboard, room, harp network and the mic mix. Takes a fraction of a
/// second.
///
/// # Errors
///
/// A `sample_rate` the engine does not support ([`engine::Error::SampleRate`]), a register or
/// model whose bank cannot be prepared ([`Error::Register`], [`Error::Model`]), or a preset for
/// which every key fails ([`Error::NoKeys`]).
pub fn prepare(
    instrument: &Instrument,
    preset: &Preset,
    sources: &Sources<'_>,
    sample_rate: u32,
) -> Result<Prepared, Error> {
    if !engine::SAMPLE_RATES.contains(&sample_rate) {
        return Err(engine::Error::SampleRate(sample_rate).into());
    }
    let registers = registers(preset, instrument, sources.registers);
    let mut prepared = if registers.len() > 1 || registers.first().is_some_and(|r| r.index != 0) {
        register_part(instrument, preset, sources, &registers, sample_rate)?
    } else {
        model_part(instrument, preset, sources, None, sample_rate)?
    };
    if let Some(layer) = sources.layer {
        // Each layer is its own engine whose strike generator is seeded
        // with the layer index.
        Arc::make_mut(&mut prepared.bank).rng_seed_offset = layer.index;
        prepared.output.level = layer.level;
    }
    Ok(prepared)
}

/// A harpsichord register that plays: register `index` plays the model's
/// `index`-th model of its name, at `level` (a factor).
struct PlayedRegister {
    index: usize,
    level: f32,
    on: bool,
}

/// Harpsichord registers: each register that is on plays its own model,
/// with that model's record for the key, and starts after the register's
/// jack delay ([`engine::Register`]).
/// The register-to-model table is *inferred* as the instrument's models
/// of the preset's name, in order from the preset's own model
/// (Ruckers L8', U8', 4' → a, b, c; Giusti a, b; a Hand Pan mallets
/// preset's register 0 is the mallets model). The register level (dB)
/// scales the register; detune is not applied (0 in every factory
/// preset). On a harpsichord every register is prepared, with whether
/// the preset has it on, for the switch keys
/// (`engine::VoiceBank::register_switches`); elsewhere only those on.
fn registers(preset: &Preset, inst: &Instrument, later: &[&Instrument]) -> Vec<PlayedRegister> {
    let models = 1 + later.len();
    let own = || vec![PlayedRegister { index: 0, level: 1.0, on: true }];
    let on = &preset.registers.on;
    if models < 2 || on.is_empty() {
        return own();
    }
    let levels = &preset.registers.levels_db;
    let switched = !inst.keys.register_offsets.is_empty();
    let out: Vec<PlayedRegister> = on
        .iter()
        .enumerate()
        .filter(|(r, on)| (switched || **on) && *r < models)
        .map(|(r, on)| PlayedRegister { index: r, level: levels.get(r).map_or(1.0, |&db| db_to_gain(db)), on: *on })
        .collect();
    if out.is_empty() { own() } else { out }
}

/// One engine for all registers, as the trial's single instrument: the
/// string network, soundboard, output stage and pedal sounds are the
/// preset's own model's, and every active register adds its voice
/// bank (its level in the bank gain), struck in register order at each
/// note-on (`VoiceBank::registers`). The models' string groups are
/// identical, so the shared soundboard serves them all; the network's
/// strings are the preset's model's note records, also when its own
/// register is off (Ruckers 4').
fn register_part(
    inst: &Instrument,
    preset: &Preset,
    sources: &Sources<'_>,
    registers: &[PlayedRegister],
    sample_rate: u32,
) -> Result<Prepared, Error> {
    // A worn instrument's jacks pluck unevenly: under a Condition c each
    // register's offset is scaled by 1 + c·u, u the hash of the seed and
    // the register's index.
    let condition = note::condition(preset);
    let offsets: Vec<f32> = (inst.keys.register_offsets.iter().zip(0u16..))
        .map(|(&offset, r)| {
            if condition.amount == 0.0 {
                return offset;
            }
            let u = dsp::rng::unit(physics::resonance::condition_hash_plain(condition.seed, f32::from(r), 0x5e72_811d));
            offset * condition.amount.mul_add(u, 1.0)
        })
        .collect();
    let at = |r: usize| offsets.get(r).copied().unwrap_or(0.0);
    let max_offset = offsets.iter().copied().fold(0.0f32, f32::max);
    let mut shared = None;
    let mut banks = Vec::new();
    let (mut keys, mut skipped, mut max_modes) = (Vec::new(), Vec::new(), 0);
    let mut registers_on = engine::Registers::NONE;
    for &PlayedRegister { index: r, level, on } in registers {
        registers_on = registers_on.with(r, on);
        let register = engine::Register { index: r, offset: at(r), max_offset };
        let register_inst = if r == 0 { inst } else { sources.registers[r - 1] };
        let part =
            model_part(register_inst, preset, sources, Some(register), sample_rate).map_err(|e| Error::Register {
                index: r,
                name: register_inst.identity.name.clone(),
                variant: register_inst.identity.variant.clone(),
                source: Box::new(e),
            })?;
        let mut bank = (*part.bank).clone();
        bank.gain *= level;
        banks.push(Arc::new(bank));
        keys.extend(part.keys.iter().copied());
        skipped.extend(part.skipped.iter().cloned());
        max_modes = max_modes.max(part.max_modes);
        if r == 0 {
            shared = Some(part);
        }
    }
    let mut out = match shared {
        Some(p) => p,
        None => model_part(inst, preset, sources, None, sample_rate)?,
    };
    keys.sort_unstable();
    keys.dedup();
    let mut primary = (*banks[0]).clone();
    primary.registers = banks[1..].to_vec();
    primary.registers_on = registers_on;
    // With two registers or more each follows the buff stop by the preset's
    // switch for it (Giusti: both; Ruckers L8' + U8': U8' alone).
    let buff = &preset.registers.buff;
    let layers = 1 + sources.registers.len();
    if layers >= 2 {
        primary.buff_registers =
            (0..layers).fold(engine::Registers::NONE, |m, r| m.with(r, buff.get(r).copied().unwrap_or(true)));
    }
    primary.register_switches = offsets.len().min(registers.len()) as u8;
    out.bank = Arc::new(primary);
    out.keys = keys;
    out.skipped = skipped;
    out.max_modes = out.max_modes.max(max_modes);
    Ok(out)
}

/// One model's engine: its bank (as `register` of a harpsichord), action
/// noises, output chain, soundboard, room, harp diffusion and mic mix.
fn model_part(
    inst: &Instrument,
    preset: &Preset,
    sources: &Sources<'_>,
    register: Option<engine::Register>,
    sample_rate: u32,
) -> Result<Prepared, Error> {
    let excitation = noises::excitation_waveform(&inst.samples);
    let rattle = noises::rattle_sample(&inst.samples);
    let (mut bank, report) =
        load_bank(inst, preset, sample_rate, excitation.as_ref(), rattle.as_ref()).map_err(|e| Error::Model {
            instrument: sources.name.to_owned(),
            model: inst.identity.name.clone(),
            source: Box::new(e),
        })?;
    bank.register = register;
    // A register's voices keep their own model's sends into the shared
    // string network.
    if register.is_some()
        && let Ok(harp) = &report.harp
    {
        bank.network_sends.clone_from(&harp.setup.sends);
    }
    let mut noise_error = None;
    if sources.noises {
        match noises::slice_list(&inst.noises.key_release_slices)
            .map(|slices| noises::noise_samples(&inst.samples, sample_rate, &slices))
        {
            Ok(n) => {
                bank.noises = n.map(|mut n| {
                    // 9.2.5 plays type-1 samples only through the
                    // percussion players (synthesised from the model's
                    // recipes); a model without recipes (Syngular) has
                    // no hammer percussion, not one-shot samples.
                    n.percussion.clear();
                    match &report.woosh {
                        Ok(w) => n.woosh = *w,
                        Err(e) => noise_error = Some(e.clone().during("pedal woosh")),
                    }
                    Arc::new(n)
                });
            }
            Err(e) => noise_error = Some(e),
        }
    }
    if report.keys.is_empty() {
        let why = report.failed.first().map_or(Error::Unusable("no keys"), |(_, e)| e.clone());
        return Err(Error::NoKeys { preset: preset.identity.name.clone(), source: Box::new(why) });
    }
    let mut output = output_config(inst, preset, sample_rate)
        .map_err(|e| Error::Output { preset: preset.identity.name.clone(), source: Box::new(e) })?;
    let mut notes = Vec::new();
    let mut mic_gains = None;
    let head = noises::head_response(&inst.samples).unwrap_or(None);
    match soundboard_config(inst, preset, sample_rate, head.as_ref()) {
        _ if !sources.soundboard => {}
        Ok(sb) => {
            output.soundboard = Some(sb.config);
            mic_gains = Some(sb.mic_gains);
            notes = sb.notes;
        }
        Err(e) => notes.push(format!("soundboard impulses not synthesised: {e}")),
    }
    let mut room_setup = None;
    let reverb = if sources.rooms.is_empty() {
        Reverb::Unavailable("no rooms (Instrument::set_rooms)".to_owned())
    } else {
        match room::room_setup(sources.rooms, &preset.reverb, output.mixer.sends.len().max(1), sample_rate) {
            Ok(Some(setup)) => {
                output.reverb = Some(setup.config());
                let room = Reverb::Room(setup.name.clone());
                room_setup = Some(setup);
                room
            }
            Ok(None) => Reverb::Off,
            Err(e) => Reverb::Unavailable(e.to_string()),
        }
    };
    if output.mic_delays.is_some() {
        output.harp_spatap = harp_spatap(inst, preset, mic_gains.as_deref(), sample_rate);
    }
    match mic_mix(preset, mic_gains.as_deref(), room_setup.as_ref()) {
        Ok(m) => output.mic_mix = Some(m),
        Err(e) => notes.push(format!("room mix gains not computed: {e}")),
    }
    if let Some(e) = noise_error {
        notes.push(format!("action noises not loaded: {e}"));
    }
    let harp = report.harp.map(|harp| {
        notes.extend(harp.reverb_note);
        harp.setup
    });
    Ok(Prepared {
        bank: Arc::new(bank),
        output,
        harp,
        reverb,
        notes,
        max_modes: report.max_modes,
        keys: report.keys,
        skipped: report.failed,
    })
}

/// [`OutputConfig::mic_mix`] for the active mics. `mic_gains` are the
/// soundboard's (unit without it); `room` the preset's reverb. A mic is
/// level-compensated in Sound Recording mode (3) with the preset's level
/// compensation set; the Binaural pair (models 10010 / 10011) always is.
fn mic_mix(
    preset: &Preset,
    mic_gains: Option<&[f32]>,
    room: Option<&room::RoomSetup>,
) -> Result<Vec<(f32, f32)>, Error> {
    let setup = &preset.microphones;
    let active = active_mics(&mic_setup::mixer_mics(setup), 0, effects::microphones::Pickups::Allowed);
    let compensated = mic_setup::levels_compensated(setup);
    let mics = active
        .iter()
        .enumerate()
        .map(|(j, &i)| effects::reverb::MicMix {
            gain: mic_gains.map_or(1.0, |g| g.get(j).copied().unwrap_or(1.0)),
            compensated: compensated
                || mic_gains.is_none()
                || setup.mics.get(i).is_some_and(|m| mic_setup::model(m).is_ear()),
            pattern: setup.mics.get(i).map_or(0.0, |m| mic_models::entry(mic_setup::model(m)).mix),
        })
        .collect::<Vec<_>>();
    Ok(effects::reverb::mix_gains(room.map(|r| (r.mix_db, r.scale)), &mics)?)
}
