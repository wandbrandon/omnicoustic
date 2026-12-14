//! Parametric equalizer: band design, ramped coefficient updates and the
//! per-channel biquad cascade. Fuzz, Delay, ComboAmp, the parametric EQ
//! effect, the Clavinet EQ and the engine's string EQs use it.
//!
//! * design:   RBJ-cookbook sections, 17 band kinds
//! * set:      per-band ramps, frequency clamp fs/2.001
//! * transfer: takes over state and ramps when the band kinds match
//! * update:   one ramp step per 8-sample chunk; in the [`Form::Blocks`] form also
//!   the 4-sample block matrices
//! * process:  scalar cascade, or 4-sample blocks (in the blocks form, for a
//!   chunk 16-byte aligned and a block a multiple of 4)
//!
//! The two cascades keep separate states: a channel that switches between
//! them resumes the other's stale state.

use dsp::signal::ramp::{Exp, Linear};
use dsp::simd::level;
use fearless_simd::{dispatch, f32x4, prelude::*};
use fearless_simd_macros::simd;

pub use dsp::design::eq::{BandKind, Section, design};

/// One band request `{type, freq, gain, q, enabled}`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandSpec {
    pub kind: BandKind,
    pub(crate) freq_hz: f32,
    pub gain_db: f32,
    pub q: f32,
    pub(crate) enabled: bool,
}

impl BandSpec {
    pub const fn new(kind: BandKind, freq_hz: f32, gain_db: f32, q: f32) -> Self {
        Self { kind, freq_hz, gain_db, q, enabled: true }
    }
}

/// The request: master gain (linear), band list, and a flag that zeroes the
/// gain of kinds without a gain control.
#[derive(Clone, Debug, PartialEq)]
pub struct EqSpec {
    pub master_gain: f32,
    pub bands: Vec<BandSpec>,
    pub zero_gain_without_gain_control: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct BandState {
    kind: BandKind,
    freq: Exp,
    q: Exp,
    gain_db: Linear,
    gain: f32,
    dirty: bool,
}

#[derive(Clone, Debug, Default)]
struct Channel {
    master: Exp,
    gain: f32,
    dirty: bool,
    /// Section input history: `nbands + 1` pairs of `(x[n-2], x[n-1])`.
    state: Vec<[f32; 2]>,
    /// `[b1/b0, b2/b0, -a1/a0, -a2/a0]` per band.
    coefs: Vec<[f32; 4]>,
    bands: Vec<BandState>,
    /// The block cascade's state, 4 per band.
    block_state: Vec<[f32; 4]>,
    /// The block matrices, 8 rows of 4 per band.
    matrices: Vec<[[f32; 4]; 8]>,
}

/// How an equalizer runs its cascade, chosen when it is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// One sample at a time, section by section.
    Sequential,
    /// Four samples at a time through block matrices, where the slice allows.
    Blocks,
}

/// Multichannel parametric equalizer.
#[derive(Clone, Debug)]
pub struct ParametricEq {
    sample_rate: f32,
    /// Ramp time; every owner sets 1/70 s.
    pub(crate) smoothing_seconds: f32,
    form: Form,
    channels: Vec<Channel>,
}

/// `n·s + d` in every lane, with a single rounding (a fused multiply-add of
/// the vector `n` by the scalar `s`).
#[inline(always)]
fn fma_scalar<S: Simd>(d: f32x4<S>, n: f32x4<S>, s: f32) -> f32x4<S> {
    n.mul_add_precise(f32x4::splat(n.simd, s), d)
}

/// The 8×4 matrix that maps four inputs and the section's
/// four-word state to four outputs, for the section `g·(1 + b1·z⁻¹ +
/// b2·z⁻²) / (1 + a1·z⁻¹ + a2·z⁻²)` (`gb1 = b1·g`, `gb2 = g·b2`). Followed
/// lane by lane (the order fixes the rounding).
#[inline(always)]
fn block_matrix<S: Simd>(simd: S, g: f32, gb1: f32, gb2: f32, a1: f32, a2: f32) -> [[f32; 4]; 8] {
    let (na1, na2) = (-a1, -a2);
    let z = 0.0f32;
    let v = |lanes: [f32; 4]| f32x4::load_array(simd, lanes);
    let k = |x: f32| f32x4::splat(simd, x);
    let v4 = v([z, z, z, g]);
    let v6 = v([z, g, gb1, gb2]);
    let v7 = v([g, gb1, gb2, z]);
    let v0 = v([gb1, gb2, na1, na2]);
    let v1 = v([gb1, gb2, z, z]);
    let v5 = fma_scalar(v([z, z, g, gb1]), v4, na1);
    let v17 = fma_scalar(v([gb2, z, na2, z]), v0, na1);
    let v18 = fma_scalar(v5 * k(na1), v4, na2);
    let v6_20 = v6 + v18;
    let v18_22 = fma_scalar(v17 * k(na1), v0, na2);
    let v6_26 = fma_scalar(v6_20 * k(na1), v5, na2);
    let v2_27 = v7 + v6_26;
    let v2_30 = fma_scalar(v18_22 * k(na1), v17, na2);
    // The first four rows from (v5, v6_20, v2_27), transposed: each
    // `interleave` returns the low halves woven together, then the high halves.
    let (a, _) = k(z).interleave(v6_20);
    let (_, b) = v4.interleave(v6_20);
    let (c, d) = v5.interleave(v2_27);
    // The last four from (v1, v0, v17, v2_30, v18_22).
    let (e, _) = v1.interleave(v18_22);
    let (_, f) = v0.interleave(v18_22);
    let (h, l) = v17.interleave(v2_30);
    let (r0, r1) = a.interleave(c);
    let (r2, r3) = b.interleave(d);
    let (r4, r5) = e.interleave(h);
    let (r6, r7) = f.interleave(l);
    [r0, r1, r2, r3, r4, r5, r6, r7].map(fearless_simd::SimdBase::to_array)
}

/// One section's block: a product, then fused multiply-adds in a fixed order.
#[inline(always)]
fn block_input<S: Simd>(m: &[f32x4<S>; 8], x: f32x4<S>) -> f32x4<S> {
    let v = m[1] * x[2];
    let v = fma_scalar(v, m[0], x[3]);
    let v = fma_scalar(v, m[2], x[1]);
    fma_scalar(v, m[3], x[0])
}

#[inline(always)]
fn block_state<S: Simd>(m: &[f32x4<S>; 8], s: f32x4<S>) -> f32x4<S> {
    let v = m[5] * s[2];
    let v = fma_scalar(v, m[4], s[3]);
    let v = fma_scalar(v, m[6], s[1]);
    fma_scalar(v, m[7], s[0])
}

/// The next state: the last two outputs, then the last two inputs.
#[inline(always)]
fn next_state<S: Simd>(y: f32x4<S>, x: f32x4<S>) -> f32x4<S> {
    f32x4::load_array(y.simd, [y[2], y[3], x[2], x[3]])
}

/// A channel's block matrices and state in vectors.
#[inline(always)]
fn load_matrix<S: Simd>(simd: S, m: &[[f32; 4]; 8]) -> [f32x4<S>; 8] {
    m.map(|row| f32x4::load_array(simd, row))
}

/// How an equalizer's bands reach new values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ramp {
    /// Over the smoothing time.
    Smooth,
    /// At once.
    Jump,
}

impl ParametricEq {
    /// An equalizer in the [`Form::Sequential`] form.
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        Self::with_form(sample_rate, channels, Form::Sequential)
    }

    /// An equalizer in the given form.
    pub fn with_form(sample_rate: f32, channels: usize, form: Form) -> Self {
        Self { sample_rate, smoothing_seconds: 0.014285714_f32, form, channels: vec![Channel::default(); channels] }
    }

    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    /// One spec for every channel: the channels and their band lists are
    /// resized (histories cleared where the band count changes), then set
    /// per channel. The values ramp only for [`Ramp::Smooth`]
    /// and no channel or band count changed.
    ///
    /// # Panics
    ///
    /// When `channels` is 100 or more.
    pub fn configure(&mut self, sample_rate: f32, channels: usize, spec: &EqSpec, ramp: Ramp) {
        let smooth = ramp == Ramp::Smooth;
        self.sample_rate = sample_rate;
        assert!(channels < 100, "parametric_equalizer: channel count");
        let mut smooth = smooth && self.channels.len() == channels;
        self.channels.resize(channels, Channel::default());
        let n = spec.bands.iter().filter(|b| b.enabled).count();
        let blocks = self.form == Form::Blocks;
        for ch in &mut self.channels {
            let old = ch.bands.len();
            ch.bands.resize(n, BandState::default());
            ch.state.resize(n + 1, [0.0; 2]);
            ch.coefs.resize(n, [0.0; 4]);
            if blocks {
                ch.block_state.resize(n, [0.0; 4]);
                ch.matrices.resize(n, [[0.0; 4]; 8]);
            }
            if n != old {
                ch.state.fill([0.0; 2]);
                ch.block_state.fill([0.0; 4]);
            }
            smooth &= n == old;
        }
        for c in 0..channels {
            self.set(c, spec, smooth);
        }
    }

    /// Sets channel `c`'s targets from `spec`.
    fn set(&mut self, c: usize, spec: &EqSpec, smooth: bool) {
        let steps = if smooth { ((self.sample_rate * self.smoothing_seconds) * 0.125) as u32 as f32 } else { 0.0 };
        let nyq = (self.sample_rate as f64 / 2.001) as f32;
        let ch = &mut self.channels[c];
        ch.master.set(spec.master_gain, steps);
        ch.dirty = true;
        for (b, s) in ch.bands.iter_mut().zip(spec.bands.iter().filter(|b| b.enabled)) {
            let f = if s.freq_hz > nyq { nyq } else { s.freq_hz };
            let g = if spec.zero_gain_without_gain_control && !s.kind.has_gain_control() { 0.0 } else { s.gain_db };
            b.kind = s.kind;
            b.freq.set(f, steps);
            b.gain_db.set(g, steps);
            b.q.set(s.q, steps);
            b.dirty = true;
        }
    }

    /// When the rates match and every channel the two share
    /// has the same band kinds, this EQ takes over `old`'s histories and
    /// coefficients (the two swap them) and each band ramps from `old`'s
    /// values to its own targets (over the smoothing time for [`Ramp::Smooth`]). A
    /// band whose values all match `old`'s and neither is dirty stays
    /// clean. Returns whether it transferred.
    pub fn transfer_from(&mut self, old: &mut ParametricEq, ramp: Ramp) -> bool {
        let smooth = ramp == Ramp::Smooth;
        if self.sample_rate != old.sample_rate {
            return false;
        }
        let n = self.channels.len().min(old.channels.len());
        for c in 0..n {
            let (a, b) = (&self.channels[c].bands, &old.channels[c].bands);
            if a.len() != b.len() || a.iter().zip(b).any(|(x, y)| x.kind != y.kind) {
                return false;
            }
        }
        let steps = if smooth { ((self.sample_rate * self.smoothing_seconds) * 0.125) as u32 as f32 } else { 0.0 };
        for (ch, o) in self.channels.iter_mut().zip(old.channels.iter_mut()).take(n) {
            std::mem::swap(&mut ch.state, &mut o.state);
            std::mem::swap(&mut ch.coefs, &mut o.coefs);
            std::mem::swap(&mut ch.block_state, &mut o.block_state);
            std::mem::swap(&mut ch.matrices, &mut o.matrices);
            ch.dirty = true;
            for (b, ob) in ch.bands.iter_mut().zip(&o.bands) {
                let same = !ob.dirty
                    && !b.dirty
                    && b.kind == ob.kind
                    && b.freq.value == ob.freq.value
                    && b.q.value == ob.q.value
                    && b.gain_db.value == ob.gain_db.value
                    && b.gain == ob.gain;
                b.dirty = !same;
                let (f, q, g) = (b.freq.target, b.q.target, b.gain_db.target);
                b.freq.set(ob.freq.value, 0.0);
                b.freq.set(f, steps);
                b.q.set(ob.q.value, 0.0);
                b.q.set(q, steps);
                b.gain_db.set(ob.gain_db.value, 0.0);
                b.gain_db.set(g, steps);
                ch.dirty = true;
            }
        }
        true
    }

    /// Clears the section histories.
    pub fn reset(&mut self) {
        for ch in &mut self.channels {
            ch.state.fill([0.0; 2]);
            ch.block_state.fill([0.0; 4]);
        }
    }

    /// One ramp step for every dirty band, then the
    /// coefficient (and, with `blocks`, block matrix) and gain
    /// recomputation.
    #[inline(always)]
    fn update<S: Simd>(simd: S, sample_rate: f32, blocks: bool, ch: &mut Channel) {
        ch.gain = ch.master.next();
        let mut any = false;
        for i in 0..ch.bands.len() {
            let b = &mut ch.bands[i];
            if b.dirty {
                let f = b.freq.next();
                let g = b.gain_db.next();
                let q = b.q.next();
                let s = design(b.kind, f / (sample_rate * 0.5), q, g);
                ch.coefs[i] = [s.b1, s.b2, -s.a1, -s.a2];
                b.gain = s.gain;
                if blocks {
                    // The first section carries the master gain.
                    let k = if i == 0 { s.gain * ch.gain } else { s.gain };
                    ch.matrices[i] = block_matrix(simd, k, s.b1 * k, k * s.b2, s.a1, s.a2);
                }
                b.dirty = b.freq.count != 0 || b.gain_db.count != 0 || b.q.count != 0;
                any |= b.dirty;
            }
            ch.gain *= b.gain;
        }
        ch.dirty = any;
    }

    /// The scalar cascade on one chunk.
    fn cascade(ch: &mut Channel, x: &mut [f32]) {
        let nb = ch.coefs.len();
        if ((x[0].abs()) as f64) < 1.0e-5 {
            for s in &mut ch.state {
                if s[0].abs() + s[1].abs() < 1.0e-20 {
                    *s = [0.0; 2];
                }
            }
        }
        for v in x.iter_mut() {
            let mut sig = *v;
            for i in 0..nb {
                let k = ch.coefs[i];
                let [x2, x1] = ch.state[i];
                let [y2, y1] = ch.state[i + 1];
                let t = k[1].mul_add(x2, k[0].mul_add(x1, sig));
                ch.state[i] = [x1, sig];
                sig = t + (k[2] * y1 + k[3] * y2);
            }
            let last = ch.state[nb];
            ch.state[nb] = [last[1], sig];
            *v = sig * ch.gain;
        }
    }

    /// The last `r < 4` frames through every section, on the block
    /// cascade's own state: the frames padded with zeros to a block, of
    /// whose outputs the first `r` are exact (each lane depends only on
    /// earlier ones), and the state taken at frame `r` from the old state
    /// followed by this block's inputs and outputs.
    #[inline(always)]
    fn block_tail<S: Simd>(simd: S, ch: &mut Channel, x: &mut [f32]) {
        let r = x.len();
        let mut padded = [0.0; 4];
        padded[..r].copy_from_slice(x);
        let mut lanes = f32x4::load_array(simd, padded);
        for (m, s) in ch.matrices.iter().zip(ch.block_state.iter_mut()) {
            let m = load_matrix(simd, m);
            let y = block_input(&m, lanes) + block_state(&m, f32x4::load_array(simd, *s));
            let outputs = [s[0], s[1], y[0], y[1], y[2], y[3]];
            let inputs = [s[2], s[3], lanes[0], lanes[1], lanes[2], lanes[3]];
            *s = [outputs[r], outputs[r + 1], inputs[r], inputs[r + 1]];
            lanes = y;
        }
        x.copy_from_slice(&lanes.as_array()[..r]);
    }

    /// The block cascade on one chunk: the sections two at a time over the
    /// whole blocks of 4, the remaining frames through
    /// [`Self::block_tail`], then the flush of tiny states.
    #[inline(always)]
    fn block_cascade<S: Simd>(simd: S, ch: &mut Channel, x: &mut [f32]) {
        let nb = ch.matrices.len();
        let mut b = 0;
        while b < nb {
            let m0 = load_matrix(simd, &ch.matrices[b]);
            let mut s0 = f32x4::load_array(simd, ch.block_state[b]);
            if b + 1 < nb {
                let m1 = load_matrix(simd, &ch.matrices[b + 1]);
                let mut s1 = f32x4::load_array(simd, ch.block_state[b + 1]);
                for blk in x.as_chunks_mut::<4>().0 {
                    let xin = f32x4::from_slice(simd, blk);
                    let y0 = block_input(&m0, xin) + block_state(&m0, s0);
                    let mut y1 = block_state(&m1, s1);
                    s0 = next_state(y0, xin);
                    y1 = fma_scalar(y1, m1[0], y0[3]);
                    y1 = fma_scalar(y1, m1[1], y0[2]);
                    y1 = fma_scalar(y1, m1[2], y0[1]);
                    y1 = fma_scalar(y1, m1[3], y0[0]);
                    s1 = next_state(y1, y0);
                    y1.store_slice(blk);
                }
                ch.block_state[b] = s0.to_array();
                ch.block_state[b + 1] = s1.to_array();
                b += 2;
            } else {
                for blk in x.as_chunks_mut::<4>().0 {
                    let xin = f32x4::from_slice(simd, blk);
                    let y = block_input(&m0, xin) + block_state(&m0, s0);
                    y.store_slice(blk);
                    s0 = next_state(y, xin);
                }
                ch.block_state[b] = s0.to_array();
                b += 1;
            }
        }
        let whole = x.len() / 4 * 4;
        if whole < x.len() {
            Self::block_tail(simd, ch, &mut x[whole..]);
        }
        let tiny = 1.0e-18_f32; // 1e-18
        if x[0].abs() < tiny {
            for v in ch.block_state.iter_mut().flatten() {
                // A NaN state is zeroed too.
                *v = dsp::signal::flush(*v, tiny);
            }
        }
    }

    /// Processes planar channels in place (each channel 16-byte aligned).
    pub fn process(&mut self, buf: &mut [Vec<f32>]) {
        for (c, x) in buf.iter_mut().enumerate().take(self.channels.len()) {
            self.process_channel(c, x);
        }
    }

    /// Processes channel `c` (no-op past the channel count), the slice
    /// starting 16-byte aligned.
    pub fn process_channel(&mut self, c: usize, x: &mut [f32]) {
        dispatch!(level(), simd => self.process_at(simd, c, x, true));
    }

    /// [`Self::process_channel`] at SIMD level `S`.
    #[simd]
    fn process_at<S: Simd>(&mut self, simd: S, c: usize, x: &mut [f32], aligned: bool) {
        let (fs, use_blocks) = (self.sample_rate, self.form == Form::Blocks);
        let Some(ch) = self.channels.get_mut(c) else { return };
        if ch.coefs.is_empty() {
            if ch.dirty {
                Self::update(simd, fs, use_blocks, ch);
            }
            if ch.gain != 1.0 {
                for v in x.iter_mut() {
                    *v *= ch.gain;
                }
            }
            return;
        }
        let n = x.len();
        let blocks = use_blocks && aligned;
        let mut pos = 0;
        while pos < n {
            let mut len = n - pos;
            if ch.dirty {
                Self::update(simd, fs, use_blocks, ch);
                if ch.dirty && len > 8 {
                    len = 8;
                }
            }
            if blocks {
                Self::block_cascade(simd, ch, &mut x[pos..pos + len]);
            } else {
                Self::cascade(ch, &mut x[pos..pos + len]);
            }
            pos += len;
        }
    }

    /// Magnitude response of channel `ch` at `hz` (analysis helper for tests).
    pub fn magnitude(&self, ch: usize, hz: f32) -> f32 {
        let c = &self.channels[ch];
        let w = std::f64::consts::PI * 2.0 * hz as f64 / self.sample_rate as f64;
        let z1 = (w.cos(), -w.sin());
        let z2 = ((2.0 * w).cos(), -(2.0 * w).sin());
        let mut m = c.gain as f64;
        for k in &c.coefs {
            let num = (1.0 + k[0] as f64 * z1.0 + k[1] as f64 * z2.0, k[0] as f64 * z1.1 + k[1] as f64 * z2.1);
            let den = (1.0 - k[2] as f64 * z1.0 - k[3] as f64 * z2.0, -k[2] as f64 * z1.1 - k[3] as f64 * z2.1);
            m *= (num.0.hypot(num.1)) / (den.0.hypot(den.1));
        }
        m as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eq_with(bands: Vec<BandSpec>) -> ParametricEq {
        let mut eq = ParametricEq::new(48000.0, 1);
        eq.configure(
            48000.0,
            1,
            &EqSpec { master_gain: 1.0, bands, zero_gain_without_gain_control: false },
            crate::eq::Ramp::Jump,
        );
        let mut b = vec![vec![0.0; 64]];
        eq.process(&mut b);
        eq
    }

    #[test]
    fn peak_has_its_gain_at_centre() {
        let eq = eq_with(vec![BandSpec::new(BandKind::Peak, 1000.0, 6.0, 1.0)]);
        let g = 20.0 * eq.magnitude(0, 1000.0).log10();
        assert!((g - 6.0).abs() < 0.05, "{g}");
        let g = 20.0 * eq.magnitude(0, 50.0).log10();
        assert!(g.abs() < 0.2, "{g}");
    }

    #[test]
    #[expect(clippy::approx_constant, reason = "a Q of 0.7071 as the presets store it, not 1/√2")]
    fn lowpass_and_highpass_shapes() {
        let lp = eq_with(vec![BandSpec::new(BandKind::LowPass, 1000.0, 0.0, 0.7071)]);
        assert!((lp.magnitude(0, 20.0) - 1.0).abs() < 1e-3);
        assert!(lp.magnitude(0, 10000.0) < 0.02);
        let hp = eq_with(vec![BandSpec::new(BandKind::HighPass, 1000.0, 0.0, 0.7071)]);
        assert!(hp.magnitude(0, 20.0) < 0.01);
        assert!((hp.magnitude(0, 15000.0) - 1.0).abs() < 0.01);
    }

    #[test]
    fn shelves_reach_their_gain() {
        let ls = eq_with(vec![BandSpec::new(BandKind::LowShelf, 300.0, 9.0, 0.7)]);
        assert!((20.0 * ls.magnitude(0, 20.0).log10() - 9.0).abs() < 0.1);
        let hs = eq_with(vec![BandSpec::new(BandKind::HighShelf, 3000.0, -9.0, 0.7)]);
        assert!((20.0 * hs.magnitude(0, 20000.0).log10() + 9.0).abs() < 0.3);
    }

    /// The block cascade cut into pieces of any length plays the same
    /// signal as in whole blocks. (Ramps step once per call, so they are
    /// left out: their pace depends on the piece lengths by design.)
    #[test]
    #[expect(clippy::approx_constant, reason = "a Q of 0.7071 as the presets store it, not 1/√2")]
    fn block_cascade_takes_any_piece_length() {
        let make = || {
            let mut eq = ParametricEq::with_form(48000.0, 1, Form::Blocks);
            let spec = EqSpec {
                master_gain: 0.8,
                bands: vec![
                    BandSpec::new(BandKind::Peak, 400.0, 9.0, 2.0),
                    BandSpec::new(BandKind::HighShelf, 5000.0, -9.0, 0.7),
                    BandSpec::new(BandKind::LowPass, 12000.0, 0.0, 0.7071),
                ],
                zero_gain_without_gain_control: false,
            };
            eq.configure(48000.0, 1, &spec, crate::eq::Ramp::Jump);
            eq
        };
        let input: Vec<f32> =
            (0..4096).map(|n| (n as f32 * 0.031).sin() * 0.5 + if n % 97 == 0 { 0.5 } else { 0.0 }).collect();
        let mut whole = vec![input.clone()];
        make().process(&mut whole);
        let mut eq = make();
        let mut pieces = Vec::new();
        let (mut pos, mut k) = (0, 0);
        while pos < input.len() {
            let len = [1, 3, 35, 2, 64, 7, 99, 5][k % 8].min(input.len() - pos);
            let mut piece = vec![input[pos..pos + len].to_vec()];
            eq.process(&mut piece);
            pieces.extend_from_slice(&piece[0]);
            pos += len;
            k += 1;
        }
        let gap = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
        // The scalar cascade on the same whole block: the rounding
        // difference between the two forms of the filter.
        let mut scalar = make();
        scalar.form = Form::Sequential;
        let mut plain = vec![input.clone()];
        scalar.process(&mut plain);
        let (cut, forms) = (gap(&whole[0], &pieces), gap(&whole[0], &plain[0]));
        assert!(cut <= forms, "cut {cut}, forms {forms}");
    }

    #[test]
    fn impulse_response_matches_magnitude_and_decays() {
        let mut eq = ParametricEq::new(48000.0, 1);
        eq.configure(
            48000.0,
            1,
            &EqSpec {
                master_gain: 0.5,
                bands: vec![BandSpec::new(BandKind::Peak, 2000.0, 12.0, 4.0)],
                zero_gain_without_gain_control: false,
            },
            crate::eq::Ramp::Jump,
        );
        let mut b = vec![vec![0.0; 48000]];
        b[0][0] = 1.0;
        eq.process(&mut b);
        assert!(b[0].iter().all(|v| v.is_finite()));
        assert!(b[0][47999].abs() < 1e-12);
        let dc: f32 = b[0].iter().sum();
        assert!((dc - 0.5).abs() < 1e-3, "{dc}");
    }

    #[test]
    fn ramped_reconfigure_moves_gradually() {
        let mut eq = ParametricEq::new(48000.0, 1);
        let mut spec = EqSpec {
            master_gain: 1.0,
            bands: vec![BandSpec::new(BandKind::Peak, 1000.0, 0.0, 1.0)],
            zero_gain_without_gain_control: false,
        };
        eq.configure(48000.0, 1, &spec, crate::eq::Ramp::Jump);
        let mut b = vec![vec![0.0; 16]];
        eq.process(&mut b);
        spec.bands[0].gain_db = 12.0;
        eq.configure(48000.0, 1, &spec, crate::eq::Ramp::Smooth);
        eq.process(&mut b);
        let mid = 20.0 * eq.magnitude(0, 1000.0).log10();
        assert!(mid > 0.0 && mid < 12.0, "{mid}");
        for _ in 0..200 {
            eq.process(&mut b);
        }
        // The last update designs with the value from *before* the final ramp
        // step (`next()` returns the old value, then the band goes clean), so
        // the band settles one ramp step short: 12 dB * (1 - 1/85).
        let end = 20.0 * eq.magnitude(0, 1000.0).log10();
        let steps = (eq.smoothing_seconds * 48000.0 * 0.125) as i32 as f32;
        assert!((end - 12.0 * (1.0 - 1.0 / steps)).abs() < 0.02, "{end}");
    }
}
