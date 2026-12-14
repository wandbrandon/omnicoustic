//! The keyed instruments as instruments of the API: their models and
//! factory presets, the players they prepare, and a player's engines.
use crate::player::{LIVE_BLOCK, Timing, Voices};
use crate::preset::{Switch, Works};
use crate::stream::{KeyedSink, Sink, Source};
use crate::{Audio, Error, MidiFile, Patch, Preset, Result, Reverb, Score};
use engine::{Event, Priority};

/// Engine block size for offline rendering.
const BLOCK: usize = 256;

/// A keyed instrument: its models (one, or the variants of its name: a
/// harpsichord's registers, a hand pan's hands and mallets) and factory
/// presets.
pub(crate) struct KeyedWorks {
    /// In register order: a harpsichord's registers are its models from
    /// the preset's own on.
    models: Vec<::library::Instrument>,
    presets: Vec<Preset>,
    /// The reverb rooms presets name.
    rooms: Vec<::library::Room>,
    /// Whether players convolve the mics with the soundboard impulses.
    soundboard: bool,
    /// Whether players play the action noises.
    noises: bool,
}

impl KeyedWorks {
    /// `models` and their factory `presets`, without rooms.
    pub(crate) fn new(models: Vec<::library::Instrument>, presets: Vec<Preset>) -> Self {
        KeyedWorks { models, presets, rooms: Vec::new(), soundboard: true, noises: true }
    }

    /// One engine's voices for a preset that is not layered, or for one
    /// part of a layered preset.
    fn part(&self, name: &str, preset: &Preset, layer: Option<prepare::Layer>, sample_rate: u32) -> Result<Part> {
        let own = self.model_for(name, &preset.identity)?;
        let inst = &self.models[own];
        // The models of its name after it play a harpsichord's further registers.
        let registers: Vec<&::library::Instrument> =
            self.models[own + 1..].iter().filter(|m| m.identity.name == inst.identity.name).collect();
        let sources = prepare::Sources {
            name,
            rooms: &self.rooms,
            soundboard: self.soundboard,
            noises: self.noises,
            registers: &registers,
            layer,
        };
        let prepared = prepare::prepare(inst, preset, &sources, sample_rate)?;
        Ok(Part { prepared, sample_rate, polyphony: prepare::DEFAULT_POLYPHONY, threads: 0 })
    }

    /// The models' identities, in order.
    fn identities(&self) -> Vec<::library::instrument::Identity> {
        self.models.iter().map(|m| m.identity.clone()).collect()
    }

    /// A layered preset: one player per part, each with its own preset (or
    /// the enclosing one) and its own room, effects, equalizer and limiter;
    /// each part's level is its engine's master-gain factor, ahead of its
    /// limiter (`engine::OutputConfig::level`), and the parts are rendered
    /// with their transposition and summed.
    fn layered(&self, name: &str, preset: &Preset, sample_rate: u32) -> Result<KeyedPlayer> {
        let mut parts = Vec::new();
        for (i, (part_preset, layer)) in preset.parts().into_iter().enumerate() {
            let layer_part = prepare::Layer { index: i as u32, level: layer.level };
            let part = self.part(name, &part_preset, Some(layer_part), sample_rate).map_err(|e| Error::Layer {
                index: i,
                preset: part_preset.identity.name.clone(),
                source: Box::new(e),
            })?;
            parts.push((part, layer.transpose));
        }
        let mut parts = parts.into_iter();
        let lead = parts.next().ok_or(Error::Unusable("a layered preset without parts"))?;
        Ok(KeyedPlayer { lead, layers: parts.collect() })
    }

    /// The index of the model a preset plays
    /// ([`::library::preset::Identity::instrument_in`]).
    fn model_for(&self, name: &str, preset: &::library::preset::Identity) -> Result<usize> {
        preset.instrument_in(&self.identities()).ok_or_else(|| Error::NoModel {
            instrument: name.to_owned(),
            preset: preset.name.clone(),
            identity: Box::new([preset.instrument.clone(), preset.variant.clone(), preset.extra.clone()]),
        })
    }
}

impl Works for KeyedWorks {
    fn preset_names(&self) -> Vec<&str> {
        self.presets.iter().map(|p| p.identity.name.as_str()).collect()
    }

    fn patch(&self, name: &str) -> Option<Result<Patch>> {
        self.presets.iter().find(|p| p.identity.name == name).cloned().map(|preset| Ok(Patch::Keyed(preset)))
    }

    fn saved(&self, text: &str) -> Result<Patch> {
        crate::user_presets::from_ron(text).map(Patch::Keyed)
    }

    /// Prepares every playable key (a fraction of a second).
    fn play(&self, name: &str, patch: &Patch, sample_rate: u32) -> Result<Box<dyn Voices>> {
        let preset = patch.keyed().ok_or(Error::Unusable("a preset of another kind on a keyed instrument"))?;
        let player = if preset.layers.is_empty() {
            KeyedPlayer { lead: (self.part(name, preset, None, sample_rate)?, 0), layers: Vec::new() }
        } else {
            self.layered(name, preset, sample_rate)?
        };
        Ok(Box::new(player))
    }

    fn set_rooms(&mut self, rooms: Vec<::library::Room>) {
        self.rooms = rooms;
    }

    fn set_switch(&mut self, switch: Switch, on: bool) {
        match switch {
            Switch::Soundboard => self.soundboard = on,
            Switch::Noises => self.noises = on,
            Switch::TrialMute => {}
        }
    }

    fn model(&self, name: &str, preset: &Preset) -> Result<&::library::Instrument> {
        Ok(&self.models[self.model_for(name, &preset.identity)?])
    }
}

/// A keyed preset's engines, each with its transposition: one, or for a
/// layered preset one per part (its level is in its output), rendered and
/// summed.
#[derive(Clone)]
struct KeyedPlayer {
    /// The first part, what a layered preset's reports give.
    lead: (Part, i32),
    layers: Vec<(Part, i32)>,
}

impl KeyedPlayer {
    fn parts(&self) -> impl Iterator<Item = &(Part, i32)> {
        std::iter::once(&self.lead).chain(&self.layers)
    }

    fn parts_mut(&mut self) -> impl Iterator<Item = &mut Part> {
        std::iter::once(&mut self.lead).chain(&mut self.layers).map(|(part, _)| part)
    }
}

impl Voices for KeyedPlayer {
    fn boxed(&self) -> Box<dyn Voices> {
        Box::new(self.clone())
    }

    fn set_polyphony(&mut self, voices: usize) {
        for part in self.parts_mut() {
            part.polyphony = voices;
        }
    }

    fn set_threads(&mut self, threads: usize) {
        for part in self.parts_mut() {
            part.threads = threads;
        }
    }

    fn sample_rate(&self) -> u32 {
        self.lead.0.sample_rate
    }

    fn keys(&self) -> &[u8] {
        &self.lead.0.prepared.keys
    }

    fn reverb(&self) -> &Reverb {
        &self.lead.0.prepared.reverb
    }

    fn prepared(&self) -> Option<&prepare::Prepared> {
        Some(&self.lead.0.prepared)
    }

    fn render(&self, score: &Score, stages: Option<usize>) -> (Audio, Option<engine::StageEnergy>) {
        let (lead, transpose) = &self.lead;
        if self.layers.is_empty() {
            return lead.render(score, stages.is_some());
        }
        let (mut out, mut kept) = lead.render(&score.transposed(*transpose), stages == Some(0));
        for (i, (part, transpose)) in self.layers.iter().enumerate() {
            let (a, st) = part.render(&score.transposed(*transpose), stages == Some(i + 1));
            if st.is_some() {
                kept = st;
            }
            out.strike_fallbacks += a.strike_fallbacks;
            for (o, v) in out.left.iter_mut().zip(&a.left).chain(out.right.iter_mut().zip(&a.right)) {
                *o += v;
            }
        }
        (out, kept)
    }

    /// The channels merged; without a `tail` the notes ring out as
    /// [`Score::from_midi`] says.
    fn render_file(&self, file: &MidiFile, tail: Option<f64>) -> Audio {
        let score = Score::from_file(file);
        let score = match tail {
            Some(seconds) => score.tail(seconds),
            None => score,
        };
        self.render(&score, None).0
    }

    /// The first part's.
    fn timing(&self, score: &Score) -> Timing {
        let lead = &self.lead.0;
        let events = score.frames(lead.sample_rate);
        let frames = score.length_frames(lead.sample_rate);
        let mut engine = lead.engine(Priority::Ordinary);
        let (mut l, mut r) = (vec![0f32; LIVE_BLOCK], vec![0f32; LIVE_BLOCK]);
        let mut next = 0;
        Timing::measure(LIVE_BLOCK, lead.sample_rate, frames, |pos| {
            next = engine.feed(&events, next, pos, LIVE_BLOCK);
            engine.engine.process(&mut l, &mut r);
        })
    }

    /// A layered preset plays every part, each its own engine, summed.
    fn stream(&self) -> Vec<(Box<dyn Sink>, Box<dyn Source>)> {
        self.parts()
            .map(|(part, transpose)| {
                let Scheduler { handle, engine } = part.engine(Priority::Audio);
                let sink: Box<dyn Sink> = Box::new(KeyedSink { handle, transpose: *transpose });
                let source: Box<dyn Source> = Box::new(engine);
                (sink, source)
            })
            .collect()
    }
}

/// One engine's prepared voices.
#[derive(Clone)]
struct Part {
    prepared: prepare::Prepared,
    sample_rate: u32,
    /// Max Polyphony (host option): sounding voices beyond it are faded
    /// out, quietest first ([`crate::Player::set_polyphony`]).
    polyphony: usize,
    /// Threads rendering voices (0: one per core, [`crate::Player::set_threads`]).
    threads: usize,
}

impl Part {
    /// Renders `score` offline, including its release tail; `stages`: with
    /// the soundboard-stage energies.
    fn render(&self, score: &Score, stages: bool) -> (Audio, Option<engine::StageEnergy>) {
        let events = score.frames(self.sample_rate);
        let frames = score.length_frames(self.sample_rate);
        let mut engine = self.engine(Priority::Ordinary);
        if stages {
            engine.engine.enable_stage_energy();
        }
        let (mut l, mut r) = (vec![0f32; BLOCK], vec![0f32; BLOCK]);
        let mut audio = Audio {
            sample_rate: self.sample_rate,
            left: Vec::with_capacity(frames),
            right: Vec::with_capacity(frames),
            strike_fallbacks: 0,
        };
        let mut next = 0;
        let mut pos = 0;
        while pos < frames {
            next = engine.feed(&events, next, pos, BLOCK);
            engine.engine.process(&mut l, &mut r);
            audio.left.extend_from_slice(&l);
            audio.right.extend_from_slice(&r);
            pos += BLOCK;
        }
        audio.left.truncate(frames);
        audio.right.truncate(frames);
        audio.strike_fallbacks = engine.engine.strike_fallbacks();
        (audio, engine.engine.stage_energy().cloned())
    }

    fn engine(&self, priority: Priority) -> Scheduler {
        let config = engine::Config {
            threads: self.threads,
            priority,
            ..prepare::engine_config(self.sample_rate, self.prepared.max_modes, self.polyphony)
                .expect("prepare checked the rate")
        };
        let (handle, mut engine) = engine::new(config);
        engine.set_output(self.prepared.output.clone()).expect("preset output gain is finite");
        if let Ok(h) = &self.prepared.harp {
            // A description the network rejects leaves the harp out; the
            // reason is in `harp` only for builder failures.
            let _ = engine.set_harp(h.clone());
        }
        handle.set_bank(self.prepared.bank.clone()).expect("fresh engine queue has room");
        Scheduler { handle, engine }
    }
}

struct Scheduler {
    handle: engine::EngineHandle,
    engine: engine::AudioEngine,
}

impl Scheduler {
    /// Queues the events falling in `[pos, pos + n)` with in-block offsets
    /// and returns the index of the first later event.
    fn feed(&self, events: &[(usize, Event)], mut next: usize, pos: usize, n: usize) -> usize {
        while next < events.len() && events[next].0 < pos + n {
            let (frame, ev) = &events[next];
            let offset = (frame - pos.min(*frame)) as u32;
            // A full queue drops the event rather than blocking the audio thread.
            let _ = self.handle.send(ev.clone().at(offset));
            next += 1;
        }
        next
    }
}
