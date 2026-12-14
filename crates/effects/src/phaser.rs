//! Phaser effect.
//!
//! Parameters: `[0]` centre exponent (ramped once per block), `[1]` mix,
//! `[2]` rate in Hz, `[3]` depth, `[4]` stereo spread,
//! `[5]` stages (truncated, clamped to 2..40), `[6]` feedback (<= 0.99).
//!
//! Per sample and channel:
//! `f = k * (b^(lfo*depth) + b^(depth*centre))`, with `k = 240/N` and
//! `b = 700/k`, limited to `fs*0.95/4`. Then `a = (t-1)/(t+1)` with
//! `t = tan(2*pi*f/fs)`. The chain is N identical first-order allpasses
//! inside a feedback loop, solved in closed form. The output is
//! `(1 - mix/2)*x + (mix/2)*y`.

use crate::tempo::NoteValue;
use crate::{AudioEffect, EffectKind, EffectSetup, ProcessContext, param};
use dsp::math::{lerp, ordered_sum};
use dsp::signal::ramp::Linear;

/// Fixed LFO shape parameters. `SHAPE_D` and `SHAPE_F` are 2π and 10π each one f32 step above the
/// nearest f32 to the true value, kept as the original stores them.
const SHAPE_SKEW: f32 = 0.0;
const SHAPE_C: f32 = 0.0;
const SHAPE_D: f32 = 6.283186_f32;
const SHAPE_F: f32 = 31.41593_f32;
const SHAPE_E: f32 = 0.13730255_f32;

/// The most stages the phaser runs (its stage count is clamped to 2..=40).
const MAX_STAGES: usize = 40;

/// N first-order allpasses with coefficient `a` inside a
/// feedback loop of gain `fb`, solved in closed form. `state` holds the N
/// stage states. Returns the chain output.
pub(crate) fn allpass_chain(a: f32, fb: f32, state: &mut [f32], x: f32) -> f32 {
    let n = state.len();
    assert!(n <= MAX_STAGES, "phaser: {n} stages");
    let mut pw = [1.0f32; MAX_STAGES + 1];
    for k in 0..n {
        pw[k + 1] = a * pw[k];
    }
    let pwn = pw[n];
    let mut out = x * pwn;
    let inv = 1.0 / (-fb).mul_add(pwn, 1.0);
    if n == 0 {
        return inv * out;
    }
    let g = (-a).mul_add(a, 1.0);
    let fbn = fb * inv;
    // The feedback sum: state_i · g·(fbn·pw[N−1−i]).
    let acc = ordered_sum(0.0, (0..n).map(|i| (state[i], (pw[n - 1 - i] * fbn) * g)));
    let mut new = [0.0f32; MAX_STAGES];
    for i in 0..n {
        let t = x.mul_add(pw[i], -(a * state[i]));
        let t = ordered_sum(t, (0..i).map(|j| ((pw[i - 1 - j] * g), state[j])));
        out = state[i].mul_add(g * pw[n - 1 - i], out);
        let t = acc.mul_add(pw[i], t);
        new[i] = x.mul_add(pwn * (fbn * pw[i]), t);
    }
    for (s, v) in state.iter_mut().zip(new) {
        *s = dsp::signal::flush(v, 1.0e-15);
    }
    inv * out
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Data {
    centre: f32,
    mix: f32,
    feedback: f32,
    depth: f32,
    spread: f32,
    stages: usize,
    rate: f32,
    fs: f32,
    tempo_sync: Option<NoteValue>,
    states: Vec<Vec<f32>>,
}

pub(crate) struct PhaserEffect {
    d: Data,
    phase: f32,
    rate: Linear,
    centre: Linear,
    depth: Linear,
    mix: Linear,
    feedback: Linear,
    spread: Linear,
}

impl PhaserEffect {
    /// Installed with no previous Data: the ramps jump.
    pub(crate) fn new(setup: &EffectSetup, p: &[f32]) -> Self {
        let mut ph = Self {
            d: Self::data(setup, p),
            phase: 0.0,
            rate: Linear::default(),
            centre: Linear::default(),
            depth: Linear::default(),
            mix: Linear::default(),
            feedback: Linear::default(),
            spread: Linear::default(),
        };
        ph.install(0.0);
        ph
    }

    /// A fresh Data from the slot's parameters, its states cleared.
    fn data(setup: &EffectSetup, p: &[f32]) -> Data {
        let st = param(p, 5) as u32 as f32; // negative to 0
        let st = if 2.0 <= st { st } else { 2.0 };
        let st = if st <= MAX_STAGES as f32 { st } else { MAX_STAGES as f32 };
        let stages = st as i32 as usize;
        Data {
            centre: param(p, 0),
            mix: param(p, 1),
            depth: param(p, 3),
            stages,
            feedback: param(p, 6).min(0.99_f32),
            rate: param(p, 2),
            spread: param(p, 4),
            fs: setup.sample_rate,
            tempo_sync: setup.tempo_sync,
            states: vec![vec![0.0; stages + 1]; setup.channels],
        }
    }

    /// The ramps toward the Data's values over `n` samples.
    fn install(&mut self, n: f32) {
        let d = &self.d;
        self.mix.set(d.mix, n);
        self.feedback.set(d.feedback, n);
        self.depth.set(d.depth, n);
        self.spread.set(d.spread, n);
        self.rate.set(d.rate, n);
    }

    /// The constructor's fixed LFO shape (round 0.8), with the pivot
    /// arithmetic in double.
    fn shape(x: f32) -> f32 {
        const H: f64 = 0.5;
        let w = (SHAPE_SKEW as f64).mul_add(H, H) as f32;
        let d = if !(x < w) {
            (((x - w) as f64 * H) / (1.0 - w) as f64 + H) as f32
        } else {
            ((x as f64 * H) / w as f64) as f32
        };
        let d = if d > 0.5 { 1.0 - d } else { d };
        if !(SHAPE_C < d) {
            return 0.0;
        }
        if !(d < 0.5 - SHAPE_C) {
            return 1.0;
        }
        let k = SHAPE_D;
        let mut y = (d + -0.25) * SHAPE_F;
        if y > k {
            y = k + (y - k).sin();
        } else if y < -k {
            y = (y + k).sin() - k;
        }
        y.mul_add(SHAPE_E, 1.0) * 0.5
    }
}

impl AudioEffect for PhaserEffect {
    fn kind(&self) -> EffectKind {
        EffectKind::Phaser
    }

    /// Ramps over 0.1 s when replacing; a channel's state carries over when
    /// its length matches.
    fn prepare(&mut self, setup: &EffectSetup, p: &[f32]) {
        let mut d = Self::data(setup, p);
        let o = &self.d;
        if o.states.len() == d.states.len() {
            for (s, os) in d.states.iter_mut().zip(&o.states) {
                if s.len() == os.len() {
                    s.copy_from_slice(os);
                }
            }
        }
        let n = (d.fs as f64 * 0.1) as i32 as f32;
        self.d = d;
        self.install(n);
    }

    fn process(&mut self, buf: &mut [Vec<f32>], ctx: &ProcessContext) {
        let d = &mut self.d;
        if let Some(v) = d.tempo_sync {
            let r = v.rate(ctx.tempo_bpm as f32);
            if 0.0 < r {
                self.rate.set(r, 0.0);
            }
        }
        let frames = buf.first().map_or(0, std::vec::Vec::len);
        let c = d.centre;
        let steps = (((d.fs as f64 * 0.2) / frames as f64) * (c - self.centre.value).abs() as f64) as f32;
        self.centre.set(c, steps);
        let centre = self.centre.next();
        assert_eq!(buf.len(), d.states.len(), "phaser: channel count");
        let nch = buf.len();
        let n = d.stages;
        let inv = 1.0 / d.fs;
        let k = 240.0 / n as f32;
        let base = 700.0 / k;
        let lim = ((d.fs as f64 * 0.95) * 0.25) as f32;
        for i in 0..frames {
            let mix = self.mix.next();
            let fb = self.feedback.next();
            let depth = self.depth.next();
            let rate = self.rate.next();
            let spread = self.spread.next();
            let ph = rate.mul_add(inv, self.phase);
            self.phase = ph - ph.floor();
            let half = mix * 0.5;
            let common = k * base.powf(centre * depth);
            for ch in 0..nch {
                let lfo = if rate == 0.0 {
                    0.0
                } else {
                    let spread_x = (1.0 / nch as f64).mul_add((ch / 2) as f64, (ch % 2) as f64 / 2.0);
                    let x = self.phase + ((spread_x * spread as f64) * 0.5) as f32;
                    Self::shape(x - x.floor())
                };
                let f = k.mul_add(base.powf(depth * lfo), common);
                let f = if f > lim { lim } else { f };
                let t = ((f as f64 * std::f64::consts::TAU) * inv as f64).tan() as f32;
                let a = (t + -1.0) / (t + 1.0);
                let x = buf[ch][i];
                let y = allpass_chain(a, fb, &mut d.states[ch][..n], x);
                buf[ch][i] = lerp(x, y, half);
            }
        }
    }

    fn reset(&mut self) {
        for s in &mut self.d.states {
            s.fill(0.0);
        }
        self.rate.snap();
        self.depth.snap();
        self.mix.snap();
        self.feedback.snap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn chain_without_feedback_is_allpass_cascade() {
        // Compare with N cascaded y = a*x + s; s = x - a*y sections.
        let a = 0.3f32;
        let mut st = vec![0.0f32; 4];
        let mut ref_s = [0.0f32; 4];
        let mut e = 0.0f32;
        for i in 0..64 {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let y = allpass_chain(a, 0.0, &mut st, x);
            let mut v = x;
            for s in &mut ref_s {
                let o = a * v + *s;
                *s = v - a * o;
                v = o;
            }
            e += (y - v).abs();
        }
        assert!(e < 1e-4, "{e}");
    }

    #[test]
    fn allpass_energy_preserved_without_feedback() {
        let mut st = vec![0.0f32; 6];
        let mut energy = 0.0f64;
        for i in 0..4000 {
            let y = allpass_chain(-0.7, 0.0, &mut st, if i == 0 { 1.0 } else { 0.0 });
            energy += (y as f64) * (y as f64);
        }
        assert!((energy - 1.0).abs() < 1e-3, "{energy}");
    }

    #[test]
    fn phaser_runs_and_is_bounded() {
        let mut p = PhaserEffect::new(&EffectSetup::new(48000.0, 2), &[0.5, 1.0, 0.5, 1.0, 1.0, 6.0, 0.9]);
        let mut b = sine(2, 48000, 500.0, 48000.0, 0.5);
        p.process(&mut b, &ProcessContext::default());
        assert!(all_finite(&b));
        assert!(peak(&b) < 20.0);
    }

    #[test]
    fn zero_mix_identity_and_stage_extremes() {
        let mut p = PhaserEffect::new(&EffectSetup::new(48000.0, 2), &[0.0, 0.0, 1.0, 1.0, 0.0, 100.0, 5.0]);
        let d = &p.d;
        assert_eq!(d.stages, 40);
        assert_eq!(d.feedback, 0.99);
        let mut b = sine(2, 512, 500.0, 48000.0, 0.5);
        let r = b.clone();
        p.process(&mut b, &ProcessContext::default());
        assert_eq!(b, r);
    }
}
