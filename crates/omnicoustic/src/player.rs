//! A prepared [`Player`]: offline rendering, the live path's timing, and
//! its stream for a host, over the [`Voices`] of whichever kind of
//! instrument prepared it.
use crate::stream::{Sink, Source};
use crate::{Audio, Controls, MidiFile, Renderer, Reverb, Score};

/// Prepared voices for one preset at one sample rate.
pub struct Player {
    pub(crate) voices: Box<dyn Voices>,
}

impl Clone for Player {
    fn clone(&self) -> Self {
        Player { voices: self.voices.boxed() }
    }
}

impl std::fmt::Debug for Player {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Player").finish_non_exhaustive()
    }
}

/// What one kind of instrument prepared from a preset at one sample rate:
/// everything a [`Player`] asks of it. A kind of instrument is one
/// implementation of this and of [`crate::preset::Works`].
pub(crate) trait Voices: Send + Sync {
    /// A copy, for [`Player`]'s `Clone`.
    fn boxed(&self) -> Box<dyn Voices>;
    /// Max Polyphony, at least 1.
    fn set_polyphony(&mut self, voices: usize);
    /// The threads rendering voices (0: one per available core).
    fn set_threads(&mut self, threads: usize);
    fn sample_rate(&self) -> u32;
    /// The MIDI keys that sound.
    fn keys(&self) -> &[u8];
    fn reverb(&self) -> &Reverb;
    /// What a keyed engine prepared, for its reports; none on the others.
    fn prepared(&self) -> Option<&prepare::Prepared> {
        None
    }
    /// Renders `score` offline. `stages`: the part whose soundboard-stage
    /// energies to keep, for a kind that has them.
    fn render(&self, score: &Score, stages: Option<usize>) -> (Audio, Option<engine::StageEnergy>);
    /// Renders a MIDI file offline, its channels as this kind takes them,
    /// to its end and `tail` seconds more (this kind's own without one).
    fn render_file(&self, file: &MidiFile, tail: Option<f64>) -> Audio;
    /// The cost of each live block ([`LIVE_BLOCK`] frames) of `score`.
    fn timing(&self, score: &Score) -> Timing;
    /// A stream's engines, each with what takes its messages.
    fn stream(&self) -> Vec<(Box<dyn Sink>, Box<dyn Source>)>;
}

/// Live playback renders whole blocks of this size (a multiple of the
/// soundboard convolver's 64-frame block); the device takes frames from them.
pub const LIVE_BLOCK: usize = 512;
/// Silent blocks a new stream renders before it is heard ([`Player::stream`]).
const WARM_UP_BLOCKS: usize = 4;

/// Per-block cost of the live path ([`Player::timing`]).
#[derive(Debug, Clone)]
pub struct Timing {
    /// Frames per block and the real-time budget of one block (seconds).
    pub block: usize,
    pub budget: f64,
    /// Seconds each block took (event feed and engine process).
    pub blocks: Vec<f64>,
}

impl Timing {
    /// Times `frames` of live playback in blocks of `block` at `sample_rate`:
    /// `step(position)` feeds the events and renders the block starting at
    /// frame `position`.
    pub(crate) fn measure(block: usize, sample_rate: u32, frames: usize, mut step: impl FnMut(usize)) -> Self {
        let mut blocks = Vec::with_capacity(frames / block + 1);
        let mut pos = 0;
        while pos < frames {
            let start = std::time::Instant::now();
            step(pos);
            blocks.push(start.elapsed().as_secs_f64());
            pos += block;
        }
        Timing { block, budget: block as f64 / f64::from(sample_rate), blocks }
    }

    /// The given quantile (0..=1) of the block times, as a fraction of the
    /// budget.
    pub fn quantile(&self, q: f64) -> f64 {
        let mut v = self.blocks.clone();
        v.sort_by(f64::total_cmp);
        v.get(((v.len().saturating_sub(1)) as f64 * q) as usize).map_or(0.0, |t| t / self.budget)
    }

    /// Blocks that took longer than their budget.
    pub fn overruns(&self) -> usize {
        self.blocks.iter().filter(|&&t| t > self.budget).count()
    }
}

impl Player {
    /// Sets Max Polyphony (default [`prepare::DEFAULT_POLYPHONY`]; an
    /// organ's is its engine's own), in every part of a layered preset. To match a render of the original,
    /// use its own setting.
    pub fn set_polyphony(&mut self, voices: usize) -> &mut Self {
        self.voices.set_polyphony(voices.max(1));
        self
    }

    /// Sets the threads that render voices or pipes, in every part of a
    /// layered preset (0: one per available core, the default but for an
    /// organ's offline render, which takes one).
    pub fn set_threads(&mut self, threads: usize) -> &mut Self {
        self.voices.set_threads(threads);
        self
    }

    pub fn sample_rate(&self) -> u32 {
        self.voices.sample_rate()
    }

    /// MIDI keys with prepared voices (the first part's, for a layered preset;
    /// so are the reports below) or, on an organ, with pipes.
    pub fn keys(&self) -> &[u8] {
        self.voices.keys()
    }

    /// What the reverb plays.
    pub fn reverb(&self) -> &Reverb {
        self.voices.reverb()
    }

    /// Stand-ins used for the soundboard impulses, or why there are none.
    pub fn soundboard_notes(&self) -> &[String] {
        self.voices.prepared().map_or(&[], |prepared| &prepared.notes)
    }

    /// Why the sympathetic-string / soundboard network is missing, if it is.
    pub fn harp_error(&self) -> Option<&prepare::Error> {
        self.voices.prepared()?.harp.as_ref().err()
    }

    /// Keys that could not be prepared, with the reason.
    pub fn skipped(&self) -> &[(u8, prepare::Error)] {
        self.voices.prepared().map_or(&[], |prepared| &prepared.skipped)
    }

    /// Renders a MIDI file offline, to its end and `tail` seconds more. An
    /// organ plays each channel on its keyboard (the pedalboard first); the
    /// other instruments merge the channels. Without a `tail` each kind
    /// takes its own: an organ 3 seconds, the others ring out as
    /// [`Score::from_midi`] says.
    pub fn render_file(&self, file: &MidiFile, tail: Option<f64>) -> Audio {
        self.voices.render_file(file, tail)
    }

    /// Renders `score` offline, including its release tail. Deterministic:
    /// the same score gives the same samples.
    pub fn render(&self, score: &Score) -> Audio {
        self.voices.render(score, None).0
    }

    /// `Instrument::render` with the engine's soundboard-stage energies
    /// (`engine::StageEnergy`) of part `part` of a layered preset (each
    /// part is its own engine), for comparison with the trial.
    pub fn render_with_part_stages(&self, score: &Score, part: usize) -> (Audio, engine::StageEnergy) {
        let (audio, stages) = self.voices.render(score, Some(part));
        (audio, stages.unwrap_or_default())
    }

    /// Runs `score` through the live path (blocks of [`LIVE_BLOCK`] and
    /// the event feed) without an audio device, timing each block against its
    /// real-time budget (the first part's, for a layered preset).
    pub fn timing(&self, score: &Score) -> Timing {
        self.voices.timing(score)
    }

    /// The player as a stream the caller renders block by block (a plugin's
    /// audio callback): [`Controls`] take notes and pedals at frame offsets
    /// into the next block, [`Renderer::render`] renders it. Both can stay on
    /// one thread, or the controls can be used from another.
    pub fn stream(&self) -> (Controls, Renderer) {
        let (parts, engines) = self.voices.stream().into_iter().unzip();
        let controls = Controls::new(parts);
        let mut renderer = Renderer::new(self.sample_rate(), engines);
        // A stream's first block is its slowest by far, as it touches its memory for
        // the first time: that happens here, not on the audio thread.
        let (mut l, mut r) = (vec![0.; LIVE_BLOCK], vec![0.; LIVE_BLOCK]);
        for _ in 0..WARM_UP_BLOCKS {
            renderer.render(&mut l, &mut r);
        }
        (controls, renderer)
    }
}
