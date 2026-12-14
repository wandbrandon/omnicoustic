//! The action noises and the ambient noise (research/organ/notes/
//! reed-wind-map.md part N, reverb-noise.md for the port and its proofs).
//!
//! Nothing here plays a sample. A noise voice is white noise through a
//! filter bank, times a click envelope: one to four clicks, each an
//! exponential decay ρⁿ whose onset is a smoothstep over L samples, plus an
//! optional smoothstep fade to silence:
//!
//!   e\[t\] = Σₖ Aₖ\[t\]·s((t − nₖ)/L),   Aₖ\[t\] = cₖ·ρ^(t+1),   s(u) = u²(3 − 2u)
//!
//! with cₖ chosen so that the envelope reaches the click's peak aₖ exactly
//! at the end of its onset (t = nₖ + L).
//!
//! * **Parameters** are drawn once, when the organ is prepared, from the
//!   ranges of the organ's three noise models (key, stop, coupler) by one
//!   xorshift128 per model, shared in order by every voice of its kind.
//!   Each voice then takes one libc `rand()` value as the seed of its noise
//!   samples, after every pipe's draws: the ambient noise's two, then the
//!   keys' (keyboard by keyboard, key by key, the press voices then the
//!   release voices), then the stops' and the couplers'.
//! * **Levels.** A voice's level is the model's level plus the preset's
//!   Noise Volume, plus its curve at the key, plus the bank's gain, plus the
//!   click's own gain (dB); its filter's sections add theirs.
//! * **Triggers.** A key's sounding state (after the couplers) plays its
//!   press voices when it turns on and its release voices when it turns off;
//!   a stop's switch or a coupler's plays the same sound both ways. Each
//!   starts at the event's sample offset in the block.
//! * **Mix.** Each group (key, stop, coupler) renders into one stereo
//!   block, which goes into the noise lines of every output channel at the
//!   noise division's delay, onto the dry bus at its dry gain and onto the
//!   send bus at its send gain ([`NoiseLines`], from the placement); the
//!   division buses read the lines into division 2 after their EQ.

use dsp::rng::{Xorshift128, lcg_state};
use library::Boundary;
use library::instrument::organ::{NoiseModel, NoiseVoice as VoiceRanges, RangedBand};
use library::preset::organ::OrganPreset;
use library::{EqBand, instrument::organ::Organ};

use crate::delay_line::DelayLine;
use crate::filter_bank::{FilterBank, FilterChannel, SectionSpec, kind_from_code};
use effects::eq::BandKind;

use super::division::delay_line;
use super::keyboard::Console;
use super::placement::{AmbientSource, NoiseTap, Placement};
use super::setup::{COMPASS, KEYBOARDS, SLOTS};
use crate::libc_rand::CRand;

/// The key the stop and coupler noises are drawn for.
const SWITCH_KEY: u32 = 60;
/// An envelope below this, after its last onset, has ended.
const SILENT: f64 = 1.0e-5;

/// Why the noises cannot be set up.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum NoiseError {
    /// A range the data gives as neither one value nor a pair.
    #[error("a noise parameter has {0} values (1, or 2 for a range)")]
    Range(usize),
    #[error("a noise end fade has {0} values (0 or 1)")]
    EndFade(usize),
}

/// A draw as a fraction: w·2⁻³², rounded once (ucvtf with 32 fraction bits).
fn unit(word: u32) -> f32 {
    (f64::from(word) * (1.0 / 4_294_967_296.0)) as f32
}

/// A parameter from its range: the value, or the pair's low end plus a
/// uniform share of its span (no draw when the ends are equal).
fn pick(range: &[f32], rng: &mut Xorshift128) -> Result<f32, NoiseError> {
    match *range {
        [value] => Ok(value),
        [low, high] if low == high => Ok(low),
        [low, high] => Ok(unit(rng.draw()).mul_add(high - low, low)),
        _ => Err(NoiseError::Range(range.len())),
    }
}

/// The click envelope.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClickEnvelope {
    /// Each click's onset nₖ, samples.
    pub onsets: Vec<u32>,
    /// Each click's peak aₖ.
    pub peaks: Vec<f32>,
    /// Each click's initial amplitude cₖ.
    pub initial: Vec<f32>,
    /// The per-sample decay ρ.
    pub decay: f32,
    /// The onset (and end fade) length L, samples.
    pub fade: u32,
    /// Where the end fade starts, samples (0: none).
    pub end_fade: u32,
    /// The clicks' running amplitudes Aₖ.
    pub amplitudes: Vec<f32>,
    /// The sample counter t.
    pub time: u32,
    /// The last value.
    pub value: f32,
}

/// Each further click's onset after the one before, s: base plus a
/// uniform 0..20 ms (the step's float differs in its last bit for the
/// first).
const CLICK_GAPS: [(f32, f32); 3] = [(0.07, 0.020_000_003), (0.04, 0.02), (0.01, 0.02)];

impl ClickEnvelope {
    /// The envelope of one voice at `level` dB, drawn from `ranges`.
    pub fn configure(
        level: f32,
        sample_rate: f32,
        ranges: &VoiceRanges,
        rng: &mut Xorshift128,
    ) -> Result<Self, NoiseError> {
        let fs = sample_rate;
        let mut env = ClickEnvelope::default();
        env.resize(1);
        // fcvtzu: truncated, unsigned.
        env.onsets[0] = (fs * pick(&ranges.onset_s, rng)?) as u32;
        env.fade = (fs * pick(&ranges.fade_s, rng)?) as u32;
        env.decay = (-1.0 / (fs * pick(&ranges.decay_s, rng)?)).exp();
        env.peaks[0] = 10f32.powf((level + pick(&ranges.click_db, rng)?) / 20.0);
        if !ranges.extra_click_db.is_empty() {
            let u = unit(rng.draw());
            let clicks = if u > 0.8 {
                4
            } else if u > 0.6 {
                3
            } else if u > 0.4 {
                2
            } else {
                1
            };
            env.resize(clicks);
            for (k, &(base, spread)) in CLICK_GAPS.iter().enumerate().take(clicks - 1) {
                let u = unit(rng.draw());
                let previous = env.onsets[k] as f32;
                env.onsets[k + 1] = fs.mul_add(u.mul_add(spread, base), previous) as u32;
                let gain = 10f32.powf(pick(&ranges.extra_click_db, rng)? / 20.0);
                env.peaks[k + 1] = env.peaks[0] * gain;
            }
        }
        env.end_fade = match *ranges.end_fade_s {
            [] => 0,
            [start] => (fs * start) as u32,
            _ => return Err(NoiseError::EndFade(ranges.end_fade_s.len())),
        };
        env.normalise();
        Ok(env)
    }

    fn resize(&mut self, clicks: usize) {
        self.onsets.resize(clicks, 0);
        self.peaks.resize(clicks, 0.0);
        self.initial.resize(clicks, 0.0);
        self.amplitudes.resize(clicks, 0.0);
    }

    /// The initial amplitudes, click by click: each the share of its peak
    /// the earlier clicks leave at the end of its onset, carried back to
    /// t = 0 (in double).
    fn normalise(&mut self) {
        let rho = f64::from(self.decay);
        let span = |onset: u32, fade: u32| f64::from(onset.wrapping_add(fade));
        self.initial[0] = (f64::from(self.peaks[0]) / rho.powf(span(self.onsets[0], self.fade))) as f32;
        for k in 1..self.initial.len() {
            self.initial[k] = 0.0;
        }
        for k in 1..self.initial.len() {
            self.reset();
            let end = self.onsets[k].wrapping_add(self.fade);
            let (reached, exponent) = if end == 0 {
                (0.0, 0.0)
            } else {
                loop {
                    self.next();
                    if self.time >= end {
                        break;
                    }
                }
                (self.value, f64::from(end))
            };
            self.initial[k] = (f64::from(self.peaks[k] - reached) / rho.powf(exponent)) as f32;
        }
        self.reset();
    }

    /// Back to the start: t = 0, the last value 1, the amplitudes at their
    /// initial values.
    pub fn reset(&mut self) {
        self.time = 0;
        self.value = 1.0;
        self.amplitudes.copy_from_slice(&self.initial);
    }

    /// The next sample of the envelope.
    pub fn next(&mut self) -> f32 {
        let t = self.time;
        let fade = self.fade as i32 as f32;
        let mut acc = 0.0f32;
        for (amplitude, &onset) in self.amplitudes.iter_mut().zip(&self.onsets) {
            *amplitude *= self.decay;
            if t >= onset.wrapping_add(self.fade) {
                acc += *amplitude;
            } else if t > onset {
                let u = (t as i32 as f32 - onset as i32 as f32) / fade;
                let s = (u * u) * u.mul_add(-2.0, 3.0);
                acc = amplitude.mul_add(s, acc);
            }
        }
        if self.end_fade != 0 {
            let end = self.end_fade.wrapping_add(self.fade);
            if t > self.end_fade && t < end {
                let u = (t as i32 as f32 - self.end_fade as i32 as f32) / fade;
                acc *= 1.0 - (u * u) * u.mul_add(-2.0, 3.0);
            } else if t >= end {
                acc = 0.0;
            }
        }
        self.value = acc;
        self.time = t.wrapping_add(1);
        acc
    }

    /// Still sounding: before the end of the last onset, or above 1e-5.
    pub fn sounding(&self) -> bool {
        let last = self.onsets.last().copied().unwrap_or(0);
        self.time <= last.wrapping_add(self.fade) || f64::from(self.value) > SILENT
    }
}

/// One noise voice.
#[derive(Debug, Clone, PartialEq)]
pub struct NoiseVoice {
    /// Its equaliser, one channel.
    pub filter: FilterBank,
    /// The noise samples' generator.
    pub noise: Xorshift128,
    pub envelope: ClickEnvelope,
    /// One block of filtered noise.
    pub block: Vec<f32>,
}

/// A ranged section's frequency, gain and Q, drawn in that order.
fn draw_band(band: &RangedBand, rng: &mut Xorshift128) -> Result<(f32, f32, f32), NoiseError> {
    Ok((pick(&band.frequency_hz, rng)?, pick(&band.gain_db, rng)?, pick(&band.q, rng)?))
}

impl NoiseVoice {
    /// The voice at `level` dB from `ranges`, its samples seeded by the
    /// `rand()` value `seed`.
    pub fn configure(
        level: f32,
        sample_rate: f32,
        ranges: &VoiceRanges,
        frames: usize,
        rng: &mut Xorshift128,
        seed: u32,
    ) -> Result<Self, NoiseError> {
        let mut spec = Vec::new();
        let mut section = |kind: BandKind, (frequency, gain_db, q): (f32, f32, f32), always: bool| {
            if always || gain_db != 0.0 {
                spec.push(SectionSpec { kind, frequency, gain_db, q });
            }
        };
        for band in &ranges.peaks {
            section(BandKind::Peak, draw_band(band, rng)?, false);
        }
        section(BandKind::LowShelf, draw_band(&ranges.low_shelf, rng)?, false);
        section(BandKind::HighShelf, draw_band(&ranges.high_shelf, rng)?, false);
        section(BandKind::LowPass, draw_band(&ranges.low_pass, rng)?, true);
        let filter = FilterBank {
            sample_rate,
            channel_count: 1,
            channels: vec![FilterChannel::configured(sample_rate, 1.0, &spec)],
            vectorized: true,
        };
        let envelope = ClickEnvelope::configure(level, sample_rate, ranges, rng)?;
        Ok(NoiseVoice { filter, noise: Xorshift128(lcg_state(seed)), envelope, block: vec![0.0; frames] })
    }

    /// One block into `out` from sample `start` on: the noise (drawn for
    /// the whole block), filtered, times the envelope, added in (fused).
    pub fn render(&mut self, out: &mut [f32], start: usize) {
        for x in &mut self.block[..out.len()] {
            *x = unit(self.noise.draw()) - 0.5;
        }
        self.filter.process(0, &mut self.block, true);
        for (y, &x) in out.iter_mut().zip(&self.block).skip(start) {
            *y = x.mul_add(self.envelope.next(), *y);
        }
    }
}

/// Whether a synthesis is playing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Synth {
    #[default]
    Idle,
    /// Playing; `start` is where it starts in the current block (0 once a
    /// block has rendered).
    Playing { start: u32 },
}

/// The voices one event plays: a key, a stop or a coupler.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NoiseSynthesis {
    pub voices: Vec<NoiseVoice>,
    pub state: Synth,
}

/// What a synthesis is built from: the noise model's press or release
/// voices for a key at a level, and the two random sequences their
/// parameters and seeds are drawn from.
struct Trigger<'a> {
    model: &'a NoiseModel,
    /// The model's level with the preset's Noise Volume added.
    level_db: f32,
    press: bool,
    key: u32,
    sample_rate: f32,
    frames: usize,
    rng: &'a mut Xorshift128,
    rand: &'a mut CRand,
}

impl NoiseSynthesis {
    pub fn is_playing(&self) -> bool {
        self.state != Synth::Idle
    }

    /// The press (or release) voices of the trigger's model for its key.
    fn trigger(t: Trigger) -> Result<Self, NoiseError> {
        let Trigger { model, level_db, press, key, sample_rate, frames, rng, rand } = t;
        let bank = if press { &model.press } else { &model.release };
        let level = (level_db + model.level_per_key_db.at_divided(key as f32, Boundary::Clamp)) + bank.gain_db;
        let mut voices = Vec::with_capacity(bank.voices.len());
        for ranges in &bank.voices {
            // The voice's parameters from `rng`, then its rand() seed; the two
            // sequences are independent.
            let seed = rand.draw();
            voices.push(NoiseVoice::configure(level, sample_rate, ranges, frames, rng, seed)?);
        }
        Ok(NoiseSynthesis { voices, state: Synth::Idle })
    }

    /// Plays from `offset` in the next block.
    fn start(&mut self, offset: u32) {
        self.state = Synth::Playing { start: offset };
    }

    /// Silent and back to the start.
    fn stop(&mut self) {
        self.state = Synth::Idle;
        for v in &mut self.voices {
            v.envelope.reset();
        }
    }

    /// One block: voice j into channel j (`mono`: every voice into
    /// channel 0) while any voice sounds; otherwise it stops.
    fn render(&mut self, out: &mut [Vec<f32>; 2], mono: bool) {
        let Synth::Playing { start } = self.state else { return };
        if !self.voices.iter().any(|v| v.envelope.sounding()) {
            self.stop();
            return;
        }
        let start = start as usize;
        if mono {
            for v in &mut self.voices {
                v.render(&mut out[0], start);
            }
        } else {
            for (v, channel) in self.voices.iter_mut().zip(out.iter_mut()) {
                v.render(channel, start);
            }
        }
        self.state = Synth::Playing { start: 0 };
    }
}

/// A key's noises (press and release).
#[derive(Debug, Clone, PartialEq)]
pub struct KeyNoise {
    pub press: NoiseSynthesis,
    pub release: NoiseSynthesis,
}

/// A stop's or a coupler's noise (switch on and off).
#[derive(Debug, Clone, PartialEq)]
pub struct SwitchNoise {
    pub synthesis: NoiseSynthesis,
    /// The state asked for, and the state at the last render.
    pub requested: bool,
    pub rendered: bool,
}

impl SwitchNoise {
    /// The switch moved: the sound restarts unless the switch is back
    /// where it was at the last render.
    fn switch(&mut self, on: bool, offset: u32) {
        self.synthesis.stop();
        self.requested = on;
        if self.requested != self.rendered {
            self.synthesis.start(offset);
        }
    }

    fn render(&mut self, out: &mut [Vec<f32>; 2]) {
        self.rendered = self.requested;
        self.synthesis.render(out, true);
    }
}

/// The free-running ambient noise: per channel uniform noise in [0, 1), not
/// centred, through the
/// organ's ambient equaliser.
#[derive(Debug, Clone, PartialEq)]
pub struct AmbientNoise {
    pub noise: Vec<Xorshift128>,
    pub filter: FilterBank,
}

impl AmbientNoise {
    fn new(eq: &[EqBand], channels: usize, sample_rate: f32, rand: &mut CRand) -> Self {
        let noise = (0..channels).map(|_| Xorshift128(lcg_state(rand.draw()))).collect();
        let spec: Vec<SectionSpec> = eq
            .iter()
            .map(|b| SectionSpec {
                kind: kind_from_code(b.kind as u32).unwrap_or_default(),
                frequency: b.frequency,
                gain_db: b.gain_db,
                q: b.q,
            })
            .collect();
        let filter = FilterBank {
            sample_rate,
            channel_count: channels as u32,
            channels: (0..channels).map(|_| FilterChannel::configured(sample_rate, 1.0, &spec)).collect(),
            vectorized: true,
        };
        AmbientNoise { noise, filter }
    }

    fn render(&mut self, out: &mut [Vec<f32>; 2]) {
        for (c, (rng, x)) in self.noise.iter_mut().zip(out.iter_mut()).enumerate() {
            for v in x.iter_mut() {
                *v = unit(rng.draw());
            }
            self.filter.process(c, x, true);
        }
    }
}

/// The lines the noises are mixed into, one per output channel on each
/// bus, read into the reference division after its EQ.
#[derive(Debug, Clone, PartialEq)]
pub struct NoiseLines {
    pub taps: Vec<NoiseTap>,
    pub ambient: Vec<AmbientSource>,
    pub ambient_on: bool,
    pub dry: Vec<DelayLine>,
    pub send: Vec<DelayLine>,
    /// Something was added this block.
    pub active: bool,
}

impl NoiseLines {
    /// The lines for the placement's noise taps and ambient sources.
    pub fn new(placement: &Placement, block: usize) -> Self {
        let channels = placement.noise_taps.len();
        let lines: Vec<DelayLine> = (0..channels)
            .map(|c| {
                let tap = placement.noise_taps[c].delay as i64 as u32;
                let ambient = placement.ambient.iter().filter_map(|s| s.delays.get(c)).copied().max().unwrap_or(0);
                delay_line(block as u32, tap.max(ambient))
            })
            .collect();
        NoiseLines {
            taps: placement.noise_taps.clone(),
            ambient: placement.ambient.clone(),
            ambient_on: placement.ambient_on,
            dry: lines.clone(),
            send: lines,
            active: false,
        }
    }

    /// One group's block onto every line: channel 0, then channel 1 unless
    /// `mono`, at the tap's delay and gains.
    fn mix(&mut self, block: &[Vec<f32>; 2], mono: bool) {
        let used = if mono { 1 } else { 2 };
        for (i, tap) in self.taps.iter().enumerate() {
            // The delay is kept as a float and truncated (fcvtzs).
            let delay = tap.delay as i64 as u32;
            for x in &block[..used] {
                self.dry[i].add(tap.dry, x, delay);
            }
            for x in &block[..used] {
                self.send[i].add(tap.send, x, delay);
            }
        }
        self.active = true;
    }

    /// The ambient block: source c's channel at its level and its delay to
    /// each listener.
    fn mix_ambient(&mut self, block: &[Vec<f32>; 2]) {
        for i in 0..self.dry.len() {
            for (c, source) in self.ambient.iter().enumerate().take(2) {
                let gain = source.level as f32;
                let delay = source.delays.get(i).copied().unwrap_or(0);
                self.dry[i].add(gain, &block[c], delay);
                self.send[i].add(gain, &block[c], delay);
            }
        }
        self.active = true;
    }

    /// Every line ran empty.
    pub fn is_empty(&self) -> bool {
        self.dry.iter().chain(&self.send).all(|l| l.silent.iter().all(|&s| s == 0x000f))
    }
}

/// Every noise of the organ (`NoiseGeneratorsManager::Data`).
#[derive(Debug, Clone, PartialEq)]
pub struct NoiseGenerators {
    /// `key[keyboard][key index]`.
    pub key: Vec<Vec<KeyNoise>>,
    /// `stop[keyboard][slot]`.
    pub stop: Vec<Vec<SwitchNoise>>,
    pub coupler: Vec<SwitchNoise>,
    pub ambient: AmbientNoise,
    /// The generators playing, in the order they started.
    key_active: Vec<(usize, usize)>,
    stop_active: Vec<(usize, usize)>,
    coupler_active: Vec<usize>,
    /// What the triggers last saw of each key's sounding state (a stop's or
    /// coupler's switch is its [`SwitchNoise::requested`]).
    key_state: Vec<Vec<bool>>,
    /// Per keyboard, per slot: it holds a stop.
    filled: Vec<Vec<bool>>,
    /// The group's block.
    buffer: [Vec<f32>; 2],
}

/// The `rand()` draws the noises' prepare makes: two for the ambient
/// noise and one per voice.
pub fn rand_draws(organ: &Organ, preset: &OrganPreset) -> u64 {
    let n = &organ.noises;
    let keys: usize = COMPASS.iter().map(|&(low, high)| (high - low + 1) as usize).sum();
    let per_key = n.key.press.voices.len() + n.key.release.voices.len();
    let slots: usize = SLOTS.iter().sum();
    (2 + keys * per_key + slots * n.stop.press.voices.len() + preset.couplers.len() * n.coupler.press.voices.len())
        as u64
}

impl NoiseGenerators {
    /// Prepares every noise, drawing its `rand()` seeds from
    /// `rand` (placed after the pipes' draws).
    pub fn new(
        organ: &Organ,
        preset: &OrganPreset,
        console: &Console,
        sample_rate: f32,
        block: usize,
        rand: &mut CRand,
    ) -> Result<Self, NoiseError> {
        let noises = &organ.noises;
        let volume = preset.noise_volume_db;
        let ambient = AmbientNoise::new(&noises.ambient.eq, 2, sample_rate, rand);
        let mut rng = Xorshift128(lcg_state(noises.key.seed));
        let level = volume + noises.key.level_db;
        let mut key = Vec::with_capacity(KEYBOARDS);
        for &(low, high) in &COMPASS {
            let mut row = Vec::new();
            for k in low..=high {
                let mut make = |press| {
                    NoiseSynthesis::trigger(Trigger {
                        model: &noises.key,
                        level_db: level,
                        press,
                        key: k,
                        sample_rate,
                        frames: block,
                        rng: &mut rng,
                        rand: &mut *rand,
                    })
                };
                let press = make(true)?;
                let release = make(false)?;
                row.push(KeyNoise { press, release });
            }
            key.push(row);
        }
        let mut switches = |model: &NoiseModel, count: usize, on: &dyn Fn(usize) -> bool| {
            let mut rng = Xorshift128(lcg_state(model.seed));
            let level = volume + model.level_db;
            (0..count)
                .map(|i| {
                    let synthesis = NoiseSynthesis::trigger(Trigger {
                        model,
                        level_db: level,
                        press: true,
                        key: SWITCH_KEY,
                        sample_rate,
                        frames: block,
                        rng: &mut rng,
                        rand: &mut *rand,
                    })?;
                    Ok(SwitchNoise { synthesis, requested: on(i), rendered: on(i) })
                })
                .collect::<Result<Vec<_>, NoiseError>>()
        };
        let stop_on =
            |k: usize, s: usize| console.matrix.stop_on.get(k).and_then(|r| r.get(s)).copied().unwrap_or(false);
        let mut stop = Vec::with_capacity(KEYBOARDS);
        for (k, &slots) in SLOTS.iter().enumerate() {
            stop.push(switches(&noises.stop, slots, &|s| stop_on(k, s))?);
        }
        let coupler_on = |i: usize| console.keys.coupler_on.get(KEYBOARDS + i).copied().unwrap_or(false);
        let coupler = switches(&noises.coupler, preset.couplers.len(), &coupler_on)?;
        let key_state = COMPASS.iter().map(|&(low, high)| vec![false; (high - low + 1) as usize]).collect();
        let slot = |d: usize, s: usize| preset.keyboards.get(d).and_then(|k| k.slots.get(s));
        let filled = SLOTS
            .iter()
            .enumerate()
            .map(|(d, &n)| (0..n).map(|s| slot(d, s).is_some_and(|x| x.stop.is_some())).collect())
            .collect();
        Ok(NoiseGenerators {
            key,
            stop,
            coupler,
            ambient,
            key_active: Vec::new(),
            stop_active: Vec::new(),
            coupler_active: Vec::new(),
            key_state,
            filled,
            buffer: [vec![0.0; block], vec![0.0; block]],
        })
    }

    /// The three diff passes after an event (keys, stops, couplers), at the
    /// event's `offset`.
    pub fn sync(&mut self, console: &Console, offset: u32) {
        for (d, row) in self.key_state.iter_mut().enumerate() {
            for (k, state) in row.iter_mut().enumerate() {
                let on = console.keys.sounding.get(d).and_then(|r| r.get(k)).is_some_and(|o| o.on);
                if on == *state {
                    continue;
                }
                let pair = &mut self.key[d][k];
                // A key is in the playing list while either of its noises plays.
                let listed = pair.press.is_playing() || pair.release.is_playing();
                let synthesis = if on { &mut pair.press } else { &mut pair.release };
                synthesis.stop();
                synthesis.start(offset);
                if !listed {
                    self.key_active.push((d, k));
                }
                *state = on;
            }
        }
        // A switch can be in a playing list without playing (switched back
        // within the block), so the lists are searched.
        for (d, row) in self.stop.iter_mut().enumerate() {
            for (s, noise) in row.iter_mut().enumerate() {
                let on = console.matrix.stop_on.get(d).and_then(|r| r.get(s)).copied().unwrap_or(false);
                if !self.filled[d][s] || on == noise.requested {
                    continue;
                }
                noise.switch(on, offset);
                if !self.stop_active.contains(&(d, s)) {
                    self.stop_active.push((d, s));
                }
            }
        }
        for (i, noise) in self.coupler.iter_mut().enumerate() {
            let on = console.keys.coupler_on.get(KEYBOARDS + i).copied().unwrap_or(false);
            if on == noise.requested {
                continue;
            }
            noise.switch(on, offset);
            if !self.coupler_active.contains(&i) {
                self.coupler_active.push(i);
            }
        }
    }

    /// One block of every playing noise into `lines` (the ambient noise
    /// first when it is on, then the keys, the stops, the couplers).
    pub fn render(&mut self, lines: &mut NoiseLines) {
        lines.active = false;
        if lines.ambient_on {
            self.ambient.render(&mut self.buffer);
            lines.mix_ambient(&self.buffer);
        }
        if !self.key_active.is_empty() {
            self.zero();
            for &(d, k) in &self.key_active {
                let pair = &mut self.key[d][k];
                pair.press.render(&mut self.buffer, false);
                pair.release.render(&mut self.buffer, false);
            }
            lines.mix(&self.buffer, false);
        }
        if !self.stop_active.is_empty() {
            self.zero();
            for &(d, s) in &self.stop_active {
                self.stop[d][s].render(&mut self.buffer);
            }
            lines.mix(&self.buffer, true);
        }
        if !self.coupler_active.is_empty() {
            self.zero();
            for &i in &self.coupler_active {
                self.coupler[i].render(&mut self.buffer);
            }
            lines.mix(&self.buffer, true);
        }
    }

    /// The end of a block: generators that went quiet leave
    /// the playing lists, the others keep their order.
    pub fn end_block(&mut self) {
        let key = &self.key;
        self.key_active.retain(|&(d, k)| key[d][k].press.is_playing() || key[d][k].release.is_playing());
        let stop = &self.stop;
        self.stop_active.retain(|&(d, s)| stop[d][s].synthesis.is_playing());
        let coupler = &self.coupler;
        self.coupler_active.retain(|&i| coupler[i].synthesis.is_playing());
    }

    /// Something is playing.
    pub fn playing(&self) -> bool {
        !(self.key_active.is_empty() && self.stop_active.is_empty() && self.coupler_active.is_empty())
    }

    fn zero(&mut self) {
        for b in &mut self.buffer {
            b.fill(0.0);
        }
    }
}
