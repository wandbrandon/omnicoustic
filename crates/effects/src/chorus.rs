//! Chorus effect, types 3 and 4.
//!
//! Parameters
//! * type 3 ("chorus"): `[1]` amount (0..1), `[2]` rate in Hz, `[3]` depth
//!   (modulation = 20*p^2 ms), `[4]` stereo width. There are 4 voices, a
//!   20 ms base delay, a 100 ms line, and a fixed-tap feedback that only
//!   rises above amount 0.5.
//! * type 4: `[1]` mix (equal power), `[2]` rate, `[3]` depth (a fraction of
//!   the delay), `[4]` width, `[5]` delay in ms, `[6]` feedback (<= 0.99).
//!   One voice, a 20 ms line, feedback taken from the modulated tap.
//!
//! Each voice/channel pair runs two LFOs: a sine `A` at
//! `rate*(1 + 0.7*voice)` with a stereo/voice phase offset, and a seeded
//! "random amplitude" LFO `B` at `min(rate/3, 1)` whose half-cycle extremes
//! come from a xorshift generator. A 50 Hz first-order high-pass follows
//! the sum of the voices.

use crate::compressor::{StupidDelayLine, line_rows};
use crate::tempo::NoteValue;
use crate::{AudioEffect, EffectKind, EffectSetup, ProcessContext, param};
use dsp::math::lerp;
use dsp::rng::Xorshift128;
use dsp::signal::one_pole::OnePole;
use dsp::signal::ramp::{Exp, Linear};

/// Per-voice base-delay multipliers.
pub(crate) const VOICE_DELAY_SCALE: [f32; 8] = [1.0, 1.31, 1.52, 0.67, 0.95, 1.2, 0.87, 1.03];

const TWO_PI: f64 = std::f64::consts::TAU;

/// The oscillator.
#[derive(Clone, Copy, Debug)]
struct Osc {
    /// The phase offset, ramped.
    off: Linear,
    cos: f64,
    sin: f64,
    prev_sin: f64,
    /// The extremes of the current half cycles.
    lo: f32,
    hi: f32,
}

/// How the oscillator steps.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Motion {
    /// The frequency or the phase offset ramps: every tick evaluates the
    /// cosine and sine.
    Ramping,
    /// A fixed frequency: every tick rotates the cosine and sine by the
    /// step, and every 10001st evaluates them again, the first right after
    /// a ramp.
    Rotating { until_resync: u32 },
}

/// Ticks between the rotating oscillator's evaluations.
const RESYNC_TICKS: u32 = 10000;

/// The half cycles' extremes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Amplitude {
    /// ±1.
    Fixed,
    /// Drawn from a seeded xorshift generator at each zero crossing.
    Random { rng: Xorshift128 },
}

impl Amplitude {
    /// The generator for `seed`, its state filled by an LCG.
    fn seeded(seed: i32) -> Self {
        Self::Random { rng: Xorshift128::seeded(seed as u32) }
    }

    /// The extreme of a half cycle, above or below 0.
    fn extreme(&mut self, above: bool) -> f32 {
        let Self::Random { rng } = self else { return if above { 1.0 } else { -1.0 } };
        let u = rng.fraction();
        if above { u } else { -u }
    }
}

/// The rotating LFO, with one oscillator.
#[derive(Clone, Debug)]
pub(crate) struct RotatingLfo {
    phase: f64,
    inc: f64,
    inv_fs: f64,
    cosw: f64,
    sinw: f64,
    /// `None` until the first [`RotatingLfo::set`].
    osc: Option<Osc>,
    freq: Linear,
    motion: Motion,
    amplitude: Amplitude,
}

/// Not set up yet: it stands still at 0.
impl Default for RotatingLfo {
    fn default() -> Self {
        Self {
            phase: 0.0,
            inc: 0.0,
            inv_fs: 0.0,
            cosw: 0.0,
            sinw: 0.0,
            osc: None,
            freq: Linear::default(),
            motion: Motion::Ramping,
            amplitude: Amplitude::Fixed,
        }
    }
}

impl RotatingLfo {
    /// One LFO's setup: the oscillator at phase `phase`, frequency `freq`.
    /// The first setup jumps there, a later one ramps over 10 ms. A non-zero
    /// `seed` makes the extremes random, seeding the generator unless they
    /// are already; `seed` 0 makes them ±1.
    pub(crate) fn set(&mut self, fs: f32, freq: f32, phase: f32, seed: i32) {
        self.inv_fs = 1.0 / fs as f64;
        self.amplitude = match (seed, self.amplitude) {
            (0, _) => Amplitude::Fixed,
            (s, Amplitude::Fixed) => Amplitude::seeded(s),
            (_, random) => random,
        };
        let steps = ((fs * 10.0) / 1000.0) as u32 as f32;
        let at = |off: &Linear| self.phase + off.value as f64;
        let freq_steps = match &mut self.osc {
            Some(o) => {
                o.off.set(phase, steps);
                o.cos = at(&o.off).cos();
                o.sin = at(&o.off).sin();
                steps
            }
            None => {
                let off = Linear::new(phase);
                self.osc =
                    Some(Osc { off, cos: at(&off).cos(), sin: at(&off).sin(), prev_sin: 0.0, lo: -1.0, hi: 1.0 });
                0.0
            }
        };
        self.freq.set(freq, freq_steps);
        self.motion = Motion::Ramping;
    }

    pub(crate) fn tick(&mut self) {
        let Some(o) = self.osc.as_mut() else { return };
        o.prev_sin = o.sin;
        match &mut self.motion {
            Motion::Rotating { until_resync } if *until_resync != 0 => {
                self.phase += self.inc;
                // Both steps fused; the cosine is kept in float.
                let (c, s) = (o.cos, o.sin);
                o.sin = self.cosw.mul_add(s, c * self.sinw);
                o.cos = c.mul_add(self.cosw, -(s * self.sinw)) as f32 as f64;
                *until_resync -= 1;
            }
            Motion::Rotating { until_resync } => {
                self.phase += self.inc;
                if 100.0 < self.phase {
                    self.phase = ((self.phase as f32) % std::f32::consts::TAU) as f64;
                }
                let x = self.phase + o.off.value as f64;
                o.cos = x.cos();
                o.sin = x.sin();
                self.cosw = self.inc.cos();
                self.sinw = self.inc.sin();
                *until_resync = RESYNC_TICKS;
            }
            Motion::Ramping => {
                let f = self.freq.next();
                self.inc = self.inv_fs * (f as f64 * TWO_PI);
                self.phase += self.inc;
                if 100.0 < self.phase {
                    self.phase = ((self.phase as f32) % std::f32::consts::TAU) as f64;
                }
                let x = self.phase + o.off.next() as f64;
                o.cos = x.cos();
                o.sin = x.sin();
                if self.freq.count == 0 && o.off.count == 0 {
                    self.motion = Motion::Rotating { until_resync: 0 };
                }
            }
        }
        if o.sin * o.prev_sin < 0.0 {
            if 0.0 <= o.sin {
                o.hi = self.amplitude.extreme(true);
            } else {
                o.lo = self.amplitude.extreme(false);
            }
        }
    }

    /// The value the chorus reads: `(1-cos)/2` mapped onto
    /// `[lo, hi]`, fused.
    pub(crate) fn value(&self) -> f32 {
        let Some(o) = &self.osc else { return 0.0 };
        let t = ((1.0 - o.cos) * 0.5) as f32;
        (o.hi - o.lo).mul_add(t, o.lo)
    }
}

#[derive(Clone, Debug)]
struct Voice {
    line: StupidDelayLine,
    lfo_b: Vec<RotatingLfo>,
    lfo_a: Vec<RotatingLfo>,
    base: Exp,
    depth: Exp,
}

impl Voice {
    /// A voice with its line and its LFO vectors sized to the channels.
    fn new(nch: usize, rows: usize) -> Self {
        Self {
            line: StupidDelayLine::new(nch, rows),
            lfo_b: vec![RotatingLfo::default(); nch],
            lfo_a: vec![RotatingLfo::default(); nch],
            base: Exp::default(),
            depth: Exp::default(),
        }
    }
}

#[derive(Clone, Debug)]
struct Data {
    fs: f32,
    tempo_sync: Option<NoteValue>,
    rate: f32,
    dry: f32,
    feedback: f32,
    wet: f32,
    voices: f32,
    width: f32,
    modulated_feedback: bool,
    randomness: f32,
    max_delay: f32,
    base: Vec<f32>,
    depth: Vec<f32>,
    hp: Vec<OnePole>,
}

pub(crate) struct ChorusEffect {
    variant_b: bool,
    data: Data,
    voices: Vec<Voice>,
    dry: Exp,
    wet: Exp,
    feedback: Exp,
    randomness: Exp,
    fb_comp: Exp,
    meters: [f32; 4],
    /// The block's input, for the voices to read after the output is cleared.
    input: crate::kept::Kept,
}

impl ChorusEffect {
    /// Installed with no previous Data: the ramps jump.
    pub(crate) fn new(variant_b: bool, setup: &EffectSetup, p: &[f32]) -> Self {
        let mut voices = Vec::new();
        let data = Self::prepare_data(variant_b, &mut voices, setup, p);
        let mut c = Self {
            variant_b,
            data,
            voices,
            dry: Exp::default(),
            wet: Exp::default(),
            feedback: Exp::default(),
            randomness: Exp::default(),
            fb_comp: Exp::default(),
            meters: [-100.0; 4],
            input: crate::kept::Kept::new(setup.channels, setup.block_size),
        };
        c.install(0.0);
        c
    }

    /// The Data, and the voices resized to it (a voice whose
    /// LFOs are for another channel count is rebuilt; a delay line of
    /// another shape is replaced, zeroed).
    fn prepare_data(variant_b: bool, voices: &mut Vec<Voice>, setup: &EffectSetup, p: &[f32]) -> Data {
        let fs = setup.sample_rate;
        let nch = setup.channels;
        let m = param(p, 1);
        let m = m.clamp(0.0, 1.0);
        let (base_ms, depth_ms, max_ms, mut d);
        let mk = |rate, width| Data {
            fs,
            tempo_sync: setup.tempo_sync,
            rate,
            dry: 0.0,
            feedback: 0.0,
            wet: 0.0,
            voices: 0.0,
            width,
            modulated_feedback: false,
            randomness: 0.0,
            max_delay: 0.0,
            base: Vec::new(),
            depth: Vec::new(),
            hp: Vec::new(),
        };
        if !variant_b {
            d = mk(param(p, 2), param(p, 4));
            depth_ms = param(p, 3) * param(p, 3) * 20.0;
            #[expect(clippy::approx_constant, reason = "the trial's constant is 0.7071, not 1/√2")]
            let k = 0.7071_f32;
            let e = ((m as f64 - 0.5) + (m as f64 - 0.5)) as f32;
            let two = m + m;
            let (a, b) = if 0.5 <= m || m.is_nan() {
                let ne = 1.0 - e;
                d.feedback = e * k;
                d.dry = e * k + ne;
                (ne, e)
            } else {
                let nt = 1.0 - two;
                d.feedback = 0.0;
                d.dry = two + nt;
                (two, 0.0)
            };
            d.wet = a.mul_add(0.7, b);
            d.randomness = 0.4;
            d.modulated_feedback = false;
            d.voices = 4.0;
            base_ms = 20.0f32;
            max_ms = 100.0f32;
        } else {
            d = mk(param(p, 2), param(p, 4));
            base_ms = param(p, 5);
            depth_ms = base_ms * param(p, 3);
            d.feedback = param(p, 6);
            d.dry = (1.0 - m).sqrt();
            d.wet = m.sqrt();
            d.randomness = 0.0;
            d.voices = 1.0;
            d.modulated_feedback = true;
            max_ms = 20.0;
        }
        d.feedback = d.feedback.clamp(0.0, 0.99);
        d.max_delay = (max_ms / 1000.0) * fs;
        let nv = d.voices as i32 as usize;
        // The line's rows: the power of two at or above the longest delay
        // (2 below one sample).
        let rows = line_rows(d.max_delay as u64);
        voices.truncate(nv);
        while voices.len() < nv {
            voices.push(Voice::new(nch, rows));
        }
        for (v, voice) in voices.iter_mut().enumerate() {
            if voice.lfo_a.len() != nch {
                *voice = Voice::new(nch, rows);
            } else if voice.line.rows() != rows {
                voice.line = StupidDelayLine::new(nch, rows);
            }
            d.base.push(((base_ms / 1000.0) * fs) * VOICE_DELAY_SCALE[v]);
            d.depth.push(((depth_ms / 1000.0) * fs) / (v + 1) as f32);
        }
        let c = 50.0 / fs;
        let hp = OnePole::highpass((c + c) as f64);
        d.hp = vec![hp; nch];
        d
    }

    /// Ramps to the Data over `n` samples, then sets up the LFOs.
    fn install(&mut self, n: f32) {
        let d = &self.data;
        self.feedback.set(d.feedback, n);
        self.dry.set(d.dry, n);
        self.wet.set(d.wet, n);
        let c = d.feedback as f64 * 0.9;
        self.fb_comp.set((-c).mul_add(c, 1.0).sqrt() as f32, n);
        self.randomness.set(d.randomness, n);
        for (i, v) in self.voices.iter_mut().enumerate() {
            v.base.set(d.base[i], n);
            v.depth.set(d.depth[i], n);
        }
        self.setup_lfos(d.rate);
    }

    fn setup_lfos(&mut self, rate: f32) {
        let d = &self.data;
        let (fs, width, nch) = (d.fs, d.width, d.hp.len());
        let slow = rate / 3.0;
        let slow = slow.min(1.0);
        let nv = self.voices.len();
        for (v, voice) in self.voices.iter_mut().enumerate() {
            for ch in 0..nch {
                let spread = (1.0 / nch as f64).mul_add((ch / 2) as f64, (ch % 2) as f64 / 2.0);
                let x = spread.mul_add(width as f64, (v as f32 / nv as f32) as f64) as f32;
                let ph = x as f64 * std::f64::consts::PI;
                let freq = ((v as f64).mul_add(0.7, 1.0) * rate as f64) as f32;
                voice.lfo_a[ch].set(fs, freq, (ph + ph) as f32, 0);
                voice.lfo_b[ch].set(fs, slow, 0.0, v as i32 * 100 + 0x26ce + ch as i32);
            }
        }
    }
}

impl AudioEffect for ChorusEffect {
    fn kind(&self) -> EffectKind {
        if self.variant_b { EffectKind::ChorusB } else { EffectKind::Chorus }
    }

    /// Ramps over 0.1 s and carries the high-pass states over.
    fn prepare(&mut self, setup: &EffectSetup, p: &[f32]) {
        let mut d = Self::prepare_data(self.variant_b, &mut self.voices, setup, p);
        for (h, o) in d.hp.iter_mut().zip(&self.data.hp) {
            h.y1 = o.y1;
            h.x1 = o.x1;
        }
        let n = (d.fs as f64 * 0.1) as i32 as f32;
        self.data = d;
        self.install(n);
    }

    fn process(&mut self, buf: &mut [Vec<f32>], ctx: &ProcessContext) {
        let d = &self.data;
        let nch = buf.len();
        let mut input = std::mem::take(&mut self.input);
        input.copy(buf);
        let dry_in = &input.0;
        for c in buf.iter_mut() {
            c.fill(0.0);
        }
        if let Some(v) = d.tempo_sync {
            let r = v.rate(ctx.tempo_bpm as f32);
            if 0.0 < r {
                self.setup_lfos(r);
            }
        }
        let d = &self.data;
        let inv_voices = 1.0 / d.voices;
        self.meters = [-100.0; 4];
        let frames = buf.first().map_or(0, std::vec::Vec::len);
        let nv = self.voices.len();
        let (mut fb_s, mut wet_s, mut dry_s, mut comp_s) = (self.feedback, self.wet, self.dry, self.fb_comp);
        for v in 0..nv {
            fb_s = self.feedback;
            wet_s = self.wet;
            dry_s = self.dry;
            comp_s = self.fb_comp;
            let weight = inv_voices * (d.voices - v as f32).min(1.0);
            let voice = &mut self.voices[v];
            assert_eq!(voice.lfo_a.len(), nch, "chorus: channel count");
            for i in 0..frames {
                let base = voice.base.next();
                let depth = voice.depth.next();
                let rnd = self.randomness.next();
                let fb = fb_s.next();
                let wet = wet_s.next();
                let dry = dry_s.next();
                let fixed = if depth < 1.0 { 1.0 } else { depth };
                let fixed_i = fixed as i32;
                let not_rnd = 1.0 - rnd;
                let fixed_frac = fixed - fixed_i as u32 as f32;
                let fixed_rest = 1.0 - fixed_frac;
                for ch in 0..nch {
                    voice.lfo_a[ch].tick();
                    voice.lfo_b[ch].tick();
                    let w = d.width;
                    let b0 = voice.lfo_b[0].value();
                    let bc = voice.lfo_b[ch].value();
                    let ac = voice.lfo_a[ch].value();
                    let x = dry_in[ch][i];
                    let s = lerp(b0, bc, w) + 1.0;
                    let m = ac * (rnd * s).mul_add(0.5, not_rnd);
                    let t = depth.mul_add(m, base);
                    let t = if t < d.max_delay { t } else { d.max_delay };
                    let t = t.abs().max(1.0);
                    let ti = t as i32;
                    let frac = t - ti as u32 as f32;
                    let tap = (1.0 - frac)
                        .mul_add(voice.line.read(ch, ti as usize), frac * voice.line.read(ch, ti as usize + 1));
                    let back = if d.modulated_feedback {
                        tap
                    } else {
                        let older = fixed_frac * voice.line.read(ch, fixed_i as usize + 1);
                        fixed_rest.mul_add(voice.line.read(ch, fixed_i as usize), older)
                    };
                    voice.line.write(ch, fb.mul_add(back, x));
                    let comp = comp_s.next();
                    let mix = weight * dry.mul_add(x, wet * tap);
                    buf[ch][i] = mix.mul_add(comp, buf[ch][i]);
                    if v == 0 && i == 0 && ch < 4 {
                        self.meters[ch] = m;
                    }
                }
                voice.line.advance();
            }
        }
        self.feedback = fb_s;
        self.wet = wet_s;
        self.dry = dry_s;
        self.fb_comp = comp_s;
        for (h, c) in self.data.hp.iter_mut().zip(buf.iter_mut()) {
            for v in c.iter_mut() {
                *v = h.tick(*v);
            }
            if ((h.x1.abs() + h.y1.abs()) as f64) < 1.0e-16 {
                h.y1 = 0.0;
                h.x1 = 0.0;
            }
        }
        self.input = input;
    }

    fn reset(&mut self) {
        for v in &mut self.voices {
            v.line.clear();
            v.base.snap();
            v.depth.snap();
        }
        self.dry.snap();
        self.feedback.snap();
        self.wet.snap();
        self.randomness.snap();
        self.fb_comp.snap();
        for h in &mut self.data.hp {
            h.clear();
        }
    }

    fn meters(&self) -> [f32; 4] {
        self.meters
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn lfo_without_seed_is_minus_cosine() {
        let mut l = RotatingLfo::default();
        l.set(48000.0, 2.0, 0.0, 0);
        for _ in 0..4800 {
            l.tick();
        }
        let v = l.value();
        let expect = -(std::f64::consts::TAU * 2.0 * 4800.0 / 48000.0).cos() as f32;
        assert!((v - expect).abs() < 0.02, "{v} {expect}");
    }

    #[test]
    fn chorus_variants_run() {
        for (vb, p) in [(false, vec![0.0, 0.7, 0.8, 0.6, 1.0]), (true, vec![0.0, 0.5, 0.3, 0.5, 0.5, 5.0, 0.8])] {
            let mut c = ChorusEffect::new(vb, &EffectSetup::new(48000.0, 2), &p);
            let mut b = sine(2, 48000, 440.0, 48000.0, 0.5);
            c.process(&mut b, &ProcessContext::default());
            assert!(all_finite(&b));
            assert!(peak(&b) < 3.0);
            assert!(rms(&b[0][24000..]) > 0.1);
        }
    }
}
