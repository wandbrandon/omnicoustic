//! Per-voice spatial diffusion.
//!
//! * Styles: named presets of {rate, scale (s), time points and
//!   coefficients as triples, jitter, seed}. The voice uses "default", the
//!   harp output "ultra" ([`Style::ultra`]).
//! * Per key, diffusion is enabled when the amount at the key exceeds
//!   0.01. The amount multiplies the scale; below 0.3 the coefficients are
//!   compressed (see [`Style::at_amount`]). The jitter is looked up at the
//!   key too (0.95 on most models, 0.7 at the Bechstein DG's E6). One
//!   channel per active mic at the sample rate, each with its own seed
//!   ([`mic_seed`]).
//! * [`design`]: per channel, a xorshift128 jitter of the sorted time
//!   points, the coefficient exponent from the jittered spans, integer
//!   delay pairs made monotone, latency = the largest delay.
//! * [`Lattice`]: the input enters a ring at the write counter, each pair
//!   {d1, d2, c, s} scatters two taps in place, the output is read
//!   `latency` samples back. A five-section filter (the voice's "default"
//!   style) takes a specialised form, also run with the planes as SIMD
//!   lanes: the sections sharing slot 0 folded, the output written at once
//!   ([`Lattice::tick`]).
//! * [`Fade`]: each plane is mono going in and one channel per mic coming
//!   out; the first 3 ms stay dry, then a 10 ms quarter-sine crossfade
//!   moves to the lattice output.

/// Style "default": five triples {time a, time b,
/// coefficient}, in units of `scale` seconds, jitter 0.95 (the voice
/// takes its jitter from the model instead).
pub const DEFAULT_VALUES: [f32; 15] = [0.0, 1.0, -0.3, 0.0, 0.9, 0.5, 0.0, 0.57, -0.5, 0.58, 0.8, 0.4, 0.85, 0.87, 0.1];
pub const DEFAULT_SCALE: f32 = 0.003;
pub const DEFAULT_JITTER: f32 = 0.95;
/// Dry time and crossfade time, seconds.
pub const FADE_DELAY: f32 = 0.003;
pub const FADE_TIME: f32 = 0.01;

/// Style "ultra": four triples, jitter 0.8, seed 3109 (+ the
/// channel index for further channels).
pub const ULTRA_VALUES: [f32; 12] = [0.0, 1.0, -0.3, 0.0, 0.1, 0.35, 0.2, 0.3, 0.35, 0.3, 0.7, 0.4];
pub const ULTRA_JITTER: f32 = 0.8;
pub const ULTRA_SEED: u32 = 0xc25;

/// Style "default"'s seed, 319 (the voice and the harp seed their mics
/// themselves; the trial's division diffuser starts from it).
pub const DEFAULT_SEED: u32 = 319;
/// Style "ultra"'s scale, seconds (the harp sets its own).
pub const ULTRA_SCALE: f32 = 0.04;

/// Style "dry": five triples, scale 0.004 s, jitter 0.9, seed 897
/// (the trial's table; unused by the piano).
pub const DRY_VALUES: [f32; 15] = [0.0, 1.2, -0.6, 0.41, 0.55, 0.2, 0.55, 1.0, 0.3, 0.55, 0.67, -0.5, 0.67, 0.89, 0.3];
pub const DRY_SCALE: f32 = 0.004;
pub const DRY_JITTER: f32 = 0.9;
pub const DRY_SEED: u32 = 897;

/// Style "heavy": four triples, scale 0.01 s, jitter 0.9, seed 274652
/// (the trial's table; unused by the piano).
pub const HEAVY_VALUES: [f32; 12] = [0.0, 1.0, -0.5, 0.0, 0.9, 0.1, 0.0, 0.57, -0.4, 0.58, 0.8, 0.6];
pub const HEAVY_SCALE: f32 = 0.01;
pub const HEAVY_JITTER: f32 = 0.9;
pub const HEAVY_SEED: u32 = 274_652;

/// A style at a key's amount.
#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    pub(crate) scale: f32,
    pub(crate) values: Vec<f32>,
    pub(crate) jitter: f32,
}

impl Style {
    /// A style of `values` (triples: time a, time b, coefficient) in units
    /// of `scale` seconds, its time points moved by up to `jitter` of
    /// their spans.
    pub fn new(scale: f32, values: Vec<f32>, jitter: f32) -> Self {
        Self { scale, values, jitter }
    }
}

impl Style {
    /// "default" at `amount` (looked up at the key): the scale
    /// times the amount; when `k = min(amount / 0.3, 1)` is below 1, every
    /// coefficient becomes `sign·|c|^(1/k)`, or 0 when `k < 0.001`.
    /// `jitter` is likewise looked up at the key.
    pub fn at_amount(amount: f32, jitter: f32) -> Self {
        let mut values = DEFAULT_VALUES.to_vec();
        let k = (amount / 0.3f32).min(1.0);
        if k < 1.0 {
            for c in values.iter_mut().skip(2).step_by(3) {
                *c = if (k as f64) < 0.001 { 0.0 } else { c.abs().powf(1.0 / k) * if *c < 0.0 { -1.0 } else { 1.0 } };
            }
        }
        Self { scale: DEFAULT_SCALE * amount, values, jitter }
    }
}

impl Style {
    /// "ultra" at `scale` seconds. The harp setup gives each mic
    /// `0.04 / max(mic gain, 1)` and the seed `ULTRA_SEED + mic`.
    pub fn ultra(scale: f32) -> Self {
        Self { scale, values: ULTRA_VALUES.to_vec(), jitter: ULTRA_JITTER }
    }
}

/// Rounded to the nearest integer, ties away from zero.
fn round_away(x: f32) -> i32 {
    x.round() as i32
}

/// The seed of one mic. `position` is the preset mic position, `axis` the
/// unturned direction, `model` the mic model (the ears count as 0),
/// `pattern` its table mix (the axis only counts when it is non-zero),
/// `key` the record key. The pickups take
/// `model·1111 − 11110000` as the mic part; the key term is added for
/// every mic. Each product is rounded ties away.
pub fn mic_seed(position: [f32; 3], axis: [f32; 3], model: MicModel, pattern: f32, key: f32) -> u32 {
    if model.is_pickup() {
        return (model.0 as i32)
            .wrapping_mul(0x457)
            .wrapping_sub(0xa98670)
            .wrapping_add(round_away(key * 100.0).wrapping_mul(100000)) as u32;
    }
    let model = if model.is_ear() { 0 } else { model.0 as i32 };
    let r = |v: f32, k: f32| round_away(v * k);
    let mut s = r(position[1], 100.0)
        .wrapping_mul(7)
        .wrapping_add(r(position[0], 100.0).wrapping_mul(0x2e1))
        .wrapping_add(r(position[2], 100.0))
        .wrapping_add(model.wrapping_mul(100));
    if pattern != 0.0 {
        s = s
            .wrapping_add(r(axis[2], 10.0).wrapping_mul(3))
            .wrapping_add(r(axis[0], 10.0).wrapping_mul(0x403))
            .wrapping_add(r(axis[1], 10.0).wrapping_mul(0x13));
    }
    s.wrapping_add(r(key, 100.0).wrapping_mul(100000)) as u32
}

/// One channel's filter: scattering pairs `(d1, d2, c, s)` and the
/// latency (largest delay; the record's write counter starts there).
#[derive(Debug, Clone, PartialEq)]
pub struct Filter {
    pub pairs: Vec<(u32, u32, f32, f32)>,
    pub latency: u32,
}

/// One channel's design at `rate` Hz: delays rounded ties away,
/// s = fma(−c, c, 1).
///
/// # Panics
///
/// Only on a bug here: the style's times are never NaN, because the jitter step is 0 where it
/// would be.
pub fn design(style: &Style, rate: f32, seed: u32) -> Filter {
    let mut rng = dsp::rng::Xorshift128::seeded(seed);
    let n = style.values.len() / 3;
    let mut times: Vec<f32> = (0..n).flat_map(|j| [style.values[3 * j], style.values[3 * j + 1]]).collect();
    let mut coef: Vec<f32> = (0..n).map(|j| style.values[3 * j + 2]).collect();
    let original = times.clone();
    let mut sorted = times.clone();
    // The times are the style's constants moved by a jitter step that is
    // 0 when it would be NaN, so they are never NaN.
    sorted.sort_by(|a, b| a.partial_cmp(b).expect("times are never NaN"));
    sorted.dedup();
    if sorted.len() >= 2 {
        let k = sorted.len();
        sorted.push((sorted[k - 1] + sorted[k - 1]) - sorted[k - 2]);
    }
    for u in 0..sorted.len().saturating_sub(1) {
        let r = rng.centred_f64() * 2.0;
        let mut f = (r * style.jitter as f64) as f32;
        let old = sorted[u];
        f = if u == 0 {
            0.0
        } else if f > 0.0 {
            f * (sorted[u + 1] - old)
        } else if f < 0.0 {
            f * (old - sorted[u - 1])
        } else {
            0.0
        };
        sorted[u] = f + old;
        for v in times.iter_mut().filter(|v| **v == old) {
            *v = sorted[u];
        }
    }
    for j in 1..n {
        let ratio = (times[2 * j + 1] - times[2 * j]) / (original[2 * j + 1] - original[2 * j]);
        let e = ratio.max(0.01).min(3.0);
        coef[j] = coef[j].abs().powf(e) * if coef[j] < 0.0 { -1.0 } else { 1.0 };
    }
    let k = style.scale * rate;
    let mut pairs: Vec<(u32, u32, f32, f32)> = (0..n)
        .map(|j| {
            (
                round_away(times[2 * j] * k).max(0) as u32,
                round_away(times[2 * j + 1] * k).max(0) as u32,
                coef[j],
                (-coef[j]).mul_add(coef[j], 1.0),
            )
        })
        .collect();
    // Tags: +(j+1) for d1, -(j+1) for d2, sorted with their times.
    let mut order: Vec<(f32, i32)> =
        (0..2 * n).map(|i| (times[i], if i % 2 == 0 { (i >> 1) as i32 + 1 } else { !((i >> 1) as i32) })).collect();
    order.sort_by(|a, b| a.0.partial_cmp(&b.0).expect("times are never NaN").then(a.1.cmp(&b.1)));
    let mut cur = 0u32;
    for (_, tag) in order {
        let p = if tag > 0 { tag - 1 } else { !tag } as usize;
        let slot = if tag > 0 { &mut pairs[p].0 } else { &mut pairs[p].1 };
        if tag < 0 && *slot <= cur {
            *slot = cur + 1;
            cur += 1;
        } else {
            if *slot < cur {
                *slot = cur;
            }
            cur = *slot;
        }
    }
    Filter { pairs, latency: cur }
}

use crate::mic_model::MicModel;
use dsp::signal::ring::Ring;
use fearless_simd::{f32x4, prelude::*};
use std::ops::{Add, Mul, Neg};

/// What a lattice carries per ring slot: one channel (`f32`), or the
/// planes of a voice side by side (`[f32; 4]`), which share one filter.
/// The lattice computes on its [`Sample::Vector`] at a SIMD level `S`.
pub trait Sample: Copy + Default {
    /// The sample in registers: `f32` itself, or an `f32x4`.
    type Vector<S: Simd>: Copy
        + Add<Output = Self::Vector<S>>
        + Mul<Output = Self::Vector<S>>
        + Neg<Output = Self::Vector<S>>;
    fn load<S: Simd>(simd: S, x: Self) -> Self::Vector<S>;
    fn store<S: Simd>(v: Self::Vector<S>) -> Self;
    fn splat<S: Simd>(simd: S, x: f32) -> Self::Vector<S>;
    /// `a · b + c`, fused.
    fn mul_add<S: Simd>(a: Self::Vector<S>, b: Self::Vector<S>, c: Self::Vector<S>) -> Self::Vector<S>;
}

impl Sample for f32 {
    type Vector<S: Simd> = f32;
    #[inline(always)]
    fn load<S: Simd>(_: S, x: Self) -> f32 {
        x
    }
    #[inline(always)]
    fn store<S: Simd>(v: f32) -> Self {
        v
    }
    #[inline(always)]
    fn splat<S: Simd>(_: S, x: f32) -> f32 {
        x
    }
    #[inline(always)]
    fn mul_add<S: Simd>(a: f32, b: f32, c: f32) -> f32 {
        a.mul_add(b, c)
    }
}

impl Sample for [f32; 4] {
    type Vector<S: Simd> = f32x4<S>;
    #[inline(always)]
    fn load<S: Simd>(simd: S, x: Self) -> f32x4<S> {
        f32x4::load_array(simd, x)
    }
    #[inline(always)]
    fn store<S: Simd>(v: f32x4<S>) -> Self {
        v.to_array()
    }
    #[inline(always)]
    fn splat<S: Simd>(simd: S, x: f32) -> f32x4<S> {
        f32x4::splat(simd, x)
    }
    #[inline(always)]
    fn mul_add<S: Simd>(a: f32x4<S>, b: f32x4<S>, c: f32x4<S>) -> f32x4<S> {
        a.mul_add_precise(b, c)
    }
}

/// A lattice's state: the ring its sections scatter into, and how far back
/// its output is read.
#[derive(Debug, Clone)]
pub struct Lattice<T = f32> {
    ring: Ring<T>,
    latency: usize,
}

impl<T: Sample> Lattice<T> {
    /// An empty lattice able to hold latencies up to `max_latency`.
    pub fn with_capacity(max_latency: u32) -> Self {
        Self { ring: Ring::new(max_latency as usize), latency: 0 }
    }

    /// Clears the ring for `filter`; false when it does not fit.
    pub fn reset(&mut self, filter: &Filter) -> bool {
        if filter.latency as usize > self.ring.longest() {
            return false;
        }
        self.ring.clear();
        self.latency = filter.latency as usize;
        true
    }

    /// A voice's diffusion over a block: five-section filters (the voice's
    /// style) take the folded form (`Folded`), any other the general one.
    #[inline(always)]
    pub fn run_voice<S: Simd>(&mut self, simd: S, filter: &Filter, input: &[T], output: &mut [T]) {
        match Folded::of::<T>(simd, filter) {
            Some(f) => {
                for (y, &x) in output.iter_mut().zip(input) {
                    *y = T::store(self.tick_folded(&f, T::load(simd, x)));
                }
            }
            None => {
                for (y, &x) in output.iter_mut().zip(input) {
                    *y = self.tick(simd, filter, x);
                }
            }
        }
    }

    /// `x[n − back]`, in registers.
    #[inline(always)]
    fn read<S: Simd>(&self, simd: S, back: usize) -> T::Vector<S> {
        T::load(simd, self.ring.past(back))
    }

    /// Sets `x[n − back]`.
    #[inline(always)]
    fn write<S: Simd>(&mut self, back: usize, v: T::Vector<S>) {
        *self.ring.past_mut(back) = T::store(v);
    }

    /// One sample: the input enters the ring as `x[n]`, then each section
    /// {d1, d2, c, s} rotates the two values it reaches back to,
    /// a = x[n − d1] and b = x[n − d2]: a' = c·b + s·a and b' = b − c·a.
    /// The output is the ring `latency` samples back.
    #[inline(always)]
    pub fn tick<S: Simd>(&mut self, simd: S, filter: &Filter, x: T) -> T {
        self.ring.set(x);
        for &(d1, d2, c, s) in &filter.pairs {
            let (d1, d2) = (d1 as usize, d2 as usize);
            let (a, b) = (self.read(simd, d1), self.read(simd, d2));
            let (c, s) = (T::splat(simd, c), T::splat(simd, s));
            self.write::<S>(d1, T::mul_add(c, b, a * s));
            self.write::<S>(d2, T::mul_add(-a, c, b));
        }
        let y = self.ring.past(self.latency);
        self.ring.advance();
        y
    }

    /// One sample of a five-section filter in its folded form.
    #[inline(always)]
    fn tick_folded<S: Simd>(&mut self, f: &Folded<T::Vector<S>, S>, x: T::Vector<S>) -> T::Vector<S> {
        let simd = f.simd;
        let [ba, bb, bc, bd, be] = f.back;
        let (va, vb, vc, vd, ve) =
            (self.read(simd, ba), self.read(simd, bb), self.read(simd, bc), self.read(simd, bd), self.read(simd, be));
        let out = T::mul_add(f.neg_c[0], x, va);
        let t = T::mul_add(f.c[1], vb, T::mul_add(f.s0s1, x, f.s1c0 * va));
        let nb = vb + T::mul_add(f.neg_c1s0, x, f.neg_c1c0 * va);
        self.write::<S>(ba, out);
        self.write::<S>(bb, nb);
        self.ring.set(T::store(T::mul_add(f.c[2], vc, f.s[2] * t)));
        let u = T::mul_add(f.neg_c[2], t, vc);
        self.write::<S>(bc, T::mul_add(f.c[3], vd, f.s[3] * u));
        let v = T::mul_add(f.neg_c[3], u, vd);
        self.write::<S>(bd, T::mul_add(f.c[4], ve, f.s[4] * v));
        self.write::<S>(be, T::mul_add(f.neg_c[4], v, ve));
        self.ring.advance();
        out
    }
}

/// A five-section filter with sections 0 and 1 folded together, its
/// constants worked out once: it reaches back d₀₂ samples, d₁₂ − d₁₁, and
/// the running sums of dⱼ₂ − dⱼ₁ for j = 2, 3, 4 (section 0's d₀₁ is not
/// read), and its output is section 0's rotated value, available at once.
/// The constants are splat into `V`, the lattice's vector at level `S`.
struct Folded<V, S> {
    simd: S,
    /// How far back each of the five values lies.
    back: [usize; 5],
    c: [V; 5],
    neg_c: [V; 5],
    s: [V; 5],
    s0s1: V,
    s1c0: V,
    neg_c1s0: V,
    neg_c1c0: V,
}

impl<V: Copy, S: Simd> Folded<V, S> {
    #[inline(always)]
    fn of<T: Sample<Vector<S> = V>>(simd: S, filter: &Filter) -> Option<Self> {
        let [(_, b0, c0, s0), (a1, b1, c1, s1), (a2, b2, c2, s2), (a3, b3, c3, s3), (a4, b4, c4, s4)] =
            filter.pairs[..]
        else {
            return None;
        };
        // A section's span d₂ − d₁ (taken modulo 2³² should a span be
        // negative, as the ring then reaches forward).
        let span = |a: u32, b: u32| b.wrapping_sub(a);
        let c = span(a2, b2);
        let d = c.wrapping_add(span(a3, b3));
        let e = d.wrapping_add(span(a4, b4));
        let k = |x: f32| T::splat(simd, x);
        Some(Folded {
            simd,
            back: [b0, span(a1, b1), c, d, e].map(|v| v as usize),
            c: [c0, c1, c2, c3, c4].map(k),
            neg_c: [-c0, -c1, -c2, -c3, -c4].map(k),
            s: [s0, s1, s2, s3, s4].map(k),
            s0s1: k(s0 * s1),
            s1c0: k(s1 * c0),
            neg_c1s0: k(-(c1 * s0)),
            neg_c1c0: k(-(c1 * c0)),
        })
    }
}

/// The dry-to-diffused crossfade: ramping, counting samples, until the
/// weight reaches 1, then done.
#[derive(Debug, Clone, Copy)]
pub struct Fade {
    /// The samples ramped so far; `None` once done.
    count: Option<u32>,
    per_sample: f32,
}

impl Fade {
    pub fn new(sample_rate: f32) -> Self {
        Self { count: Some(0), per_sample: 1.0 / sample_rate }
    }

    /// Advances `n` samples without output (the counter runs whenever the
    /// voice is processed, also while the planes are silent).
    pub fn skip(&mut self, n: usize) {
        for _ in 0..n {
            if self.count.is_none() {
                return;
            }
            self.next();
        }
    }

    /// The weight of the diffused signal for the next sample: 0 for the
    /// first 3 ms, then `sin` of the ramp phase, then 1 for good.
    #[inline]
    pub fn next(&mut self) -> f32 {
        let Some(count) = self.count else { return 1.0 };
        let x = (((count as f32 * self.per_sample - FADE_DELAY) as f64)
            * ((1.0 / FADE_TIME) as f64)
            * std::f64::consts::FRAC_PI_2) as f32;
        let mut f = 0.0;
        if x > 0.0 {
            if std::f64::consts::FRAC_PI_2 <= x as f64 {
                self.count = None;
                return 1.0;
            }
            f = x.sin();
            if f == 1.0 {
                self.count = None;
                return 1.0;
            }
        }
        self.count = Some(count + 1);
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsp::simd::level;
    use fearless_simd::dispatch;

    fn axis(az: f32, el: f32) -> [f32; 3] {
        let a = az * std::f32::consts::PI / 180.0 + std::f32::consts::FRAC_PI_2;
        let e = el * std::f32::consts::PI / 180.0;
        [a.cos() * e.cos(), a.sin() * e.cos(), e.sin()]
    }

    /// The four reference filters for D4 (cmp_bare) C4 at 48 kHz (amount 0.5).
    #[test]
    fn designs_match_the_trial_for_d4_c4() {
        let mics = [
            ([2.44, 1.7599999, 1.5], -225.0, 0.0, 4, 0.9),
            ([2.5, 0.79999983, 1.5], 45.0, 0.0, 4, 0.9),
            ([0.35999918, 1.3399998, 1.02], 113.68207, 271.90915, 5, 0.2),
            ([0.46, 1.24, 1.02], 113.0, -89.0, 5, 0.2),
        ];
        let trial: [[(u32, u32, f32); 5]; 4] = [
            [(0, 78, -0.3), (0, 65, 0.503423), (0, 41, -0.49734), (42, 58, 0.383263), (62, 64, 0.033217)],
            [(0, 73, -0.3), (0, 70, 0.472985), (0, 41, -0.497804), (42, 61, 0.333586), (62, 63, 0.571197)],
            [(0, 67, -0.3), (0, 66, 0.494082), (0, 41, -0.497814), (42, 60, 0.353773), (61, 63, 0.02011)],
            [(0, 72, -0.3), (0, 71, 0.466401), (0, 42, -0.494737), (56, 57, 0.982433), (59, 60, 0.089267)],
        ];
        let latency = [78, 73, 67, 72];
        let style = Style::at_amount(0.5, DEFAULT_JITTER);
        for (i, (pos, az, el, model, pattern)) in mics.iter().enumerate() {
            let f = design(&style, 48000.0, mic_seed(*pos, axis(*az, *el), MicModel(*model), *pattern, 60.0));
            assert_eq!(f.latency, latency[i], "mic {i}");
            for (p, t) in f.pairs.iter().zip(&trial[i]) {
                assert_eq!((p.0, p.1), (t.0, t.1), "mic {i}");
                assert!((p.2 - t.2).abs() < 2e-6, "mic {i}: {} vs {}", p.2, t.2);
                assert!((p.3 - (1.0 - t.2 * t.2)).abs() < 4e-6);
            }
        }
    }

    /// The reference harp filters for D4 (cmp_bare) at 48 kHz, mic gains
    /// 2.0138 / 2.3243 / 0.2351 / 0.2148.
    #[test]
    fn harp_designs_match_the_trial_for_d4() {
        let gains = [2.013817f32, 2.3242795, 0.23510738, 0.21481112];
        let trial: [[(u32, u32, f32); 4]; 4] = [
            [(0, 614, -0.3), (0, 80, 0.41433), (141, 258, 0.27559), (258, 469, 0.60288)],
            [(0, 775, -0.3), (0, 78, 0.37235), (230, 243, 0.85047), (243, 758, 0.23962)],
            [(0, 1708, -0.3), (0, 142, 0.46037), (455, 612, 0.42508), (612, 1523, 0.3373)],
            [(0, 1679, -0.3), (0, 118, 0.52573), (409, 470, 0.71522), (470, 1449, 0.31109)],
        ];
        for (m, g) in gains.iter().enumerate() {
            let f = design(&Style::ultra(0.04 / g.max(1.0)), 48000.0, ULTRA_SEED + m as u32);
            assert_eq!(f.latency, trial[m][0].1);
            for (p, t) in f.pairs.iter().zip(&trial[m]) {
                assert_eq!((p.0, p.1), (t.0, t.1), "mic {m}");
                assert!((p.2 - t.2).abs() < 1e-5, "mic {m}: {} vs {}", p.2, t.2);
            }
        }
    }

    #[test]
    fn the_fade_is_dry_then_a_quarter_sine() {
        let mut f = Fade::new(48000.0);
        let w: Vec<f32> = Vec::from_fn(700, |_| f.next());
        assert!(w[..145].iter().all(|v| *v == 0.0));
        assert!(w[300] > 0.0 && w[300] < 1.0);
        assert!(w[624..].iter().all(|v| *v == 1.0));
    }

    #[test]
    fn a_lattice_passes_minus_c0_at_once_and_keeps_the_energy() {
        // Pair 0 is (0, latency): it writes the read slot, so the first
        // output is -c0 times the input (allpass-like).
        let f = design(&Style::at_amount(0.5, DEFAULT_JITTER), 48000.0, 12345);
        let mut l = Lattice::with_capacity(f.latency);
        assert!(l.reset(&f));
        let y: Vec<f32> =
            dispatch!(level(), simd => (0..4096).map(|i| l.tick(simd, &f, if i == 0 { 1.0 } else { 0.0 })).collect());
        assert_eq!(y[0], -f.pairs[0].2);
        let e: f32 = y.iter().map(|v| v * v).sum();
        assert!(e > 0.3 && e < 3.0, "energy {e}");
    }
}
