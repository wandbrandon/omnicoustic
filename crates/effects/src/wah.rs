//! Wah effect, with the envelope follower inlined.
//!
//! Parameters: `[0]` pedal position (0..1), `[1]` mix (forced to 0 when the
//! slot is disabled), `[2]` LFO rate in Hz, `[3]` depth (scales both the
//! envelope and LFO excursions), `[4]` auto-wah threshold in dB (non-zero
//! enables the envelope).
//!
//! The model constants come from [`crate::WahModel`].
//!
//! Signal path, per channel: a second-order allpass `A` tuned to `fc` gives
//! the band-pass `bp = (x - A(x)) * g_bp / 2`. A 2nd-order Butterworth
//! low-pass at `fc + bw/2` gives `lp`. The output is
//! `(lp*g_lp + bp)*mix + (1-mix)*x`.
//! `fc` glides geometrically (at most 64 octaves/s) towards
//! `fmin + pos*(fmax - fmin)`. The LFO and the envelope are evaluated once
//! per block.

use crate::{AudioEffect, EffectKind, EffectSetup, ProcessContext, param};
use dsp::math::db_to_gain;
use dsp::math::lerp;
use dsp::signal::ramp::{Exp, Linear};

const PI: f64 = std::f64::consts::PI;

#[derive(Clone, Debug, Default, PartialEq)]
struct Data {
    auto: bool,
    pedal: f32,
    bandwidth: f32,
    fmin: f32,
    fmax: f32,
    threshold: f32,
    env_range: f32,
    depth: f32,
    g_bp: f32,
    g_lp: f32,
    fs: f32,
    inv_fs: f32,
    attack_s: f32,
    release_s: f32,
    mix: f32,
    lfo_skew: f32,
    lfo_rate: f32,
    states: Vec<[f32; 6]>,
}

pub(crate) struct WahEffect {
    d: Data,
    phase: f32,
    lfo_c: f32,
    lfo_w: f32,
    lfo_off: f32,
    depth: Exp,
    rate: Linear,
    freq: Exp,
    env_attack: f32,
    env_release: f32,
    env: f32,
    mix: Exp,
}

impl WahEffect {
    /// Installed with no previous Data: the mix jumps.
    pub(crate) fn new(setup: &EffectSetup, p: &[f32]) -> Self {
        let mut w = Self {
            d: Self::data(setup, p),
            phase: 0.0,
            lfo_c: 0.0,
            lfo_w: 0.0,
            lfo_off: 0.0,
            depth: Exp::default(),
            // The LFO rate ramp starts at 1 Hz, not 0, and glides to the
            // preset's rate over 10 blocks (hooked at 0x10019b9d8 on
            // Clavinet D6 Auto-Wah: +0x13c reads 1.0, 1.1, … 2.0; from 0 the
            // LFO ran 0.007 of a cycle behind and the sweep nulled at −20 dB).
            rate: Linear::new(1.0),
            freq: Exp::default(),
            env_attack: 0.0,
            env_release: 0.0,
            env: 0.0,
            mix: Exp::default(),
        };
        w.install(0.0);
        w
    }

    /// A fresh Data from the slot's parameters, its channel states cleared.
    fn data(setup: &EffectSetup, p: &[f32]) -> Data {
        let m = setup.wah;
        let fs = setup.sample_rate;
        let threshold = param(p, 4);
        Data {
            fs,
            inv_fs: 1.0 / fs,
            bandwidth: m.bandwidth,
            fmin: m.freq_min_hz,
            fmax: m.freq_max_hz,
            pedal: param(p, 0),
            threshold,
            env_range: m.env_range_db,
            depth: param(p, 3),
            g_bp: db_to_gain(m.bandpass_gain_db),
            g_lp: db_to_gain(m.lowpass_gain_db),
            auto: threshold != 0.0,
            attack_s: m.env_attack_s,
            release_s: m.env_release_s,
            mix: if setup.enabled { param(p, 1) } else { 0.0 },
            lfo_skew: 0.0,
            lfo_rate: param(p, 2),
            states: vec![[0.0; 6]; setup.channels],
        }
    }

    /// The ramps toward the Data's values, the mix over `steps` samples.
    fn install(&mut self, steps: f32) {
        let d = &self.d;
        self.mix.set(d.mix, steps);
        self.env_attack = (-1.0 / (d.fs * d.attack_s)).exp();
        self.env_release = (-1.0 / (d.fs * d.release_s)).exp();
        self.lfo_c = d.lfo_skew;
        self.lfo_w = 0.5 - d.lfo_skew;
        self.depth.set(d.depth, 512.0);
        self.lfo_off = 0.0;
        self.rate.set(d.lfo_rate, 10.0);
    }

    /// The block peak follower: per frame the channels' peak, then
    /// `fma(env − peak, k, peak)` (attack above the envelope, release
    /// below); an envelope under 1e-7 is cleared.
    fn follow(&mut self, buf: &[Vec<f32>]) {
        let frames = buf.first().map_or(0, std::vec::Vec::len);
        let mut env = self.env;
        for i in 0..frames {
            let mut peak = 0.0f32;
            for c in buf {
                let v = c[i].abs();
                if peak <= v {
                    peak = v;
                }
            }
            let k = if peak <= env { self.env_release } else { self.env_attack };
            env = (env - peak).mul_add(k, peak);
        }
        self.env = env;
        if (env as f64) < 1.0e-7 {
            self.env = 0.0;
        }
    }
}

impl AudioEffect for WahEffect {
    fn kind(&self) -> EffectKind {
        EffectKind::Wah
    }

    /// The channel states carry over when the count matches; the mix ramps
    /// over fs/20 samples.
    fn prepare(&mut self, setup: &EffectSetup, p: &[f32]) {
        let mut d = Self::data(setup, p);
        if self.d.states.len() == d.states.len() {
            std::mem::swap(&mut self.d.states, &mut d.states);
        }
        // Rounded half away from zero.
        let steps = (d.fs / 20.0).round() as u32 as f32;
        self.d = d;
        self.install(steps);
    }

    fn process(&mut self, buf: &mut [Vec<f32>], _: &ProcessContext) {
        // At a mix of 0 the input passes, and the filters stand cleared.
        if self.mix.value == 0.0 && self.mix.count == 0 {
            self.reset();
            return;
        }
        let d = &self.d;
        assert_eq!(buf.len(), d.states.len(), "wah: channel count");
        let frames = buf.first().map_or(0, std::vec::Vec::len);
        let (pedal, auto, threshold, env_range, depth, inv_fs) =
            (d.pedal, d.auto, d.threshold, d.env_range, d.depth, d.inv_fs);
        let mut pos = pedal;
        self.follow(buf);
        if 1.0e-5 <= self.env as f64 && auto {
            let x = self.env.log10().mul_add(20.0, -threshold);
            let x = if x < 0.0 { 0.0 } else { x };
            let x = if env_range < x { env_range } else { x };
            pos += (depth * x) / env_range;
        }
        if self.depth.count != 0 || self.depth.value != 0.0 {
            let ph = self.phase;
            let dv = self.depth.next();
            let mut lfo = 0.0;
            if dv != 0.0 {
                assert!(!(self.lfo_off < 0.0), "wah: LFO offset");
                let x = ph + self.lfo_off;
                let x = x - x.floor();
                let (c, w) = (self.lfo_c, self.lfo_w);
                let mut v = -1.0f32;
                if c <= x {
                    if c + w <= x {
                        v = 1.0;
                        if !(x < c + c + w) {
                            let y = (x - c) - w;
                            v = (((((y - c) / w) as f64 + -0.5) * -PI) as f32).sin();
                        }
                    } else {
                        v = (((((x - c) / w) as f64 + -0.5) * PI) as f32).sin();
                    }
                }
                lfo = (dv * (v + 1.0)) * 0.5;
            }
            pos = depth.mul_add(lfo, pos);
            let step = inv_fs * frames as f32;
            let r = self.rate.next();
            let ph = r.mul_add(step, self.phase);
            let ph = ph - ph as i32 as f32;
            self.phase = ph;
            if self.rate.value == 0.0 && 0.0 < ph {
                self.phase = (ph as f64 + -0.1) as f32;
                if self.phase < 0.0 {
                    self.phase = 0.0;
                }
            }
        }
        let d = &mut self.d;
        let f = lerp(d.fmin, d.fmax, pos);
        // A glide is geometric, so from 0 (unset or reset) the frequency jumps.
        let cur = self.freq.value;
        if cur != 0.0 {
            let up = (f / cur).abs();
            let down = (cur / f).abs();
            let r = if up < down { down } else { up };
            if (r as f64) > 1.0001 {
                let x = (f / cur).log2().abs() / ((inv_fs * 64.0) * frames as f32);
                assert!((0.0..1.0e8).contains(&x), "wah: glide");
                let n = (x.ceil() as u32 as i32).clamp(1, 10000);
                self.freq.set(f, n as f32);
            }
        } else {
            self.freq.set(f, 0.0);
        }
        let inv = inv_fs as f64;
        let bw = (d.bandwidth * self.freq.value) / 1000.0;
        let t1 = (((inv * PI) * bw as f64) as f32).tan();
        let fc = self.freq.next();
        let t2 = (((bw.mul_add(0.5, self.freq.value) as f64 * PI) * inv) as f32).tan();
        let a = (t1 + -1.0) / (t1 + 1.0);
        let s2 = t2 as f64 * std::f64::consts::SQRT_2;
        let t2sq = t2 * t2;
        let den = ((s2 + 1.0) + t2sq as f64) as f32;
        let b = t2sq / den;
        let a1 = ((t2sq + -1.0) + (t2sq + -1.0)) / den;
        let a2 = (((1.0 - s2) + t2sq as f64) / den as f64) as f32;
        let ncos = ((inv * (2.0 * PI)) * fc as f64).cos() as f32;
        let k_ap = -(ncos * (1.0 - a));
        let b2 = b + b;
        let tiny = 1.0e-10;
        for (st, x) in d.states.iter_mut().zip(buf.iter_mut()) {
            if (st[2].abs() as f64) < tiny {
                st[2] = 0.0;
            }
            if (st[0].abs() as f64) < tiny {
                st[0] = 0.0;
            }
            for v in x.iter_mut() {
                let xi = *v;
                let ap = st[5] + a.mul_add(st[3] - xi, k_ap * (st[4] - st[2]));
                let bp = d.g_bp * (xi - ap);
                let lp = b.mul_add(st[5], b.mul_add(xi, b2 * st[4]));
                let lp = (-st[1]).mul_add(a2, (-a1).mul_add(st[0], lp));
                let mix = self.mix.next();
                *v = xi.mul_add(1.0 - mix, mix * bp.mul_add(0.5, lp * d.g_lp));
                st[5] = st[4];
                st[4] = xi;
                st[3] = st[2];
                st[2] = ap;
                st[1] = st[0];
                st[0] = lp;
            }
        }
    }

    fn reset(&mut self) {
        self.d.states.fill([0.0; 6]);
        self.freq.set(0.0, 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    fn wah(p: &[f32]) -> WahEffect {
        WahEffect::new(&EffectSetup::new(48000.0, 2), p)
    }

    #[test]
    fn zero_mix_passes_through() {
        let mut w = wah(&[0.5, 0.0, 0.0, 0.0, 0.0]);
        let mut b = sine(2, 1024, 440.0, 48000.0, 0.5);
        let r = b.clone();
        w.process(&mut b, &ProcessContext::default());
        assert_eq!(b, r);
    }

    #[test]
    fn pedal_moves_the_resonance() {
        let energy = |pedal: f32, hz: f32| {
            let mut w = wah(&[pedal, 1.0, 0.0, 0.0, 0.0]);
            let mut b = sine(2, 9600, hz, 48000.0, 0.2);
            for chunk in 0..(9600 / 256) {
                let mut blk: Vec<Vec<f32>> = b.iter().map(|c| c[chunk * 256..(chunk + 1) * 256].to_vec()).collect();
                w.process(&mut blk, &ProcessContext::default());
                for (c, o) in b.iter_mut().zip(blk) {
                    c[chunk * 256..(chunk + 1) * 256].copy_from_slice(&o);
                }
            }
            assert!(all_finite(&b));
            rms(&b[0][4800..])
        };
        // The pedal down boosts near 400 Hz. The pedal up boosts near 2400 Hz.
        assert!(energy(0.0, 400.0) > energy(1.0, 400.0));
        assert!(energy(1.0, 2400.0) > energy(0.0, 2400.0));
    }

    #[test]
    fn lfo_and_auto_extremes_finite() {
        let mut w = wah(&[0.3, 1.0, 8.0, 1.0, -40.0]);
        for _ in 0..50 {
            let mut b = sine(2, 128, 700.0, 48000.0, 1.0);
            w.process(&mut b, &ProcessContext::default());
            assert!(all_finite(&b));
            assert!(peak(&b) < 10.0);
        }
    }
}
