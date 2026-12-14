//! Room impulse synthesis from a stored `library::room::RoomSynthesis`
//! (definition kind 1, the kind of every built-in room the presets name).
//!
//! * The manager adds the variant's early-reflection level to the block
//!   gain, runs the synthesiser, prepends the pre-delay, trims, measures,
//!   resamples to the engine rate and normalises.
//! * The synthesiser, per group: the time slices and their filters; the
//!   noise (with a density gate and a low-pass); reflections without the
//!   "late" flag; time-varying filtering; then the flagged reflections.
//!
//! The filter design is [`dsp::design::firls`] with each filter Hamming windowed.
//! The convolutions are the engine's partitioned convolver's
//! ([`crate::mtconvolver::convolve`]). The resampler is
//! [`crate::pqresample`]; the manager keeps its zero-padded length.

use crate::Error;
use crate::mtconvolver::convolve;
use dsp::design::firls::{firls, low_pass_fir};
use dsp::design::window::hamming;
use dsp::math::db_to_gain;
use dsp::math::lerp;
use dsp::rng::Xorshift128;
use library::room::{RoomSlice, RoomSynthesis};
use library::{Boundary, Curve};
use std::f64::consts::PI;

/// The variant values the preset overrides, plus the channel count.
#[derive(Clone, Copy, Debug)]
pub struct RoomSettings {
    pub channels: usize,
    /// Room size (m).
    pub size: f32,
    /// Duration (s).
    pub duration: f32,
    /// Pre-delay (s).
    pub pre_delay: f32,
    /// Early reflections (dB), added to the reflection level.
    pub early_db: f32,
    pub tone: f32,
}

/// One windowed least-squares FIR per amplitude spectrum,
/// sampled on `grid` (Hz, from 0 to rate/2).
///
/// # Errors
///
/// [`Error::FilterGrid`] for a grid of fewer than two frequencies, and
/// [`Error::SpectrumLength`] for a spectrum that does not cover the grid.
pub fn design_filters(rate: f32, order: usize, grid: &[f32], spectra: &[Vec<f32>]) -> Result<Vec<Vec<f32>>, Error> {
    if grid.len() < 2 {
        return Err(Error::FilterGrid(grid.len()));
    }
    if let Some(short) = spectra.iter().find(|s| s.len() < grid.len()) {
        return Err(Error::SpectrumLength { spectrum: short.len(), grid: grid.len() });
    }
    let scale = 1.0 / (rate * 0.5);
    let mut edges = Vec::with_capacity(2 * grid.len());
    for k in 0..grid.len() - 1 {
        edges.push((scale * grid[k]) as f64);
        edges.push((scale * grid[k + 1]) as f64);
    }
    if let Some(last) = edges.last_mut() {
        *last = 1.0;
    }
    let weights = vec![1.0; grid.len() - 1];
    let desired: Vec<Vec<f64>> =
        spectra.iter().map(|s| (0..grid.len() - 1).flat_map(|k| [s[k] as f64, s[k + 1] as f64]).collect()).collect();
    let h = firls(order, &edges, &desired, &weights);
    let w = hamming(h.first().map_or(0, Vec::len));
    Ok(h.iter().map(|h| h.iter().zip(&w).map(|(a, b)| (a * b) as f32).collect()).collect())
}

/// [`low_pass_fir`] for the noise: low-pass at 220.5 Hz, order
/// ceil(rate / 220.5).
fn low_pass_220(rate: f32) -> Vec<f32> {
    low_pass_220_f64(rate).iter().map(|v| *v as f32).collect()
}

fn low_pass_220_f64(rate: f32) -> Vec<f64> {
    // The ceiling of rate / 220.5, in float.
    let order = (rate / 220.5).ceil() as u32 as usize;
    low_pass_fir(order, 220.5 / (rate * 0.5) as f64)
}

/// Group spectra prepared once (the part of the level spectrum
/// independent of t).
struct GroupSpectra {
    /// Warped bin frequencies (Hz).
    freqs: Vec<f32>,
    /// Per-bin decay-time factor.
    stretch: Vec<f32>,
    /// spectrum_db[slice][bin]
    spectra: Vec<Vec<f32>>,
    index: Curve,
}

impl GroupSpectra {
    fn new(def: &RoomSynthesis, set: &RoomSettings, group: &[RoomSlice], grid: &[f32]) -> Self {
        let n = grid.len();
        let s = set.size / def.reference_size;
        let d = set.duration / def.reference_duration;
        let half = def.rate * 0.5;
        let mut f = grid.to_vec();
        if !def.frequency_map.knots.is_empty() {
            for v in &mut f {
                *v = def.frequency_map.at_divided(*v, Boundary::Extrapolate);
            }
        }
        for v in &mut f {
            let u = *v / half;
            *v = if u >= 0.0 { if u > 1.0 { 1.0 } else { u } } else { 0.0 };
        }
        if s > 1.0 {
            let sc = 1.0 / s;
            for v in &mut f {
                // v ↦ v¹⁶ (1 − sc) + sc·v, in double.
                *v = (*v as f64).powf(16.0).mul_add((1.0 - sc) as f64, (sc * *v) as f64) as f32;
            }
            let ramp: Vec<f32> = (0..n).map(|i| i as f32 / (n - 1) as f32).collect();
            let inverse = Curve { knots: f.clone(), values: ramp.clone() };
            for (v, r) in f.iter_mut().zip(&ramp) {
                *v = inverse.at_divided(*r, Boundary::Clamp);
            }
        }
        for v in &mut f {
            *v *= half;
        }
        let mut stretch: Vec<f32> = if def.decay_factor.knots.is_empty() {
            vec![1.0; n]
        } else {
            f.iter().map(|&x| def.decay_factor.at_divided(x, Boundary::Clamp)).collect()
        };
        if def.duration_weight.knots.is_empty() || d <= 1.0 {
            for m in &mut stretch {
                *m *= d;
            }
        } else {
            for (m, &x) in stretch.iter_mut().zip(&f) {
                // 1 + (d − 1)·w.
                *m *= (d - 1.0).mul_add(def.duration_weight.at_divided(x, Boundary::Clamp), 1.0);
            }
        }
        if set.tone != 0.0 && !def.tilt.tone_weight.knots.is_empty() && set.tone > 0.0 {
            for (m, &x) in stretch.iter_mut().zip(&f) {
                // 1 + w·tone.
                *m *= def.tilt.tone_weight.at_divided(x, Boundary::Clamp).mul_add(set.tone, 1.0);
            }
        }
        let spectra = group
            .iter()
            .map(|sl| f.iter().map(|&x| sl.spectrum_db.at_divided(x, Boundary::Extrapolate)).collect())
            .collect();
        let index = Curve {
            knots: group.iter().map(|sl| sl.time).collect(),
            values: (0..group.len()).map(|k| k as f32).collect(),
        };
        Self { freqs: f, stretch, spectra, index }
    }

    /// The level (dB) per bin at time `t`.
    fn at(&self, def: &RoomSynthesis, set: &RoomSettings, t: f32) -> Vec<f32> {
        let n = self.spectra.len() as i32;
        let mut out: Vec<f32> = (0..self.freqs.len())
            .map(|i| {
                let tt = t / self.stretch[i].max(0.01);
                let idx = self.index.at_divided(tt, Boundary::Extrapolate);
                let lo = (idx.floor() as i32).min(n - 2);
                let frac = idx - lo as f32;
                let hi = (lo + 1).min(n - 1) as usize;
                let lo_c = lo.max(0) as usize;
                lerp(self.spectra[lo_c][i], self.spectra[hi][i], frac)
            })
            .collect();
        let tilt = &def.tilt;
        if !tilt.times.is_empty() {
            let d = (set.duration / def.reference_duration).max(1e-5);
            let tt = t / d;
            let pivot =
                Curve { knots: tilt.times.clone(), values: tilt.pivot_hz.clone() }.at_divided(tt, Boundary::Clamp);
            let slope = Curve { knots: tilt.times.clone(), values: tilt.db_per_octave.clone() }
                .at_divided(tt, Boundary::Clamp)
                * set.tone;
            if slope != 0.0 {
                let pivot = pivot.max(40.0);
                let g = slope.max(tilt.min).min(tilt.max);
                for (o, &x) in out.iter_mut().zip(&self.freqs) {
                    // out + g·log2(f/pivot), fused.
                    *o = g.mul_add((x.max(40.0) / pivot).log2(), *o);
                }
            }
        }
        out
    }
}

/// A time slice and its filter.
struct Slice {
    time: f32,
    kernel: Vec<f32>,
}

/// Slices every 20 ms (growing 5% per step after 0.5 s) until
/// the level drops below -85 dB after the last reflection, or 40 s.
fn group_slices(def: &RoomSynthesis, set: &RoomSettings, group: &[RoomSlice]) -> Result<Vec<Slice>, Error> {
    let bins = ((def.rate * 400.0) / 44100.0).ceil() as usize;
    // A rate too low for two bins has no band to shape.
    if bins < 2 {
        return Err(Error::FilterGrid(bins));
    }
    let half = def.rate * 0.5;
    let grid: Vec<f32> = (0..bins).map(|i| (i as f32 / (bins - 1) as f32) * half).collect();
    let last_reflection = def
        .reflections
        .iter()
        .filter_map(|r| r.time.iter().copied().reduce(f32::max))
        .fold(0.0f32, |a, b| if b <= a { a } else { b });
    let spectra = GroupSpectra::new(def, set, group, &grid);
    let (mut t, mut dt) = (0.0f32, 0.02f32);
    let mut times = Vec::new();
    let mut levels = Vec::new();
    loop {
        let db = spectra.at(def, set, t);
        let peak = db.iter().fold(-1e10f32, |a, &b| if b <= a { a } else { b });
        if (db.is_empty() || peak < -85.0) && last_reflection < t {
            break;
        }
        levels.push(db.iter().map(|&v| db_to_gain(v)).collect::<Vec<f32>>());
        times.push(t);
        t += dt;
        if 0.5 < t {
            dt *= 1.05;
        }
        if t >= 40.0 {
            break;
        }
    }
    let kernels = design_filters(def.rate, bins, &grid, &levels)?;
    Ok(times.into_iter().zip(kernels).map(|(time, kernel)| Slice { time, kernel }).collect())
}

/// Keeps each noise sample with probability density/rate
/// (scaled by the room size), compensating the kept ones.
fn density_gate(def: &RoomSynthesis, set: &RoomSettings, x: &mut [f32], ch: usize) {
    let mut rng = Xorshift128::seeded(((ch as u32 + 1).wrapping_mul(0xa49e)).wrapping_add(def.seed));
    let inv = 1.0 / def.rate;
    let ratio = set.size / def.reference_size;
    for (k, v) in x.iter_mut().enumerate() {
        let t = k as f32 * inv;
        let p = (def.density.at_divided(t, Boundary::Clamp) / def.rate) / ratio;
        if rng.fraction() < p {
            let mut g = def.density_gain.at_divided(t, Boundary::Clamp);
            if p < 1.0 {
                g *= 1.0 / p.sqrt().max(0.01);
            }
            *v *= g;
        } else {
            *v = 0.0;
        }
    }
}

/// Per-channel noise of the full impulse length.
fn noise(def: &RoomSynthesis, set: &RoomSettings, groups: &[Vec<Slice>]) -> Vec<Vec<f32>> {
    let rate = def.rate;
    let lp = low_pass_220(rate);
    let longest =
        groups.iter().filter_map(|g| g.last()).map(|s| s.time).fold(0.001f32, |a, b| if b <= a { a } else { b });
    // The gap rounded half away from zero, the length's part rounded up.
    let gap = (rate * ((def.gap * set.size) / 340.0)).round() as u32 as usize;
    let len = gap + (rate * longest).ceil() as u32 as usize;
    let mut out = Vec::with_capacity(set.channels);
    let mut lp0 = Vec::new();
    for ch in 0..set.channels {
        let mut x = vec![0.0f32; len];
        for m in 0..def.noises {
            let seed = def.seed.wrapping_add(0x1092).wrapping_add(m * 0x47).wrapping_add(ch as u32 * 0x1092);
            let mut rng = Xorshift128::seeded(seed);
            for v in &mut x {
                *v += rng.centred();
            }
        }
        let scale = (2.0 / (def.noises as f32).sqrt()) * 0.125;
        for v in &mut x {
            *v *= scale;
        }
        density_gate(def, set, &mut x, ch);
        let mut low = vec![0.0f32; len];
        convolve(&lp, &x, &mut low, lp.len() / 2);
        if ch == 0 {
            lp0 = low;
        } else {
            // Below 220 Hz the channels start identical and part at 4 dB/s
            // (both steps fused).
            let step = db_to_gain((1.0 / rate) * -4.0);
            let mut g = 1.0f32;
            for k in 0..len {
                x[k] = g.mul_add(lp0[k], (-g).mul_add(low[k], x[k]));
                g *= step;
            }
        }
        out.push(x);
    }
    let ratio = set.size / def.reference_size;
    let flutter = 1.0 - ratio.min(1.0);
    if flutter != 0.0 && 0.1 < set.size {
        const DIMENSIONS: [f32; 5] = [1.0, 0.7, 0.6, 0.54, 0.23];
        for (ch, x) in out.iter_mut().enumerate() {
            let mut acc = vec![0.0f32; x.len()];
            for (i, k) in DIMENSIONS.iter().enumerate() {
                let seed = def.seed.wrapping_add(ch as u32 * 0x2a).wrapping_add(0x557).wrapping_add(i as u32 * 0x1a5);
                let mut rng = Xorshift128::seeded(seed);
                let d = (rate * k * set.size) / 340.0;
                // Rounded half away from zero; at least 1.
                let period = (d + d).round().max(1.0) as usize;
                let cycle: Vec<f32> = (0..period)
                    .map(|_| {
                        let u = rng.fraction();
                        ((u + u) - 1.0) * 0.125 * 0.2
                    })
                    .collect();
                for (j, a) in acc.iter_mut().enumerate() {
                    *a += cycle[j % period];
                }
            }
            let keep = 1.0 - flutter;
            for (v, a) in x.iter_mut().zip(&acc) {
                *v = flutter.mul_add(*a, *v * keep);
            }
        }
    }
    let gain = 1.0 / 0.005_208_333_5f32.sqrt();
    for x in &mut out {
        x[..gap.min(len)].fill(0.0);
        for v in x.iter_mut() {
            *v *= gain;
        }
    }
    out
}

/// Adds the reflections whose "late" flag equals `late`.
fn add_reflections(def: &RoomSynthesis, set: &RoomSettings, out: &mut [Vec<f32>], late: bool) {
    if def.reflections.is_empty() {
        return;
    }
    let rate = def.rate;
    let s = set.size / def.reference_size;
    // Scaled by 13.856407 = 1/√0.0052083335.
    let gain = db_to_gain(def.gain_db + set.early_db);
    let norm = 1.0 / 0.005_208_333_5f32.sqrt();
    for (ch, x) in out.iter_mut().enumerate() {
        let r = &def.reflections[ch % def.reflections.len()];
        for j in 0..r.time.len() {
            if (r.late[j] != 0.0) != late {
                continue;
            }
            let (g, len_s, shape, top) = (r.gain[j], r.length[j], r.shape[j], r.top_hz[j]);
            // Rounded half away from zero.
            let pos = (rate * (s * r.time[j])).round() as u32 as usize;
            let start = pos.max(1) - 1;
            let len = (rate * len_s).round() as u32 as usize;
            let end = start + len;
            if x.len() <= end {
                x.resize(end + 100, 0.0);
            }
            let amp = ((s.max(1.0) * g) * gain) * norm;
            if len_s == 0.0 || shape == 0.0 || end == start {
                let filt = &r.filter_db[j];
                if !filt.is_constant() {
                    let half = (((rate * 50.0) / 44100.0) * 0.5).ceil() as usize;
                    let order = half * 2;
                    let half_rate = rate * 0.5;
                    let freqs: Vec<f32> = (0..=order).map(|i| (half_rate * i as f32) / order as f32).collect();
                    let amps: Vec<f32> =
                        freqs.iter().map(|&f| db_to_gain(filt.at_divided(f, Boundary::Extrapolate))).collect();
                    let h = design_filters(rate, order, &freqs, &[amps])
                        .expect("order + 1 frequencies, three or more, each with its level")
                        .remove(0);
                    let centre = h.len() / 2;
                    let (mut o, mut k) = if centre < start { (start - centre, 0) } else { (0, centre - start) };
                    while o < x.len() && k < h.len() {
                        x[o] = amp.mul_add(h[k], x[o]);
                        o += 1;
                        k += 1;
                    }
                } else {
                    x[start] = amp.mul_add(db_to_gain(filt.values[0]), x[start]);
                }
            } else {
                // A sweep from 0 Hz up to `top` with a falling envelope.
                let exponent = 1.0 / shape;
                for k in 0..len {
                    let p = (k as f32 / len as f32).powf(exponent);
                    let f = p * top;
                    if (f as f64) < rate as f64 * 0.5 {
                        let w = (top - p * top).max(0.0) / top;
                        // Phase 2πf·t, in double.
                        let phase = ((f as f64 * (2.0 * PI)) * (k as f32 / rate) as f64) as f32;
                        let env = (((w * w) / len_s) as f64 * 0.05) as f32;
                        x[start + k] = amp.mul_add(phase.sin() * env, x[start + k]);
                    }
                }
            }
        }
    }
}

/// Applies each slice's filter to the signal around the slice time,
/// Hann-crossfaded to the neighbouring slices.
fn shape(def: &RoomSynthesis, groups: &[Vec<Slice>], out: &mut [Vec<f32>]) {
    let rate = def.rate;
    for (ch, x) in out.iter_mut().enumerate() {
        let input = std::mem::replace(x, vec![0.0; x.len()]);
        let len = input.len() as i64;
        let slices = &groups[ch % groups.len()];
        // rate·t, rounded half away from zero.
        let at = |t: f32| (rate * t).round() as i32 as i64;
        for (j, sl) in slices.iter().enumerate() {
            let clamp = |v: i64| v.max(0).min(len - 1);
            let c = clamp(at(sl.time));
            let p = clamp(if j == 0 { 0 } else { at(slices[j - 1].time) });
            let n = clamp(if j + 1 < slices.len() { at(slices[j + 1].time) } else { len });
            if p >= n {
                continue;
            }
            let span = (n - p) as usize;
            let mut window = vec![0.0f32; span];
            let (mut x0, mut y0) = (0.0f32, 0.0f32);
            let (mut cs, mut sn) = (0.0f32, 0.0f32);
            for idx in p..n {
                let restart = if idx == p && c != p {
                    Some((c - p, -1.0f32))
                } else if idx == c {
                    Some((n - c, 1.0f32))
                } else {
                    None
                };
                let y = if let Some((width, start)) = restart {
                    x0 = start;
                    if width != 0 {
                        let a = PI / width as f64;
                        cs = a.cos() as f32;
                        sn = a.sin() as f32;
                    }
                    0.0
                } else {
                    y0
                };
                // Rotation by one step, both products fused.
                y0 = y.mul_add(cs, x0 * sn);
                window[(idx - p) as usize] = (x0 + 1.0) * 0.5;
                x0 = x0.mul_add(cs, -(y * sn));
            }
            let mut filtered = vec![0.0f32; span];
            convolve(&sl.kernel, &input[p as usize..n as usize], &mut filtered, sl.kernel.len() / 2);
            for k in 0..span {
                x[p as usize + k] = window[k].mul_add(filtered[k], x[p as usize + k]);
            }
        }
    }
}

/// The impulse per channel at `def.rate`, before pre-delay.
///
/// # Errors
///
/// [`Error::EmptySliceGroup`] for a definition with no slice groups or an
/// empty one; [`Error::NoSlices`] for a group that yields no slices;
/// [`Error::FilterGrid`] when `def.rate` is too low for two frequency bins.
pub fn synthesize_raw(def: &RoomSynthesis, set: &RoomSettings) -> Result<Vec<Vec<f32>>, Error> {
    if def.slice_groups.is_empty() || def.slice_groups.iter().any(Vec::is_empty) {
        return Err(Error::EmptySliceGroup);
    }
    let groups: Vec<Vec<Slice>> =
        def.slice_groups.iter().map(|g| group_slices(def, set, g)).collect::<Result<_, _>>()?;
    if groups.iter().any(Vec::is_empty) {
        return Err(Error::NoSlices);
    }
    let mut out = noise(def, set, &groups);
    add_reflections(def, set, &mut out, false);
    shape(def, &groups, &mut out);
    add_reflections(def, set, &mut out, true);
    Ok(out)
}

/// Loudness of an impulse, the larger
/// of a weighted spectral energy (FFT frames of 2048 with a
/// -90 dB fade from 0.4 s to 1.2 s) and 50 x the RMS.
///
/// # Panics
///
/// Only on a bug here: the transform's buffers are made by the planner for
/// its own size.
pub fn loudness(ir: &[f32], rate: f32) -> f32 {
    let weight = Curve {
        knots: vec![0.0, 50.0, 160.0, 800.0, 5000.0, 10000.0, 15000.0],
        values: vec![-120.0, 40.0, 70.0, 70.0, 30.0, -10.0, -20.0],
    };
    let w: Vec<f32> = (0..=1024)
        .map(|k| {
            let v = weight.at_divided(k as f32 * rate * 0.5 * 0.000_976_562_5, Boundary::Extrapolate);
            if -100.0 <= v { db_to_gain(v) } else { 0.0 }
        })
        .collect();
    let n1 = (rate * 0.4).round() as usize;
    let n2 = (rate * 1.2).round() as usize;
    let decay = (((-4.5 / (n2 - n1) as f64) * std::f64::consts::LN_10).exp()) as f32;
    let fft = realfft::RealFftPlanner::<f32>::new().plan_fft_forward(2048);
    let (mut frame, mut y) = (fft.make_input_vec(), fft.make_output_vec());
    let mut g = 1.0f32;
    let mut acc = 0.0f32;
    let total = ir.len().div_ceil(2048) * 2048;
    let mut s = 0;
    while s < total && s < n2 {
        for (i, r) in frame.iter_mut().enumerate() {
            let idx = s + i;
            *r = if idx < ir.len() { g * ir[idx] } else { 0.0 };
            if n1 < idx {
                g *= decay;
            }
        }
        fft.process(&mut frame, &mut y).expect("transform sizes");
        // The frame's weighted energy, Σ_k w_k² |Y_k|².
        let e: f32 = y.iter().zip(&w).map(|(v, w)| v.norm_sqr() * w * w).sum();
        acc += e / (rate * 2048.0);
        s += 2048;
    }
    let weighted = acc.sqrt() / 0.959_420_03;
    let rms = (ir.iter().map(|v| v * v).sum::<f32>() / rate).sqrt() * 50.0;
    if rms <= weighted { weighted } else { rms }
}

/// The normalised impulse per channel at `target_rate`.
///
/// # Errors
///
/// As [`synthesize_raw`]: a definition with no slice groups or an empty one,
/// a group that yields no slices, or a sample rate too low to shape a band.
pub fn synthesize(def: &RoomSynthesis, set: &RoomSettings, target_rate: f32) -> Result<Vec<Vec<f32>>, Error> {
    let raw = synthesize_raw(def, set)?;
    let rate = def.rate;
    let delay = (rate * set.pre_delay).ceil() as usize;
    let mut sum = 0.0f32;
    let mut out = Vec::with_capacity(raw.len());
    for x in &raw {
        let mut y = vec![0.0f32; delay + x.len()];
        y[delay..].copy_from_slice(x);
        let keep = y.iter().rposition(|v| (v.abs() as f64) > 1e-8).map_or(0, |i| i + 1);
        y.truncate(keep);
        sum += loudness(&y, rate);
        out.push(crate::pqresample::resample(&y, rate, target_rate));
    }
    let mean = (sum / raw.len() as f32).max(1e-5);
    let scale = ((1.0 / mean) * rate) / target_rate;
    for y in &mut out {
        for v in y.iter_mut() {
            *v *= scale;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grid_with_no_band_is_an_error() {
        assert_eq!(design_filters(48_000.0, 4, &[], &[]), Err(Error::FilterGrid(0)));
        assert_eq!(design_filters(48_000.0, 4, &[0.0], &[vec![1.0]]), Err(Error::FilterGrid(1)));
        assert_eq!(
            design_filters(48_000.0, 4, &[0.0, 24_000.0], &[vec![1.0]]),
            Err(Error::SpectrumLength { spectrum: 1, grid: 2 })
        );
    }

    #[test]
    fn hann_crossfade_sums_to_one() {
        // Two slices: windows of the shared segment must add to one.
        let def = RoomSynthesis {
            gain_db: 0.0,
            frequency_map: Curve::default(),
            decay_factor: Curve::default(),
            duration_weight: Curve::default(),
            slice_groups: Vec::new(),
            reflections: Vec::new(),
            reference_duration: 1.0,
            reference_size: 20.0,
            tilt: library::room::Tilt {
                times: Vec::new(),
                pivot_hz: Vec::new(),
                db_per_octave: Vec::new(),
                min: 0.0,
                max: 0.0,
                tone_weight: Curve::default(),
            },
            rate: 1000.0,
            seed: 0,
            noises: 1,
            density: Curve::constant(1e5),
            density_gain: Curve::constant(1.0),
            gap: 0.0,
        };
        let groups = vec![vec![
            Slice { time: 0.0, kernel: vec![1.0] },
            Slice { time: 0.05, kernel: vec![1.0] },
            Slice { time: 0.1, kernel: vec![1.0] },
        ]];
        let mut out = vec![vec![1.0f32; 200]];
        shape(&def, &groups, &mut out);
        for v in &out[0][1..99] {
            assert!((v - 1.0).abs() < 1e-4, "{v}");
        }
    }
}
