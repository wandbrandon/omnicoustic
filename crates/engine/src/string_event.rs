//! The guitar's string event: a burst of shaped noise a strike can set off
//! (`prepare::percussion::StringEvent`).
//!
//! * Waveform, from the voice state: the window (start and
//!   length in seconds, two draws; the ranges and the level by the record
//!   fundamental f0 < 190 / < 320 Hz), then one period of rate/f0 samples
//!   of uniform noise, a −40 dB high shelf (Q 1) at 7 kHz (5 kHz from 190
//!   Hz), ten harmonic candidates f0·(10 + 2(u − ½))·k inside (3000, 7000)
//!   Hz ((5500, 10500) from 190 Hz, capped at Nyquist), three of them
//!   picked by a partial shuffle when more than three pass, each a peak of
//!   6u + 10 dB, the level 10^((level − 5·start/0.15)/20) and a 1 ms fade-in.
//! * Bank: 13 peaking bands at fixed frequencies (up to rate /
//!   2.1), each with 11 sine oscillators at the harmonics 1..11 of 1 / (f0 ·
//!   length) whose sum is the band's gain in dB.
//! * Process, in the voice process after the percussion channels'
//!   equalizer and gain, on samples start..=end of its count: the period
//!   loops; at each wrap the oscillators step and the bands are redesigned
//!   (state cleared); the sample goes through the bands, times the event
//!   gain, an exponential envelope (1e-4 → 1 over 0.2 s from the start,
//!   back to 1e-4 over the last 0.2 s) and 1 − a linear ramp toward the
//!   voice's damper state, into every channel of the second source.
//! * Damper: while it is armed, each damper state the voice
//!   takes is capped at (cap − 1)·envelope + 1 when that is below 0.99, and
//!   the damper engages ([`Event::damper_cap`]).
use dsp::design::eq::{BandKind, Section, design};
use dsp::math::db_to_gain;
use dsp::signal::biquad::Biquad;
use dsp::signal::ramp::{Exp, Linear};
use std::sync::Arc;

/// The bands' centre frequencies (Hz).
const BANDS: [f32; 13] =
    [3000.0, 3400.0, 3800.0, 4200.0, 4600.0, 5000.0, 5500.0, 6000.0, 7000.0, 8000.0, 9000.0, 10500.0, 12000.0];
const OSCILLATORS: usize = 11;
/// Blocks of envelope kept: past the voices' lag (512 frames) in blocks of
/// 16 or more.
const HISTORY: usize = 40;
const TWO_PI: f64 = std::f64::consts::TAU;

use dsp::rng::unit;

/// A sine oscillator `{−1, 2cos ω, y[n−1], y[n]}`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Oscillator([f32; 4]);

impl Oscillator {
    /// amplitude·sin(φ + nω) from n = 0, given (sin ω, cos ω).
    fn new(amp: f32, phase: f32, (sw, cw): (f32, f32)) -> Self {
        let (sp, cp) = phase.sin_cos();
        let (s, c) = (sp * amp, cp * amp);
        Oscillator([-1.0, cw + cw, s, sw.mul_add(c, cw * s)])
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Band {
    /// The frequency over Nyquist, and Q.
    w: f32,
    q: f32,
    oscillators: [Oscillator; OSCILLATORS],
    filter: Biquad,
}

/// One firing's sound, built at the strike.
#[derive(Debug, Clone, PartialEq)]
pub struct Setup {
    /// One period.
    wave: Vec<f32>,
    /// The first and last sample, counted from the voice process's start.
    start: u32,
    end: u32,
    bands: [Band; BANDS.len()],
    band_count: usize,
    /// rate / f0, and the starting phase.
    period: f32,
    phase: f32,
    /// The fades, rate·0.2 samples (rounded).
    fade: u32,
    /// The event gain, and the damper cap ([`Event::damper_cap`]).
    gain: f32,
    cap: f32,
}

impl Setup {
    /// After a firing draw: the waveform then the bank, from the voice
    /// state. `f0` is the record's fundamental (Hz), `strike` the strike
    /// value.
    pub fn new(f0: f32, strike: f32, rate: f32, gain: f32, cap: f32, next: &mut dyn FnMut() -> u32) -> Self {
        let (wave, start, end) = waveform(f0, strike, rate, next);
        let length = end.wrapping_sub(start) as f32 / rate;
        let (bands, band_count) = bank(f0, length, rate, next);
        let period = rate / f0;
        let phase = (period as f64 + (-0.9_f64)) as f32;
        Setup { wave, start, end, bands, band_count, period, phase, fade: (rate * 0.2).round() as u32, gain, cap }
    }
}

/// One period of the event's waveform and its window (samples).
fn waveform(f0: f32, strike: f32, rate: f32, next: &mut dyn FnMut() -> u32) -> (Vec<f32>, u32, u32) {
    let low = f0 < 190.0;
    let level = ((strike + (-0.84_f32)) * 20.0) / 0.16000003_f32;
    let (u1, u2) = (unit(next()), unit(next()));
    let (start, length, level) = if low {
        (u1.mul_add(0.3, 0.05), (u2 as f64).mul_add(0.5, 0.6f32 as f64) as f32, level + -55.0)
    } else if f0 >= 320.0 {
        (u1 * 0.04, u2.mul_add(0.2, 0.4), level + -53.0)
    } else {
        (u1 * 0.13, u2.mul_add(0.3, 0.4), level + -52.0)
    };
    let window = ((start * rate).round() as u32, ((length + start) * rate).round() as u32);
    let len = (rate / f0).floor() as u32 as usize;
    let mut wave: Vec<f32> = (0..len)
        .map(|_| {
            let x = unit(next()) + -0.5;
            x + x
        })
        .collect();
    let nyquist = rate * 0.5;
    let filter = |wave: &mut [f32], section: Section| {
        let mut f = Biquad::from_section(section);
        for x in wave.iter_mut() {
            *x = f.tick(*x);
        }
    };
    filter(&mut wave, design(BandKind::HighShelf, if low { 7000.0 } else { 5000.0 } / nyquist, 1.0, -40.0));
    let (lo, hi) = if low { (3000.0, 7000.0) } else { (5500.0, 10500.0) };
    let hi = if nyquist < hi { nyquist } else { hi };
    let mut picks = [0f32; 10];
    let mut n = 0;
    for k in 1..=10 {
        let x = unit(next()) + -0.5;
        let c = f0 * ((x + x) + 10.0);
        let c = if k == 1 {
            c
        } else if k == 2 {
            c + c
        } else {
            c * k as f32
        };
        if c > lo && c < hi {
            picks[n] = c;
            n += 1;
        }
    }
    if n > 3 {
        for j in 0..3 {
            let i = (next() % (n - j) as u32) as usize;
            picks.swap(j, i);
        }
        n = 3;
    }
    for &f in &picks[..n] {
        let g = unit(next()).mul_add(6.0, 10.0);
        let (e, bw) = if low { (g, 2513.2742_f32) } else { (g + 3.0, 5026.5483_f32) };
        let half = db_to_gain(e * 0.5);
        let cut = db_to_gain(e * (-0.9_f32));
        let w = (f as f64 * TWO_PI) as f32;
        let a = (w + bw) * w * half;
        let num = (a * a) * cut.mul_add(-cut, 1.0);
        let t = w + w + bw;
        let (p, r) = (half * half * cut * bw * t, bw * t);
        let q = (num / (p * p - r * r)).sqrt();
        filter(&mut wave, design(BandKind::Peak, f / nyquist, q, g));
    }
    let gain = db_to_gain(level + (start * -5.0) / 0.15_f32);
    if gain != 1.0 {
        for x in &mut wave {
            *x *= gain;
        }
    }
    // The 1 ms fade-in: the ramp's first step is skipped.
    let fade = ((rate as f64 * 0.001_f64) as f32).round() as i32 as i64 as u64;
    let fade = if (len as u64) < fade { len } else { fade as usize };
    let mut ramp = Exp::default();
    ramp.set(9.999999e-5_f32, 0.0);
    ramp.set(1.0, fade as f32);
    ramp.next();
    for x in &mut wave[..fade] {
        *x *= ramp.next();
    }
    (wave, window.0, window.1)
}

/// The bands and their oscillators for an event `length` seconds long.
fn bank(f0: f32, length: f32, rate: f32, next: &mut dyn FnMut() -> u32) -> ([Band; BANDS.len()], usize) {
    let inv = 1.0 / f0;
    let limit = rate as f64 / 2.1;
    let nyquist = rate * 0.5;
    let omega = |h: f32| ((inv * (h / length)) as f64 * TWO_PI) as f32;
    let first = (((inv * (1.0 / length)) as f64 * TWO_PI) as f32).sin_cos();
    let mut bands = [Band::default(); BANDS.len()];
    let mut count = BANDS.len();
    for (b, &f) in BANDS.iter().enumerate() {
        if limit <= f as f64 {
            count = b;
            break;
        }
        let bw = if b == 0 { 200.0 } else { (f - BANDS[b - 1]) * 0.5 };
        let w = (f as f64 * TWO_PI) as f32;
        let bwr = (bw as f64 * TWO_PI) as f32;
        let a = (w + bwr) * w * 2.3713737_f32;
        let num = (a * a) * 0.93690425_f32;
        let t = w + w + bwr;
        let p = t * (bwr * 1.4125375_f32);
        let r = t * bwr;
        let q = (num / p.mul_add(p, -(r * r))).sqrt();
        let band = &mut bands[b];
        band.w = f / nyquist;
        band.q = q;
        let noise = |n: u32| {
            let x = unit(n) + -0.5;
            (x * 4.0) as f64
        };
        let amp = (noise(next()) + 6.2251840000000005_f64) as f32;
        let phase = (unit(next()) as f64).mul_add(1.1780972450961724_f64, -std::f64::consts::FRAC_PI_2) as f32;
        band.oscillators[0] = Oscillator::new(amp, phase, first);
        for k in 3..=12u32 {
            let kf = k as f32;
            let poly = ((kf * kf) as f64).mul_add(0.064021_f64, kf as f64 * (-1.4193_f64));
            let a = ((poly + 8.8077_f64) + noise(next())) as f32;
            let phase = ((unit(next()) as f64 + -0.5) * TWO_PI) as f32;
            let amp = match k {
                11 => a + a,
                12 => a * 1.5,
                _ => a,
            };
            band.oscillators[k as usize - 2] = Oscillator::new(amp, phase, omega((k - 2) as f32 + 1.0).sin_cos());
        }
    }
    (bands, count)
}

/// A voice's armed event.
#[derive(Debug, Clone)]
pub struct Event {
    setup: Arc<Setup>,
    bands: [Band; BANDS.len()],
    phase: f32,
    /// Samples processed.
    count: u32,
    /// The envelope, and the ramp toward the damping.
    envelope: Exp,
    damping: Linear,
    /// The envelope at the last blocks' starts (count, value), for the
    /// lagged damper.
    history: std::collections::VecDeque<(u32, f32)>,
}

impl Event {
    pub fn new(setup: Arc<Setup>) -> Self {
        let mut envelope = Exp::default();
        envelope.set(0.0, 0.0);
        let mut damping = Linear::default();
        damping.set(0.0, 0.0);
        Event {
            bands: setup.bands,
            phase: setup.phase,
            count: 0,
            envelope,
            damping,
            history: std::collections::VecDeque::with_capacity(HISTORY),
            setup,
        }
    }

    /// The cap on a damper state the voice took `ago` samples
    /// back (at a block start), if any.
    pub fn damper_cap(&self, ago: u32) -> Option<f32> {
        let at = self.count.wrapping_sub(ago);
        let env = if ago == 0 || at > self.count {
            if ago == 0 { self.envelope.value } else { 0.0 }
        } else {
            self.history.iter().rev().find(|(n, _)| *n <= at).map_or(0.0, |(_, e)| *e)
        };
        let c = (self.setup.cap + -1.0) * env + 1.0;
        (c < 0.99).then_some(c)
    }

    /// One sample of the bank; at a new period the
    /// oscillators step and each band is redesigned with their sum (dB).
    fn advance_bank(&mut self) -> bool {
        let p = self.phase + 1.0;
        self.phase = p;
        let period = self.setup.period;
        if p < period {
            return false;
        }
        self.phase = p - period;
        for band in &mut self.bands[..self.setup.band_count] {
            let mut sum = 0f32;
            for o in &mut band.oscillators {
                let [c0, c1, prev, cur] = o.0;
                sum += prev;
                o.0 = [c0, c1, cur, c1.mul_add(cur, prev * c0)];
            }
            band.filter = Biquad::from_section(design(BandKind::Peak, band.w, band.q, sum));
        }
        p >= period
    }

    /// Runs `frames` samples: `damped` is the voice's damper state; each
    /// sample is added to every channel of `out` (None: the voice is not
    /// sounding yet and the samples are dropped).
    pub fn process(&mut self, damped: f32, frames: usize, mut out: Option<&mut [Vec<f32>]>) {
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back((self.count, self.envelope.value));
        let (start, end) = (self.setup.start, self.setup.end);
        let count = self.count;
        self.count = count.wrapping_add(frames as u32);
        if count.wrapping_add(frames as u32) <= start || count >= end {
            return;
        }
        if self.damping.value != damped {
            self.damping.set(damped, frames as u32 as f32);
        }
        let fade = self.setup.fade;
        for i in 0..frames {
            let n = count.wrapping_add(i as u32);
            if n < start || n > end {
                continue;
            }
            let wrapped = self.advance_bank();
            if n == start {
                debug_assert!(wrapped);
                self.envelope.set(9.999999e-5_f32, 0.0);
                self.envelope.set(1.0, fade as f32);
            } else if n == end.wrapping_sub(fade) {
                let v = self.envelope.value;
                self.envelope.set(v, 0.0);
                self.envelope.set(9.999999e-5_f32, fade as f32);
            }
            let at = self.phase as i32;
            let mut y = if at >= 0 { self.setup.wave.get(at as usize).copied().unwrap_or(0.0) } else { 0.0 };
            for band in &mut self.bands[..self.setup.band_count] {
                y = band.filter.tick(y);
            }
            let e = self.envelope.next();
            let d = self.damping.next();
            let v = y * (self.setup.gain * (e * (1.0 - d)));
            if let Some(out) = out.as_deref_mut() {
                for buf in out.iter_mut() {
                    buf[i] += v;
                }
            }
        }
    }

    /// Whether it sounds in the `frames` samples from here.
    pub fn sounds(&self, frames: usize) -> bool {
        self.count.wrapping_add(frames as u32) > self.setup.start && self.count < self.setup.end
    }
}
