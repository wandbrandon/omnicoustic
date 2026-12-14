//! The tremulants: four LFOs whose channels modulate the wind of the
//! pipes that read them. The wave's shape is set from its parameters.
//!
//! Each LFO runs a phase φ at its rate. The phase is warped piecewise so
//! that the crest moves with the skew (φ = s maps to ½), and the wave
//! goes from `low` at 0 to `high` at ½ and back: flat dwells of half-width
//! q at both extremes when the shape is below 1, a raised cosine between,
//! straightened with sine knees when the shape is above 1. The levels
//! latch at the extremes (the high level at the wrap, the low one at the
//! crest), so a change never steps. A 700 Hz one-pole smooths it, and the
//! channel carries the filtered value negated. Whenever any LFO completes
//! a period, all four draw a new amplitude (±r_A) and rate (±r_f/2) from
//! their own xorshift128, the rate gliding there over 100 samples.

use std::f64::consts::FRAC_PI_2;

use dsp::rng::Xorshift128;
use dsp::signal::one_pole::OnePole;
use dsp::signal::ramp::Linear;
use library::{Boundary, Curve};

/// The tremulants.
pub const TREMULANTS: usize = 4;

/// The commanded wave: dwell, knee, skew, low and high level, phase offset.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WaveParams {
    pub dwell: f32,
    pub knee: f32,
    pub skew: f32,
    pub low: f32,
    pub high: f32,
    pub phase: f32,
}

/// One LFO (a 0xc4-byte `LfoState`).
#[derive(Debug, Clone, PartialEq)]
pub struct Lfo {
    pub amplitude: f32,
    pub amplitude_jitter: f32,
    pub rate_jitter: f32,
    /// As commanded, randomised, in use, and next.
    pub commanded: WaveParams,
    pub randomised: WaveParams,
    pub current: WaveParams,
    pub next: WaveParams,
    /// Dwell half-width q, knee β, 1/(β + 1), the knee's slope.
    pub dwell_width: f32,
    pub knee: f32,
    pub knee_gain: f32,
    pub slope: f32,
    /// The levels in use.
    pub low: f32,
    pub high: f32,
    /// The crest s and the warp slopes 0.5/s, 0.5/(1 − s).
    pub crest: f32,
    pub rise: f32,
    pub fall: f32,
    /// The phase offset θ.
    pub offset: f32,
    pub periods: u32,
    /// The warped phase of the previous sample.
    pub previous: f32,
    /// Recompute the shape and latch both levels at the next sample.
    pub force: bool,
    /// The 700 Hz one-pole.
    pub filter: OnePole,
    pub random: Xorshift128,
}

impl Default for Lfo {
    /// The state a new LFO starts from.
    fn default() -> Self {
        let unit_high = WaveParams { high: 1.0, ..WaveParams::default() };
        Lfo {
            amplitude: 0.0,
            amplitude_jitter: 0.0,
            rate_jitter: 0.0,
            commanded: unit_high,
            randomised: unit_high,
            current: unit_high,
            next: unit_high,
            dwell_width: 0.0,
            knee: 0.0,
            knee_gain: 0.0,
            slope: 0.0,
            low: 0.0,
            high: 0.0,
            crest: 0.0,
            rise: 0.0,
            fall: 0.0,
            offset: 0.0,
            periods: 0,
            previous: 0.0,
            force: true,
            filter: OnePole::default(),
            random: Xorshift128::default(),
        }
    }
}

impl Lfo {
    /// The wave's shape from `p`: the
    /// dwell and knee when they or the force flag changed, the crest and
    /// offset when they did; then `p` is in use.
    pub fn update_shape(&mut self, p: WaveParams) {
        let c = self.current;
        if p.dwell != c.dwell || p.knee != c.knee || self.force {
            let dwell = p.dwell.min(1.0).max(0.0);
            let rest = 1.0 - dwell;
            let limit = rest - 1e-6;
            let knee = p.knee.min(limit).max(0.0);
            let room = rest - knee;
            let q = dwell * 0.25;
            self.dwell_width = q;
            if (room as f64) > 1e-6 {
                let beta = (((knee / room) as f64) * FRAC_PI_2) as f32;
                self.knee = beta;
                self.knee_gain = 1.0 / (beta + 1.0);
                let span = (0.25 - q).max(1e-6);
                self.slope = (((beta as f64) + FRAC_PI_2) / (span as f64)) as f32;
            } else {
                self.knee = 0.0;
                self.knee_gain = 0.0;
                self.slope = 0.0;
            }
        }
        if p.skew != c.skew || p.phase != c.phase || self.force {
            let q = self.dwell_width;
            let mut f = p.phase - q;
            while f < 0.0 {
                f += 1.0;
            }
            while f > 1.0 {
                f -= 1.0;
            }
            let s = p.skew.mul_add(0.5, 0.5);
            self.crest = s;
            self.rise = 0.5 / s;
            self.fall = 0.5 / (1.0 - s);
            // `b.ls`: a NaN takes the upper branch.
            let warped = if !(f <= 0.5) { ((1.0 - s) * (f - 0.5)).mul_add(2.0, s) } else { (s * f) + (s * f) };
            self.offset = q + warped;
        }
        self.current = p;
    }

    /// Whether the LFO moves at all.
    fn is_active(&self) -> bool {
        self.high != 0.0 || self.low != 0.0 || self.commanded.high != 0.0
    }

    /// One sample at phase `phase`: the wave, filtered and negated.
    fn sample(&mut self, phase: f32) -> f32 {
        let x = (phase + self.offset) - self.dwell_width;
        let x = (x - x.trunc()).copysign(x);
        let x = if !(x < self.crest) { (x - self.crest).mul_add(self.fall, 0.5) } else { x * self.rise };
        let mut y = self.dwell_width + x;
        if !(y < 1.0) {
            y += -1.0;
        }
        let crest = self.previous <= 0.5 && y > 0.5;
        let wrap = self.previous >= 0.5 && y < 0.5;
        self.previous = y;
        if self.force || wrap {
            self.periods = self.periods.wrapping_add(1);
            let next = self.next;
            self.update_shape(next);
            self.high = self.current.high;
            if self.force || crest {
                self.low = self.current.low;
            }
            self.force = false;
        } else if crest {
            self.low = self.current.low;
        }
        let d = if y > 0.5 { 1.0 - y } else { y };
        let q = self.dwell_width;
        let v = if d <= q {
            self.low
        } else if (0.5 - q as f64) <= d as f64 {
            self.high
        } else {
            let beta = self.knee;
            let mut u = (((d as f64) - 0.25) * (self.slope as f64)) as f32;
            if beta < u {
                u = beta + (u - beta).sin();
            } else if u < -beta {
                u = (beta + u).sin() - beta;
            }
            ((u * self.knee_gain + 1.0) * 0.5).mul_add(self.high - self.low, self.low)
        };
        -self.filter.tick(v)
    }
}

/// The four LFOs and their output.
#[derive(Debug, Clone, PartialEq)]
pub struct TremulantGenerator {
    pub lfos: Vec<Lfo>,
    /// Per LFO: the phase φ ∈ [0, 1).
    pub phases: Vec<f32>,
    /// Per LFO: the rate in Hz, gliding to its randomised target.
    pub rates: Vec<Linear>,
    /// The rates as the preset sets them, Hz.
    pub nominal_rates: Vec<f32>,
    pub sample_period: f32,
    /// The output: four channels of `frames`, channel after channel.
    pub output: Vec<f32>,
    pub frames: usize,
}

/// How a preset's tremulant reads: rate (Hz), amplitude, skew, shape.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TremulantSettings {
    pub rate_hz: f32,
    pub amplitude: f32,
    pub skew: f32,
    pub shape: f32,
    pub on: bool,
}

/// Samples over which a randomised rate glides.
const RATE_GLIDE: f32 = 100.0;

impl TremulantGenerator {
    /// Prepares the generator, followed by its first applied data
    /// (randomize with a jump). `seeds` gives the four
    /// `rand()` values, LFO 0 first.
    pub fn new(
        settings: &[TremulantSettings; TREMULANTS],
        amplitude_jitter: f32,
        rate_jitter: f32,
        sample_rate: f32,
        frames: usize,
        seeds: [u32; TREMULANTS],
    ) -> Self {
        let skew_line = line(-1.0, -0.8, 1.0, 0.8);
        let shape_line = line(0.0, 0.3, 2.0, 1.7);
        let filter = OnePole::lowpass((700.0f32 / (sample_rate * 0.5)) as f64);
        let mut lfos = Vec::with_capacity(TREMULANTS);
        for (i, s) in settings.iter().enumerate() {
            let mut lfo = Lfo::default();
            if (s.amplitude as f64) > 0.001 {
                lfo.amplitude = s.amplitude;
            }
            let skew = skew_line.at_divided(s.skew, Boundary::Clamp);
            let shape = shape_line.at_divided(s.shape, Boundary::Clamp);
            let (dwell, knee) = if shape < 1.0 {
                (1.0 - shape, 0.0)
            } else if shape <= 2.0 {
                (0.0, shape - 1.0)
            } else {
                (0.0, 0.0)
            };
            let skew = ((skew as f64) / 1.1) as f32;
            let (low, high) = if s.on { (-lfo.amplitude, lfo.amplitude) } else { (0.0, 0.0) };
            let p = WaveParams { dwell, knee, skew, low, high, phase: 0.0 };
            lfo.commanded = p;
            lfo.randomised = p;
            lfo.amplitude_jitter = amplitude_jitter;
            lfo.rate_jitter = rate_jitter;
            lfo.random = Xorshift128::seeded(seeds[i]);
            lfo.filter = filter;
            lfos.push(lfo);
        }
        let mut generator = TremulantGenerator {
            lfos,
            phases: vec![0.0; TREMULANTS],
            rates: vec![Linear::default(); TREMULANTS],
            nominal_rates: settings.iter().map(|s| s.rate_hz).collect(),
            sample_period: 1.0 / sample_rate,
            output: vec![0.0; TREMULANTS * frames],
            frames,
        };
        generator.randomize(true);
        generator
    }

    /// Every LFO draws a new amplitude and rate; `jump` sets the rate at once.
    pub fn randomize(&mut self, jump: bool) {
        let frames = if jump { 0.0 } else { RATE_GLIDE };
        for (i, lfo) in self.lfos.iter_mut().enumerate() {
            let w1 = lfo.random.draw();
            let w2 = lfo.random.draw();
            let w3 = lfo.random.draw();
            let scale = |w: u32| (w as f32 * -2.3283064e-10).mul_add(lfo.amplitude_jitter, 1.0);
            lfo.randomised.low = scale(w1) * lfo.commanded.low;
            lfo.randomised.high = scale(w2) * lfo.commanded.high;
            let rate = self.nominal_rates[i] * (w3 as f32 * 2.3283064e-10 - 0.5).mul_add(lfo.rate_jitter, 1.0);
            self.rates[i].set_frames(rate, frames);
            lfo.next = lfo.randomised;
            if lfo.force {
                let q = lfo.randomised;
                lfo.update_shape(q);
                lfo.low = lfo.current.low;
                lfo.high = lfo.current.high;
            }
        }
    }

    /// A tremulant switched (source 0).
    pub fn set_on(&mut self, index: usize, on: bool) {
        let Some(lfo) = self.lfos.get_mut(index) else { return };
        let a = lfo.amplitude;
        let (low, high) = if on { (-a, a) } else { (0.0, 0.0) };
        lfo.commanded.low = low;
        lfo.commanded.high = high;
        lfo.next = lfo.commanded;
        if lfo.force {
            let p = lfo.commanded;
            lfo.update_shape(p);
            lfo.low = lfo.current.low;
            lfo.high = lfo.current.high;
        }
    }

    /// One block of the four channels.
    pub fn render(&mut self) {
        let frames = self.frames;
        if !self.lfos.iter().any(Lfo::is_active) {
            self.output.fill(0.0);
            return;
        }
        for i in 0..TREMULANTS {
            let channel = &mut self.output[i * frames..(i + 1) * frames];
            if !self.lfos[i].is_active() {
                channel.fill(0.0);
                continue;
            }
            let mut phase = self.phases[i];
            for out in channel.iter_mut() {
                *out = self.lfos[i].sample(phase);
                phase = self.sample_period.mul_add(self.rates[i].next(), phase);
            }
            self.phases[i] = phase;
        }
        for i in 0..TREMULANTS {
            if !(self.phases[i] < 1.0) {
                self.randomize(false);
                self.phases[i] -= self.phases[i] as i32 as f32;
            }
        }
    }

    /// Channel `index` of the last block.
    pub fn channel(&self, index: usize) -> &[f32] {
        &self.output[index * self.frames..(index + 1) * self.frames]
    }
}

/// The two-point curve through (x0, y0) and (x1, y1).
fn line(x0: f32, y0: f32, x1: f32, y1: f32) -> Curve {
    Curve { knots: vec![x0, x1], values: vec![y0, y1] }
}
