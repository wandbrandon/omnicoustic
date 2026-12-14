//! Combo amp effect.
//!
//! Parameters: `[1]` mix, `[3]` drive in dB (−30..30), `[4]` bass, `[5]`
//! mid, `[6]` treble (each −1..1, mapped to 0..1).
//!
//! Path: the tone stack, 4× oversampling with the pre-gain ramp and the
//! drive curve, decimation, the cabinet (a dB curve sampled on `2n+1`
//! points, a least-squares FIR made minimum phase by the cepstral method,
//! then convolved), the post-gain, then the mix with the dry input.

use crate::reverb_synth::design_filters;
use crate::{AudioEffect, EffectKind, EffectSetup, ProcessContext, param};
use dsp::math::db_to_gain;
use dsp::math::lerp;
use dsp::math::{clamp_nan_low, exp_fitted};
use dsp::resample::oversampler::OversamplerX4;
use dsp::signal::ramp::{Exp, Linear};
use dsp::signal::ramped::{mix_in, mul};

/// The cabinet magnitude curve `(Hz, dB)`.
pub const CABINET_CURVE: [(f32, f32); 9] = [
    (10.0, -40.0),
    (60.0, -20.0),
    (140.0, 6.0),
    (200.0, 0.0),
    (1600.0, -8.0),
    (2500.0, -12.0),
    (6000.0, -15.0),
    (8000.0, -30.0),
    (13000.0, -60.0),
];

/// The amp's drive curve on the oversampled signal: `x` clamped to ±40,
/// `e1 = exp(−0.75·√|x|)`, `e3 = exp(−x·(e1 + 1) − x)`, and the output
/// `(1 − e3) / (1 + exp(−2x))`.
pub fn drive_curve(v: f32) -> f32 {
    let x = v.clamp(-40.0, 40.0);
    let a = x.abs();
    let arg = a.sqrt() * -0.75;
    let e1 = exp_fitted(arg);
    let e3 = exp_fitted(-x * (e1 + 1.0) - x);
    let den = exp_fitted(x * -2.0) + 1.0;
    (1.0 - e3) / den
}

/// The bilinear 3rd-order tone stack (`c` = 2·fs), in the
/// build's order of products and sums (five of them fused), normalised by
/// `1/a0`. Returns `(b, a)` with `a[0] = 1` up to that rounding.
#[expect(
    clippy::too_many_arguments,
    reason = "the routine's inputs, passed one by one as the trial's routine takes them"
)]
pub fn tone_stack(
    c1: f64,
    c2: f64,
    c3: f64,
    ra: f64,
    rb: f64,
    rc: f64,
    rd: f64,
    r4: f64,
    fs: f64,
) -> ([f64; 4], [f64; 4]) {
    let d0 = c3 * rd;
    let d17 = rc * d0;
    let d20 = c2 * d17;
    let d22 = c1 * (rb * d20);
    let d18 = ra * d0;
    let d21 = c1 * (c2 * (rc * d18));
    let d23 = c1 * (r4 * d20);
    let d30 = d23 + (d22 + d21);
    let d16 = c3 * r4;
    let d24 = c1.mul_add(d17, c2 * (c1 * (rd * r4)));
    let d25 = c1 * d18;
    let d26 = c1 * (rb * d16);
    let d19 = d26 + (d25 + d24);
    let c2ra = c2 * ra;
    let d18 = (c1 * c2ra) * rc;
    let d29 = c2 * rc;
    let d19b = c1 * (rb * d29);
    let d28 = c1 * (rb * d0);
    let d27 = d28 + (d19b + (d18 + d19));
    let d22 = c1.mul_add(r4 * (c2 * (c3 * (ra * rc))), d22 + d23);
    let d9 = c2 * rd;
    let d31 = d21 + d22;
    let d21 = c1 * (rb * d9);
    let d23 = d26 + d24;
    let d24 = c1 * (d0 * r4);
    let d22 = d20 + (d24 + (d21 + d27));
    let d20 = d24 + (d25 + (d20 + d23));
    let d23 = c2 * (rc * d16);
    let d24b = c2 * (ra * rd);
    let d20 = (c2 * (c3 * rc)).mul_add(r4, d21 + d20);
    let d1 = c2 * r4;
    let d21 = c1 * (rb * d1);
    let d24b = c1 * d24b;
    let d22 = d24b + (d21 + d22);
    let d20 = d28 + d20;
    let d25 = c3 * (rc * (c1 * r4));
    let d2 = c1.mul_add((c3 * ra) * r4, d20);
    let d20 = c1 * (d29 * r4);
    let d15 = d20 + d22;
    let d2 = d18 + (d24b + (d21 + (d25 + (d20 + d2))));
    let d18 = d19b + d2;
    let d13 = c2ra * r4;
    let d2 = rb * d23;
    let d4 = c1 * rb;
    let d3 = c1.mul_add(ra, d4) + d16;
    let d5 = c1 * rc;
    let d4 = d0 + (d29 + (d4 + d5));
    let d3 = d5 + d3;
    let d5 = c1 * rd;
    let d11 = d5 + d4;
    let d3 = d5 + (d9 + d3);
    let d0 = d0 + (d1 + d3);
    let d10 = c1 * d2;
    // b3, b2, b1 and a3, a2, a1.
    let (b3, b2, b1) = (d10 + d30, d25 + d15, d9 + d11);
    let (a3, a2, a1) = (d10 + d31, c1.mul_add(d13, d18), d29 + d0);
    let c = fs + fs;
    let num = |p3: f64, p2: f64, p1: f64| {
        let t = p3 * c;
        let t3 = (p3 * 3.0) * c;
        [
            ((-p2 - t).mul_add(c, -p1)) * c,
            ((p2 + t3).mul_add(c, -p1)) * c,
            ((p2 - t3).mul_add(c, p1)) * c,
            ((t - p2).mul_add(c, p1)) * c,
        ]
    };
    let mut b = num(b3, b2, b1);
    let t = a3 * c;
    let t3 = (a3 * 3.0) * c;
    let mut a = [
        ((-a2 - t).mul_add(c, -a1)).mul_add(c, -1.0),
        ((a2 + t3).mul_add(c, -a1)).mul_add(c, -3.0),
        ((a2 - t3).mul_add(c, a1)).mul_add(c, -3.0),
        ((t - a2).mul_add(c, a1)).mul_add(c, -1.0),
    ];
    let inv = 1.0 / a[0];
    for v in &mut b {
        *v *= inv;
    }
    let inv = 1.0 / a[0];
    for v in &mut a {
        *v *= inv;
    }
    (b, a)
}

/// The tone stack's models: a pass-through and two component sets (stored
/// 0, 1 and 2). The amp uses the second set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToneStackModel {
    Bypass,
    First,
    Second,
}

/// The tone stack for pot positions 0..1 and `model`. Returns `(b, a)`.
pub fn tone_stack_design(model: ToneStackModel, bass: f64, mid: f64, treble: f64, fs: f64) -> ([f64; 4], [f64; 4]) {
    let l = if bass < 0.5 {
        (bass + bass) * 0.1
    } else {
        let x = (bass + -0.5) * 0.9;
        x + x + 0.1
    };
    let l = if 0.005 <= l { l } else { 0.005 };
    let m = if 0.005 <= mid { mid } else { 0.005 };
    let t = if 0.005 <= treble { treble } else { 0.005 };
    let (rc, rd, c2, c3) = match model {
        ToneStackModel::Bypass => return ([1.0, 0.0, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0]),
        ToneStackModel::Second => (l * 250.0 * 1000.0, m * 10.0, 1.0000000000000001e-7_f64, 4.7000000000000004e-8_f64),
        ToneStackModel::First => (l * 1000000.0 + (1.0 - m) * 25.0 * 1000.0, m * 25.0, 2.0e-8_f64, 2.0e-8_f64),
    };
    tone_stack(2.5e-10_f64, c2, c3, (1.0 - t) * 250.0 * 1000.0, t * 250.0 * 1000.0, rc, rd * 1000.0, 5.6e4_f64, fs)
}

/// The tone stack state: the design's `a` and `b`, seven doubles per
/// channel (y1, y2, y3, x1, x2, x3 and an injection input) and the rate the
/// state was made at.
#[derive(Clone, Debug)]
pub struct ToneStack {
    pub(crate) a: [f64; 4],
    pub(crate) b: [f64; 4],
    pub(crate) state: Vec<f64>,
    pub(crate) fs: f64,
}

impl ToneStack {
    /// The design for `channels`, in a fresh state.
    pub fn new(model: ToneStackModel, bass: f64, mid: f64, treble: f64, fs: f64, channels: usize) -> Self {
        let (b, a) = tone_stack_design(model, bass, mid, treble, fs);
        Self { a, b, state: vec![0.0; 7 * channels], fs }
    }

    /// Every state value below 1e-20 cleared, then per
    /// channel `x = fma(gain, in, inject·inj)` through the direct form,
    /// both sums fused in the build's order.
    pub fn filter(&mut self, gain: f64, inject: f64, buf: &mut [Vec<f32>]) {
        for v in &mut self.state {
            if v.abs() < 1e-20 {
                *v = 0.0;
            }
        }
        let (a, b) = (self.a, self.b);
        for (st, c) in self.state.as_chunks_mut::<7>().0.iter_mut().zip(buf.iter_mut()) {
            let inj = inject * st[6];
            let [mut y1, mut y2, mut y3, mut x1, mut x2, mut x3] = [st[0], st[1], st[2], st[3], st[4], st[5]];
            for s in c.iter_mut() {
                let x = gain.mul_add(*s as f64, inj);
                let fwd = b[3].mul_add(x3, b[2].mul_add(x2, b[0].mul_add(x, x1 * b[1])));
                let back = a[3].mul_add(y3, a[1].mul_add(y1, y2 * a[2]));
                let y = fwd - back;
                *s = y as f32;
                (y3, y2, y1) = (y2, y1, y);
                (x3, x2, x1) = (x2, x1, x);
            }
            st[..6].copy_from_slice(&[y1, y2, y3, x1, x2, x3]);
        }
    }
}

/// Converts `h` in place to the minimum-phase filter with the same
/// magnitude response, by the real cepstrum: with `X` the spectrum of `h`
/// (zero-padded to a power of two at least 5× its length),
/// `c = IFFT(ln |X|)` folded onto its causal half (doubled for
/// 0 < k < n/2, cleared beyond), and `h_min = IFFT(exp(FFT(c)))`.
pub fn minimum_phase(h: &mut [f32]) {
    use rustfft::{FftPlanner, num_complex::Complex};
    let n = (h.len() * 5).next_power_of_two().max(16);
    let mut planner = FftPlanner::<f32>::new();
    let (forward, inverse) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
    let mut x: Vec<Complex<f32>> = (0..n).map(|k| Complex::new(h.get(k).copied().unwrap_or(0.0), 0.0)).collect();
    forward.process(&mut x);
    for v in &mut x {
        *v = Complex::new(0.5 * v.norm_sqr().ln(), 0.0);
    }
    inverse.process(&mut x);
    let half = n / 2;
    for (k, v) in x.iter_mut().enumerate() {
        let fold = match k {
            0 => 1.0,
            k if k < half => 2.0,
            k if k == half => 1.0,
            _ => 0.0,
        };
        *v = Complex::new(v.re * fold / n as f32, 0.0);
    }
    forward.process(&mut x);
    for v in &mut x {
        *v = v.exp();
    }
    inverse.process(&mut x);
    for (out, v) in h.iter_mut().zip(&x) {
        *out = v.re / n as f32;
    }
}

/// The cabinet curve at `f` Hz, extrapolating the end segments, with each
/// segment interpolated in log frequency (knots and `f` clamped to
/// 1e-10..1e10).
fn curve_db(f: f32) -> f32 {
    let c = &CABINET_CURVE;
    let mut i = 0;
    while i + 2 < c.len() && c[i + 1].0 <= f {
        i += 1;
    }
    let clamp = |v: f32| v.max(1e-10).min(1e10);
    let (x0, y0) = c[i];
    let (x1, y1) = c[i + 1];
    let (x0, x1) = (clamp(x0), clamp(x1));
    let span = (x1 / x0).ln();
    let t = if 1e-30 < span { (clamp(f) / x0).ln() / span } else { 1.0 };
    lerp(y0, y1, t)
}

/// The frequency grid and gains for rate `fs`: `n = round((fs/44100)·172)` (rounded half away from zero) and the curve at `2n + 1`
/// points from 0 to fs/2, clamped to −200..20 dB and made gains.
pub fn cabinet_grid(fs: f32) -> (Vec<f32>, Vec<f32>) {
    let m = ((fs / 44100.0) * 172.0).round() as u32 * 2;
    let mut freqs = Vec::with_capacity(m as usize + 1);
    let mut gains = Vec::with_capacity(m as usize + 1);
    for k in 0..=m {
        let f = ((fs * 0.5) * k as f32) / m as f32;
        let db = clamp_nan_low(curve_db(f), -200.0, 20.0);
        freqs.push(f);
        gains.push(db_to_gain(db));
    }
    (freqs, gains)
}

/// The cabinet impulse response for rate `fs`: the order-`2n` least-squares
/// filter on [`cabinet_grid`], then its minimum-phase version.
///
/// # Panics
///
/// Only on a bug here: the cabinet's fixed table always gives the filter
/// design a valid grid and spectrum.
pub fn cabinet_ir(fs: f32) -> Vec<f32> {
    let (freqs, gains) = cabinet_grid(fs);
    let mut h = design_filters(fs, freqs.len() - 1, &freqs, &[gains])
        .expect("the cabinet's fixed table of frequencies and gains")
        .remove(0);
    minimum_phase(&mut h);
    h
}

struct Data {
    channels: usize,
    block: usize,
    mix: f32,
    drive: f32,
    tone: ToneStack,
}

/// The cabinet as the effect keeps it: built for a rate and a channel
/// count, each channel through the one impulse. A direct convolution, since
/// [`crate::mtconvolver`] takes only whole blocks and the effects are called
/// with shorter ones.
struct Cabinet {
    fs: f32,
    channels: usize,
    ir: Vec<f32>,
    /// Per channel the last `ir.len()` inputs, newest first.
    hist: Vec<Vec<f32>>,
}

impl Cabinet {
    fn new(fs: f32, channels: usize, ir: Vec<f32>) -> Self {
        let hist = vec![vec![0.0; ir.len()]; channels];
        Self { fs, channels, ir, hist }
    }

    /// `out` = the impulse convolved with `wet`, channel by channel.
    fn run(&mut self, wet: &[Vec<f32>], out: &mut [Vec<f32>]) {
        let n = self.ir.len();
        for ((h, x), o) in self.hist.iter_mut().zip(wet).zip(out.iter_mut()) {
            for (v, y) in x.iter().zip(o.iter_mut()) {
                h.copy_within(0..n - 1, 1);
                h[0] = *v;
                *y = self.ir.iter().zip(h.iter()).fold(0.0, |acc, (a, b)| acc + a * b);
            }
        }
    }

    fn clear(&mut self) {
        for h in &mut self.hist {
            h.fill(0.0);
        }
    }
}

pub struct ComboAmpEffect {
    data: Data,
    /// Built for the Data's rate and channel count.
    cabinet: Cabinet,
    drive_s: Linear,
    pre_s: Exp,
    post_s: Exp,
    dry_s: Linear,
    wet_s: Linear,
    os: OversamplerX4,
    meter: [f32; 2],
    /// The block's input for the dry mix, the channels at four times the
    /// rate, and the amplifier's output before the cabinet.
    dry: crate::kept::Kept,
    up: crate::kept::Kept,
    wet: crate::kept::Kept,
}

impl std::fmt::Debug for ComboAmpEffect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComboAmpEffect").finish_non_exhaustive()
    }
}

impl ComboAmpEffect {
    /// Installed with no previous Data: the ramps jump.
    pub fn new(setup: &EffectSetup, p: &[f32]) -> Self {
        let (fs, nch) = (setup.sample_rate, setup.channels);
        let mut c = Self {
            data: Self::data(setup, p, Self::tone(setup, p)),
            cabinet: Cabinet::new(fs, nch, cabinet_ir(fs)),
            drive_s: Linear::default(),
            pre_s: Exp::default(),
            post_s: Exp::default(),
            dry_s: Linear::default(),
            wet_s: Linear::default(),
            os: OversamplerX4::new(nch),
            meter: [0.0; 2],
            dry: crate::kept::Kept::new(nch, setup.block_size),
            up: crate::kept::Kept::new(nch, 4 * setup.block_size),
            wet: crate::kept::Kept::new(nch, setup.block_size),
        };
        c.install(0.0);
        c
    }

    /// A fresh tone stack from the slot's parameters.
    fn tone(setup: &EffectSetup, p: &[f32]) -> ToneStack {
        let pot = |v: f32| clamp_nan_low((v + 1.0) * 0.5, 0.0, 1.0);
        ToneStack::new(
            ToneStackModel::Second,
            pot(param(p, 4)) as f64,
            pot(param(p, 5)) as f64,
            pot(param(p, 6)) as f64,
            setup.sample_rate as f64,
            setup.channels,
        )
    }

    fn data(setup: &EffectSetup, p: &[f32], tone: ToneStack) -> Data {
        Data {
            channels: setup.channels,
            block: setup.block_size,
            mix: clamp_nan_low(param(p, 1), 0.0, 1.0),
            drive: clamp_nan_low(param(p, 3), -30.0, 30.0),
            tone,
        }
    }

    /// The ramps toward the Data's values: dry and wet over `n` samples,
    /// the drive over `n·|Δ|/30` blocks.
    fn install(&mut self, n: f32) {
        let d = &self.data;
        self.drive_s.set(d.drive, (n * ((self.drive_s.value - d.drive).abs() / 30.0)) / d.block as f32);
        self.dry_s.set(1.0 - d.mix, n);
        self.wet_s.set(d.mix, n);
    }

    /// Process up to the cabinet: the tone stack (gain 1, no
    /// injection), the drive step and the pre/post targets over one block,
    /// 4× up, the pre-gain, the drive curve, down. Returns the amp's output
    /// (the cabinet's input) and the dry input.
    /// The amplifier before its cabinet: `buf` through the tone stack and
    /// the driven stage into `self.wet`, its input kept in `self.dry`.
    fn amp(&mut self, buf: &mut [Vec<f32>]) {
        let d = &mut self.data;
        assert_eq!(buf.len(), d.channels, "combo amp: channel count");
        self.dry.copy(buf);
        d.tone.filter(1.0, 0.0, buf);
        let drive = self.drive_s.next();
        let gain = db_to_gain(drive);
        let pre = gain * 10.0;
        self.pre_s.set(pre, d.block as f32);
        let p = if drive > 6.0 { 6.0 } else { drive };
        let p = if drive < 0.0 { drive } else { p };
        let post = db_to_gain(-p);
        self.post_s.set(post, d.block as f32);
        let frames = buf.first().map_or(0, Vec::len);
        self.up.zeros(buf.len(), 4 * frames);
        let up = &mut self.up.0;
        for (ch, (c, u)) in buf.iter().zip(up.iter_mut()).enumerate() {
            self.os.upsample(ch, c, u);
        }
        mul(up, &mut self.pre_s);
        for u in up.iter_mut() {
            for v in u.iter_mut() {
                *v = drive_curve(*v);
            }
        }
        self.wet.zeros(buf.len(), frames);
        let wet = &mut self.wet.0;
        for (ch, (u, w)) in up.iter().zip(wet.iter_mut()).enumerate() {
            self.os.downsample(ch, u, w);
        }
    }

    /// Process after the cabinet: the post-gain, the wet ramp, the dry input
    /// added, then the meters (the min and max over the channels, from 0).
    fn mix(&mut self, buf: &mut [Vec<f32>], dry: &[Vec<f32>]) {
        mul(buf, &mut self.post_s);
        mul(buf, &mut self.wet_s);
        mix_in(buf, dry, &mut self.dry_s);
        let (mut mn, mut mx) = (0.0f32, 0.0f32);
        for c in buf.iter() {
            if let Some(&first) = c.first() {
                let (cmin, cmax) =
                    c.iter().fold((first, first), |(a, b), &v| (if v < a { v } else { a }, if v > b { v } else { b }));
                if cmin <= mn {
                    mn = cmin;
                }
                if mx <= cmax {
                    mx = cmax;
                }
            }
        }
        self.meter = [mn, mx];
    }
}

impl AudioEffect for ComboAmpEffect {
    fn kind(&self) -> EffectKind {
        EffectKind::ComboAmp
    }

    /// The cabinet is rebuilt for a new rate or channel count and the
    /// oversampler for a new channel count; the tone state taken over when its size and rate match; the drive
    /// ramps over `round(0.1·fs)·|Δ|/30` blocks, dry and wet over 0.1 s,
    /// when replacing.
    fn prepare(&mut self, setup: &EffectSetup, p: &[f32]) {
        let (fs, nch) = (setup.sample_rate, setup.channels);
        let mut tone = Self::tone(setup, p);
        if self.os.channels() != nch {
            self.os = OversamplerX4::new(nch);
        }
        let old = &mut self.data.tone;
        if old.state.len() == tone.state.len() && old.fs == tone.fs {
            tone.state = std::mem::take(&mut old.state);
        }
        if !(self.cabinet.fs == fs && self.cabinet.channels == nch) {
            self.cabinet = Cabinet::new(fs, nch, cabinet_ir(fs));
        }
        self.data = Self::data(setup, p, tone);
        self.install((fs as f64 * 0.1) as i32 as f32);
    }

    /// `Self::amp`, the cabinet (written over `buf`),
    /// `Self::mix`.
    fn process(&mut self, buf: &mut [Vec<f32>], _: &ProcessContext) {
        self.amp(buf);
        self.cabinet.run(&self.wet.0, buf);
        let dry = std::mem::take(&mut self.dry);
        self.mix(buf, &dry.0);
        self.dry = dry;
    }

    /// Clears the tone state, the oversampler and the cabinet.
    fn reset(&mut self) {
        self.data.tone.state.fill(0.0);
        self.cabinet.clear();
        self.os.reset();
    }

    fn meters(&self) -> [f32; 4] {
        [self.meter[0], self.meter[1], -100.0, -100.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn drive_curve_is_bounded_and_odd_ish() {
        for i in -400..400 {
            let x = i as f32 * 0.1;
            let y = drive_curve(x);
            // Asymmetric: positive side -> 1 (tanh-like). The negative side
            // tends to -exp(-x * exp(-0.75*sqrt|x|)), whose minimum is -e^(4e^-2) = -2.62 at x = -64/9.
            assert!(y.is_finite() && (-2.7..=1.0 + 1e-6).contains(&y), "{x} {y}");
        }
        assert!(drive_curve(0.0).abs() < 1e-7);
        assert!((drive_curve(0.01) - 0.015).abs() < 1e-3);
    }

    #[test]
    fn tone_stack_is_stable_with_finite_gain() {
        for (b, m, t) in [(0.0, 0.0, 0.0), (0.5, 0.5, 0.5), (1.0, 1.0, 1.0)] {
            let (num, den) = tone_stack_design(ToneStackModel::Second, b, m, t, 48000.0);
            // Normalised by multiplying with 1/den0, as in the original.
            assert!((den[0] - 1.0).abs() < 1e-15);
            let g1k = {
                let w = std::f64::consts::TAU * 1000.0 / 48000.0;
                let ev = |c: &[f64; 4]| {
                    let (mut re, mut im) = (0.0, 0.0);
                    for (k, v) in c.iter().enumerate() {
                        re += v * (w * k as f64).cos();
                        im -= v * (w * k as f64).sin();
                    }
                    (re * re + im * im).sqrt()
                };
                ev(&num) / ev(&den)
            };
            assert!(g1k.is_finite() && g1k > 0.0 && g1k < 2.0, "{g1k}");
        }
    }

    #[test]
    fn cabinet_ir_is_minimum_phase_lowpass() {
        let ir = cabinet_ir(44100.0);
        assert_eq!(ir.len(), 345);
        // Minimum phase: the energy sits at the front.
        let e: f32 = ir.iter().map(|v| v * v).sum();
        let front: f32 = ir[..60].iter().map(|v| v * v).sum();
        assert!(front / e > 0.8, "{}", front / e);
        assert!(ir.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn effect_runs_and_mix_zero_is_dry() {
        let mut c = ComboAmpEffect::new(&EffectSetup::new(44100.0, 2), &[0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 0.0]);
        let mut b = sine(2, 2048, 220.0, 44100.0, 0.5);
        let r = b.clone();
        c.process(&mut b, &ProcessContext::default());
        for (x, y) in b[0].iter().zip(&r[0]) {
            assert!((x - y).abs() < 1e-6);
        }
        let mut c = ComboAmpEffect::new(&EffectSetup::new(44100.0, 2), &[0.0, 1.0, 0.0, 20.0, 0.5, 0.0, -0.5]);
        let mut b = sine(2, 8192, 220.0, 44100.0, 0.5);
        c.process(&mut b, &ProcessContext::default());
        assert!(all_finite(&b));
        assert!(peak(&b) < 4.0);
        assert!(rms(&b[0][4096..]) > 1e-3);
    }
}
