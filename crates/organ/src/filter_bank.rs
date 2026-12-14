//! The filter bank: per channel, a cascade of second-order sections with
//! a gain, whose sections can glide (frequency, Q and gain ramps) by being
//! redesigned every 8 samples (the trial's `FilterBank`).
//!
//! A channel runs one of two cascades, as the original chooses:
//!
//! * the **block cascade** processes 4 samples at a time through each
//!   section's 8×4 state-space matrix (the original's vectorized path), when the
//!   bank is `vectorized`, the buffer is 16-byte aligned and its length is a
//!   multiple of 4;
//! * the **scalar cascade** otherwise: a direct-form-II-transposed-like chain
//!   with the gain applied at the end.
//!
//! The two give different bits, so a caller states whether its buffer is
//! 16-byte aligned (`aligned`): the flue voice's buffers in the original
//! always are, being its own aligned vectors.
//!
//! Every section is normalized so b0 = 1, its gain kept apart: the scalar
//! cascade multiplies the product of the gains in at the end, the block
//! cascade folds them into each section's matrix (the first section's also
//! carries the channel gain).

use dsp::math::cosf_alone;
use dsp::signal::ramp::{Exp, Linear};
use effects::eq::{BandKind, Section as SectionDesign};

/// The band kind a stored section code names; codes the organ's sections do
/// not have (the tilt, and those past it) are returned as the error.
pub fn kind_from_code(code: u32) -> Result<BandKind, u32> {
    match BandKind::from_code(code as i32) {
        BandKind::Tilt => Err(code),
        BandKind::Bypass if code != 0 => Err(code),
        kind => Ok(kind),
    }
}

/// Designs one section. `frequency` is relative to Nyquist (clamped to
/// [3e-5, 0.99997]), `q` the quality, `gain_db` the gain of the peaking
/// and shelving shapes (and, squared, a gain of the others).
///
/// The pass and notch shapes come from the equalizer's design, within a few
/// units in the last place of the original's (inaudible: 0.03 against the
/// saved renders). The peak and the shelves are designed here with fused
/// multiply-adds: the equalizer's unfused design moves each coefficient by a
/// few units in the last place, and the pipes' turbulence amplifies that into
/// a different (if equally good) noise, which scores 0.3 to 1.0 just
/// noticeable differences against the saved renders.
pub fn design(kind: BandKind, frequency: f32, q: f32, gain_db: f32) -> SectionDesign {
    use BandKind::*;
    if !matches!(kind, Peak | LowShelf | HighShelf) {
        return effects::eq::design(kind, frequency, q, gain_db);
    }
    let f = frequency.clamp(3e-5, 0.99997);
    let w = (f as f64 * std::f64::consts::PI) as f32;
    let a = ((gain_db / 40.0) * std::f32::consts::LN_10).exp();
    let alpha = w.sin() / (q + q);
    let (b0, b1, b2, a0, a1, a2);
    if kind == Peak {
        b0 = alpha.mul_add(a, 1.0);
        a1 = cosf_alone(w) * -2.0;
        b2 = (-alpha).mul_add(a, 1.0);
        let t = alpha / a;
        a0 = t + 1.0;
        a2 = 1.0 - t;
        b1 = a1;
    } else {
        let (up, down) = (a + 1.0, a - 1.0);
        let c = cosf_alone(w);
        let root = a.sqrt();
        let twice = root + root;
        let minus = root * -2.0;
        // The low shelf is the high shelf with the cosine's sign flipped.
        let (base, den) = if kind == LowShelf {
            ((-down).mul_add(c, up), down.mul_add(c, up))
        } else {
            (down.mul_add(c, up), (-down).mul_add(c, up))
        };
        b0 = a * twice.mul_add(alpha, base);
        b2 = a * minus.mul_add(alpha, base);
        a0 = twice.mul_add(alpha, den);
        a2 = minus.mul_add(alpha, den);
        if kind == LowShelf {
            b1 = (a + a) * (-up).mul_add(c, down);
            a1 = up.mul_add(c, down) * -2.0;
        } else {
            b1 = (a * -2.0) * up.mul_add(c, down);
            let t = (-up).mul_add(c, down);
            a1 = t + t;
        }
    }
    // A vanishing b0 shifts the numerator down one tap.
    let (n0, n1, n2) = if (b0.abs() as f64) > 1e-20 { (b0, b1, b2) } else { (b1, b2, 0.0) };
    let numerator = 1.0 / n0;
    let denominator = 1.0 / a0;
    SectionDesign {
        b1: n1 * numerator,
        b2: n2 * numerator,
        a1: a1 * denominator,
        a2: denominator * a2,
        gain: denominator * n0,
    }
}

/// The block cascade's matrix for one section: 8 rows of 4 lanes. Rows 0–3
/// weigh the 4 input samples (x₃, x₂, x₁, x₀ order of use), rows 4–7 the
/// state (x₋₁, x₋₂, y₋₁, y₋₂ order of use); lane k gives output sample k.
/// `b0`, `b1`, `b2` carry the section's gain; `a1`, `a2` are the design's.
///
/// Built from the impulse responses of the recursion, as the original
/// packs them (plain multiplies and adds, in its order).
pub fn block_matrix(b0: f32, b1: f32, b2: f32, a1: f32, a2: f32) -> [[f32; 4]; 8] {
    let (n1, n2) = (-a1, -a2);
    let scale = |v: [f32; 4], s: f32| v.map(|x| x * s);
    let add = |p: [f32; 4], q: [f32; 4]| [p[0] + q[0], p[1] + q[1], p[2] + q[2], p[3] + q[3]];
    // The responses to each input of the block and to each state word.
    let z = [0.0, 0.0, 0.0, b0];
    let p = add([0.0, 0.0, b0, b1], scale(z, n1));
    let v = [b1, b2, n1, n2];
    let u = add([b2, 0.0, n2, 0.0], scale(v, n1));
    let q = add([0.0, b0, b1, b2], add(scale(z, n2), scale(p, n1)));
    let s = add(scale(v, n2), scale(u, n1));
    let r = add([b0, b1, b2, 0.0], add(scale(p, n2), scale(q, n1)));
    let t = add(scale(u, n2), scale(s, n1));
    let column = |a: [f32; 4], b: [f32; 4], c: [f32; 4], d: [f32; 4], k: usize| [a[k], b[k], c[k], d[k]];
    let mut m = [[0.0; 4]; 8];
    for k in 0..4 {
        m[k] = column(z, p, q, r, k);
        m[4 + k] = column(v, u, s, t, k);
    }
    m
}

/// One section's design inputs and their glides.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Section {
    pub kind: BandKind,
    /// In Hz.
    pub frequency: Exp,
    pub q: Exp,
    pub gain_db: Linear,
    /// The designed gain.
    pub gain: f32,
    /// Set while any of the three ramps runs.
    pub ramping: bool,
}

/// One channel of a bank.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FilterChannel {
    pub gain_ramp: Exp,
    /// The channel gain times every section's gain (the scalar cascade's
    /// output gain).
    pub gain: f32,
    /// Set while a section glides: the channel is redesigned every 8 samples.
    pub crossfading: bool,
    /// The scalar cascade's state: (x₂, x₁) of each section's input, then
    /// of the output; 2 per section plus 2.
    pub state: Vec<f32>,
    /// Per section: b1, b2, −a1, −a2.
    pub coefficients: Vec<[f32; 4]>,
    pub sections: Vec<Section>,
    /// The block cascade's state, 4 per section: y₋₂, y₋₁, x₋₂, x₋₁.
    pub block_state: Vec<f32>,
    /// The block cascade's matrices, 32 per section (rows of [`block_matrix`]).
    pub block_coefficients: Vec<f32>,
}

/// A bank of filter channels at one sample rate.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FilterBank {
    pub sample_rate: f32,
    /// The channel count as the original keeps it (`channels.len()`).
    pub channel_count: u32,
    pub channels: Vec<FilterChannel>,
    /// Whether the block cascade may run.
    pub vectorized: bool,
}

/// Lanes summed nowhere: one 4-lane step `acc + m·x`.
#[inline]
fn lanes_mul(m: &[f32], x: f32) -> [f32; 4] {
    [m[0] * x, m[1] * x, m[2] * x, m[3] * x]
}
#[inline]
fn lanes_add(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]]
}

impl FilterBank {
    /// Silences every channel: the scalar and the block cascade's states
    /// back to zero, the designs kept (what a voice's reset does to its
    /// banks).
    pub fn clear_state(&mut self) {
        for channel in &mut self.channels {
            channel.state.fill(0.0);
            channel.block_state.fill(0.0);
        }
    }

    /// Filters `buffer` through channel `channel` in place. `aligned`: the
    /// buffer starts on a 16-byte boundary (see the module notes).
    pub fn process(&mut self, channel: usize, buffer: &mut [f32], aligned: bool) {
        let len = buffer.len();
        if self.channels[channel].coefficients.is_empty() {
            if self.channels[channel].crossfading {
                self.crossfade(channel);
            }
            let gain = self.channels[channel].gain;
            if gain == 1.0 || len == 0 {
                return;
            }
            for x in buffer.iter_mut() {
                *x *= gain;
            }
            return;
        }
        if len == 0 {
            return;
        }
        let blocks = self.vectorized && aligned && len.is_multiple_of(4);
        let mut done = 0;
        while done < len {
            let mut chunk = len - done;
            if self.channels[channel].crossfading {
                self.crossfade(channel);
                if self.channels[channel].crossfading {
                    chunk = chunk.min(8);
                }
            }
            let part = &mut buffer[done..done + chunk];
            let c = &mut self.channels[channel];
            if blocks {
                c.process_blocks(part);
            } else {
                c.process_scalar(part);
            }
            done += chunk;
        }
    }

    /// Steps the gain ramp and every gliding section's ramps, redesigns
    /// those sections and updates the channel gain.
    pub fn crossfade(&mut self, channel: usize) {
        let nyquist = self.sample_rate * 0.5;
        let vectorized = self.vectorized;
        let c = &mut self.channels[channel];
        c.gain = c.gain_ramp.next();
        let mut active = false;
        for i in 0..c.coefficients.len() {
            let s = &mut c.sections[i];
            if s.ramping {
                let frequency = s.frequency.next();
                let gain_db = s.gain_db.next();
                let q = s.q.next();
                let d = design(s.kind, frequency / nyquist, q, gain_db);
                s.gain = d.gain;
                c.coefficients[i] = [d.b1, d.b2, -d.a1, -d.a2];
                if vectorized {
                    // The first section also carries the channel gain.
                    let g = if i == 0 { s.gain * c.gain } else { s.gain };
                    let m = block_matrix(g, d.b1 * g, g * d.b2, d.a1, d.a2);
                    for (row, lanes) in m.iter().enumerate() {
                        c.block_coefficients[32 * i + 4 * row..32 * i + 4 * row + 4].copy_from_slice(lanes);
                    }
                }
                s.ramping = s.frequency.count != 0 || s.gain_db.count != 0 || s.q.count != 0;
                active |= s.ramping;
            }
            c.gain *= s.gain;
        }
        c.crossfading = active;
    }
}

/// One section of a filter specification: its shape, frequency (Hz), gain
/// (dB) and Q.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SectionSpec {
    pub kind: BandKind,
    pub frequency: f32,
    pub gain_db: f32,
    pub q: f32,
}

impl FilterChannel {
    /// A channel as the bank's configuration leaves a new one: the channel
    /// gain `gain` and every
    /// section at its values with no glide (the frequency held at or below
    /// fs/2.001), all flagged to be designed by the first block's
    /// crossfade.
    pub fn configured(sample_rate: f32, gain: f32, spec: &[SectionSpec]) -> Self {
        let sections: Vec<Section> = spec
            .iter()
            .map(|s| {
                let frequency = if s.frequency <= sample_rate / 2.001 { s.frequency } else { sample_rate / 2.001 };
                Section {
                    kind: s.kind,
                    frequency: Exp::new(frequency),
                    q: Exp::new(s.q),
                    gain_db: Linear::new(s.gain_db),
                    gain: 1.0,
                    ramping: true,
                }
            })
            .collect();
        let n = sections.len();
        FilterChannel {
            gain_ramp: Exp::new(gain),
            gain: 1.0,
            crossfading: true,
            state: vec![0.0; 2 * (n + 1)],
            coefficients: vec![[0.0; 4]; n],
            sections,
            block_state: vec![0.0; 4 * n],
            block_coefficients: vec![0.0; 32 * n],
        }
    }

    /// The scalar cascade over one chunk: tiny states are flushed to zero
    /// when the chunk starts near silence.
    fn process_scalar(&mut self, buffer: &mut [f32]) {
        let n = self.coefficients.len();
        let st = &mut self.state;
        if ((buffer[0].abs()) as f64) < 1e-5 {
            for pair in st[..2 * (n + 1)].chunks_exact_mut(2) {
                if pair[0].abs() + pair[1].abs() < 1e-20 {
                    pair[0] = 0.0;
                    pair[1] = 0.0;
                }
            }
        }
        for x in buffer.iter_mut() {
            let mut u = *x;
            let (mut older, mut newer) = (st[0], st[1]);
            for (i, c) in self.coefficients.iter().enumerate() {
                let feed = c[1].mul_add(older, c[0].mul_add(newer, u));
                let (out_older, out_newer) = (st[2 * i + 2], st[2 * i + 3]);
                let back = c[2].mul_add(out_newer, c[3] * out_older);
                st[2 * i] = newer;
                st[2 * i + 1] = u;
                u = feed + back;
                (older, newer) = (out_older, out_newer);
            }
            st[2 * n] = st[2 * n + 1];
            st[2 * n + 1] = u;
            *x = u * self.gain;
        }
    }

    /// The block cascade: sections in pairs over the whole buffer (the
    /// second of a pair sums in its own order), then a flush of tiny states
    /// when the output starts near silence.
    fn process_blocks(&mut self, buffer: &mut [f32]) {
        let n = self.coefficients.len();
        let m = &self.block_coefficients;
        // A section's eight rows of four, read once before its pass over the
        // buffer.
        let rows = |sec: usize| -> [[f32; 4]; 8] {
            std::array::from_fn(|r| m[32 * sec + 4 * r..32 * sec + 4 * r + 4].try_into().unwrap_or_default())
        };
        // ((M0·x3 + M1·x2) + M2·x1) + M3·x0 + (((M4·s3 + M5·s2) + M6·s1) + M7·s0).
        let first = |m: &[[f32; 4]; 8], x: [f32; 4], s: [f32; 4]| {
            let mut y = lanes_add(lanes_mul(&m[0], x[3]), lanes_mul(&m[1], x[2]));
            y = lanes_add(y, lanes_mul(&m[2], x[1]));
            y = lanes_add(y, lanes_mul(&m[3], x[0]));
            let mut w = lanes_add(lanes_mul(&m[4], s[3]), lanes_mul(&m[5], s[2]));
            w = lanes_add(w, lanes_mul(&m[6], s[1]));
            w = lanes_add(w, lanes_mul(&m[7], s[0]));
            lanes_add(y, w)
        };
        let mut i = 0;
        while i < n {
            let m0 = rows(i);
            let mut s0: [f32; 4] = self.block_state[4 * i..4 * i + 4].try_into().unwrap_or_default();
            if i + 1 < n {
                let m1 = rows(i + 1);
                let mut s1: [f32; 4] = self.block_state[4 * i + 4..4 * i + 8].try_into().unwrap_or_default();
                for block in buffer.chunks_exact_mut(4) {
                    let x = [block[0], block[1], block[2], block[3]];
                    let y = first(&m0, x, s0);
                    // (((((N4·t3 + N5·t2) + N6·t1) + N7·t0) + N0·y3) + N1·y2) + N2·y1) + N3·y0.
                    let mut z = lanes_add(lanes_mul(&m1[4], s1[3]), lanes_mul(&m1[5], s1[2]));
                    z = lanes_add(z, lanes_mul(&m1[6], s1[1]));
                    z = lanes_add(z, lanes_mul(&m1[7], s1[0]));
                    s0 = [y[2], y[3], x[2], x[3]];
                    z = lanes_add(z, lanes_mul(&m1[0], y[3]));
                    z = lanes_add(z, lanes_mul(&m1[1], y[2]));
                    z = lanes_add(z, lanes_mul(&m1[2], y[1]));
                    z = lanes_add(z, lanes_mul(&m1[3], y[0]));
                    s1 = [z[2], z[3], y[2], y[3]];
                    block.copy_from_slice(&z);
                }
                self.block_state[4 * i..4 * i + 4].copy_from_slice(&s0);
                self.block_state[4 * i + 4..4 * i + 8].copy_from_slice(&s1);
                i += 2;
            } else {
                for block in buffer.chunks_exact_mut(4) {
                    let x = [block[0], block[1], block[2], block[3]];
                    let y = first(&m0, x, s0);
                    block.copy_from_slice(&y);
                    s0 = [y[2], y[3], x[2], x[3]];
                }
                self.block_state[4 * i..4 * i + 4].copy_from_slice(&s0);
                i += 1;
            }
        }
        if n != 0 {
            let threshold = 1e-18;
            if buffer[0].abs() < threshold {
                for s in &mut self.block_state[..4 * n] {
                    if !(s.abs() > threshold) {
                        *s = 0.0;
                    }
                }
            }
        }
    }
}
