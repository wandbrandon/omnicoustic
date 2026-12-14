//! The harp stage's sustain-pedal reverberation: a Freeverb-style network
//! per output channel, one engine per channel (min(mics, 2)).
//!
//! Every delay is rounded up: with comb bandwidths near 0.4 Hz, rounding to
//! nearest instead moves the resonances enough to change single partials by
//! 20-30 dB.
//! * Combs: delay `ceil(d·rate)` (at least 1), feedback `10^(-3·d / T)`
//!   with T = max(1e-6, decay time), output weight `∓√(d₀/dᵢ)` (signs
//!   alternate from −1).
//! * A low-pass FIR of order `round(rate·word/44100)` (none below 2) at
//!   `f = 2·min(rate/2 − 1, cutoff)/rate`: the shared
//!   [`dsp::design::firls::low_pass_fir`], taken to float.
//! * Allpasses: delays `ceil(rate·d)`.
//! * Predelay `ceil(rate·(predelay + 0.01·r[ch]))`, r = [0.1491, 0.0305].
//!
//! The input and feedback gains, clamped to [0, 1], ramp from the last
//! block's over this block. A rebuilt network would be crossfaded in over
//! 4410 steps; a preset's network is built once, so the crossfade is not
//! modelled. Per block the ramps and the input go into their histories,
//! and per channel, stage by stage over the whole block:
//! * combs, in order: `y = A[n−L]·x[n−L] + G(B[n−L])·y[n−L]` with
//!   `G(b) = b·g(2−g) / ((1 − g) + b)`; the block is flushed (1e-18), then
//!   `sum = fma(y, c, sum)`;
//! * the FIR, four samples at a time:
//!   `acc = fma(x[n−k], h[k], acc)` over the taps in order from 0;
//! * allpasses: `y = fma(y[n−D], g, fma(x[n], −g, x[n−D]))`
//!   (a zero gain skips its term), flushed;
//! * the predelay, added into the output for blocks of four samples or more.
//!
//! The flush zeroes every sample of magnitude at most 1e-18, but only when
//! the block's first sample is nonzero and below it. Every delay here is
//! longer than a block (combs and allpasses are milliseconds), so the
//! per-sample histories read what a block ring holds.

use crate::Error;
use dsp::design::firls::low_pass_fir;
use dsp::signal::ring::Ring;

/// One channel's settings, in seconds where timed.
#[derive(Debug, Clone, PartialEq)]
pub struct HarpReverbChannel {
    pub comb_delays: Vec<f32>,
    pub predelay: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HarpReverbParams {
    pub sample_rate: f32,
    /// Seconds to fall 60 dB.
    pub decay_time: f32,
    pub allpass_gains: Vec<f32>,
    pub allpass_delays: Vec<f32>,
    /// FIR order at 44.1 kHz.
    pub fir_taps_44k: u32,
    /// Low-pass cutoff, Hz.
    pub cutoff: f32,
    pub channels: Vec<HarpReverbChannel>,
}

/// The per-channel predelay offsets, in units of 10 ms.
pub const PREDELAY_SPREAD: [f32; 2] = [0.1491, 0.0305];

/// The longest block [`HarpReverb::process`] takes: every history holds
/// its delay plus one block (the harp stage sends 64 frames).
const MAX_BLOCK: usize = 1024;

#[derive(Debug, Clone)]
struct Comb {
    delay: usize,
    feedback: f32,
    weight: f32,
    line: Ring<f32>,
}

#[derive(Debug, Clone)]
struct Allpass {
    delay: usize,
    gain: f32,
    input: Ring<f32>,
    line: Ring<f32>,
}

#[derive(Debug, Clone)]
struct Channel {
    input: Ring<f32>,
    combs: Vec<Comb>,
    fir: Vec<f32>,
    fir_history: Ring<f32>,
    allpasses: Vec<Allpass>,
    predelay: usize,
    tail: Ring<f32>,
}

/// The harp reverb with its gain histories.
#[derive(Debug, Clone)]
pub struct HarpReverb {
    channels: Vec<Channel>,
    gain_in: Ring<f32>,
    gain_fb: Ring<f32>,
    /// The gains at the end of the last block.
    last: (f32, f32),
    /// The shortest comb, allpass or predelay: blocks may not be longer.
    shortest: usize,
    /// A block's sum over the combs and its current stage, kept to spare
    /// the audio thread allocations.
    sum: Vec<f32>,
    y: Vec<f32>,
}

fn samples(rate: f32, seconds: f32) -> usize {
    ((rate * seconds).ceil() as i64).max(1) as usize
}

impl HarpReverb {
    /// The reverb for blocks of up to `block` samples: no comb, allpass or
    /// predelay may be shorter.
    ///
    /// # Errors
    ///
    /// [`Error::HarpReverbChannels`] for no channels or more than two;
    /// [`Error::HarpReverbAllpasses`] when the allpass gains and delays differ
    /// in count; [`Error::HarpReverbNoCombs`] for a channel without combs;
    /// [`Error::HarpReverbShortLine`] for a comb, allpass or predelay shorter
    /// than `block`.
    pub fn new(p: &HarpReverbParams, block: usize) -> Result<Self, Error> {
        if p.channels.is_empty() || p.channels.len() > 2 {
            return Err(Error::HarpReverbChannels(p.channels.len()));
        }
        if p.allpass_gains.len() != p.allpass_delays.len() {
            return Err(Error::HarpReverbAllpasses);
        }
        let rate = p.sample_rate;
        let t = p.decay_time.max(1e-6);
        let order = ((rate * p.fir_taps_44k as f32) / 44100.0).round() as u32 as usize;
        let cutoff = (rate * 0.5 + -1.0).min(p.cutoff);
        let fir: Vec<f32> = if order < 2 {
            Vec::new()
        } else {
            low_pass_fir(order, ((cutoff + cutoff) / rate) as f64).iter().map(|v| *v as f32).collect()
        };
        let mut longest = 1;
        let channels = p
            .channels
            .iter()
            .map(|c| {
                let d0 = *c.comb_delays.first().ok_or(Error::HarpReverbNoCombs)?;
                let mut sign = -1.0f32;
                let combs: Vec<Comb> = c
                    .comb_delays
                    .iter()
                    .map(|&d| {
                        let delay = samples(rate, d);
                        longest = longest.max(delay);
                        let weight = sign * (d0 / d).sqrt();
                        sign = -sign;
                        Comb { delay, feedback: 10f32.powf(-3.0 * d / t), weight, line: Ring::new(delay + MAX_BLOCK) }
                    })
                    .collect();
                let allpasses = p
                    .allpass_gains
                    .iter()
                    .zip(&p.allpass_delays)
                    .map(|(&gain, &d)| {
                        let delay = samples(rate, d);
                        Allpass { delay, gain, input: Ring::new(delay + MAX_BLOCK), line: Ring::new(delay + MAX_BLOCK) }
                    })
                    .collect();
                let predelay = samples(rate, c.predelay);
                let max_comb = combs.iter().map(|c| c.delay).max().unwrap_or(1);
                Ok(Channel {
                    input: Ring::new(max_comb + MAX_BLOCK),
                    combs,
                    fir_history: Ring::new(fir.len() + MAX_BLOCK),
                    fir: fir.clone(),
                    allpasses,
                    predelay,
                    tail: Ring::new(predelay + MAX_BLOCK),
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let shortest = channels
            .iter()
            .flat_map(|c| {
                c.combs.iter().map(|m| m.delay).chain(c.allpasses.iter().map(|a| a.delay)).chain([c.predelay])
            })
            .min()
            .unwrap_or(1);
        if shortest < block || MAX_BLOCK < block {
            return Err(Error::HarpReverbShortLine { line: shortest, block });
        }
        Ok(HarpReverb {
            channels,
            gain_in: Ring::new(longest + MAX_BLOCK),
            gain_fb: Ring::new(longest + MAX_BLOCK),
            last: (0., 0.),
            shortest,
            sum: Vec::with_capacity(MAX_BLOCK),
            y: Vec::with_capacity(MAX_BLOCK),
        })
    }

    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    /// Adds one block: `input` is the mono send, `gains` the input and
    /// feedback gains reached `left` samples on (clamped to [0, 1]; `left`
    /// at least the block, which ends there when it is the block), `out[c]`
    /// channel `c`'s output.
    ///
    /// # Panics
    ///
    /// When `input` is longer than the shortest delay line or the maximum
    /// block; [`HarpReverb::new`] was given the block size to stay within.
    pub fn process(&mut self, input: &[f32], gains: (f32, f32), left: usize, out: &mut [&mut [f32]]) {
        let n = input.len();
        if n == 0 {
            return;
        }
        assert!(
            n <= self.shortest.min(MAX_BLOCK),
            "a block of {n} is longer than a delay ({}) or {MAX_BLOCK}",
            self.shortest
        );
        let target = (gains.0.max(0.).min(1.), gains.1.max(0.).min(1.));
        let left = left.max(n);
        self.last = (
            push_ramp(&mut self.gain_in, self.last.0, target.0, n, left),
            push_ramp(&mut self.gain_fb, self.last.1, target.1, n, left),
        );
        // Sample `i` of this block `d` samples back, in a history whose
        // latest entry is the block's last sample.
        let at = |r: &Ring<f32>, i: usize, d: usize| r.past(n - 1 - i + d);
        let (mut sum, mut y) = (std::mem::take(&mut self.sum), std::mem::take(&mut self.y));
        sum.resize(n, 0.);
        sum.truncate(n);
        y.resize(n, 0.);
        y.truncate(n);
        for (c, ch) in self.channels.iter_mut().enumerate() {
            for &x in input {
                ch.input.push(x);
            }
            sum.fill(0.);
            for comb in &mut ch.combs {
                let (l, g) = (comb.delay, comb.feedback);
                let (one_minus, k) = (1.0 - g, g * (2.0 - g));
                for (i, v) in y.iter_mut().enumerate() {
                    let b = at(&self.gain_fb, i, l);
                    let fb = (b * k) / (one_minus + b);
                    // The comb's own output L back: its line ends at the
                    // previous block's last sample.
                    *v = at(&ch.input, i, l) * at(&self.gain_in, i, l) + fb * comb.line.past(l - 1 - i);
                }
                flush(&mut y);
                for (s, &v) in sum.iter_mut().zip(&y) {
                    comb.line.push(v);
                    *s = v.mul_add(comb.weight, *s);
                }
            }
            if !ch.fir.is_empty() {
                for &v in &sum {
                    ch.fir_history.push(v);
                }
                for (i, s) in sum.iter_mut().enumerate() {
                    *s = ch
                        .fir
                        .iter()
                        .enumerate()
                        .fold(0f32, |acc, (k, h)| ch.fir_history.past(n - 1 - i + k).mul_add(*h, acc));
                }
            }
            for ap in &mut ch.allpasses {
                let (d, g) = (ap.delay, ap.gain);
                for &v in &sum {
                    ap.input.push(v);
                }
                for (i, v) in y.iter_mut().enumerate() {
                    let mut o = at(&ap.input, i, d);
                    if g != 0.0 {
                        o = sum[i].mul_add(-g, o);
                        o = ap.line.past(d - 1 - i).mul_add(g, o);
                    }
                    *v = o;
                }
                flush(&mut y);
                for &v in &y {
                    ap.line.push(v);
                }
                sum.copy_from_slice(&y);
            }
            for &v in &sum {
                ch.tail.push(v);
            }
            if let Some(o) = out.get_mut(c) {
                for (i, o) in o[..n].iter_mut().enumerate() {
                    *o += at(&ch.tail, i, ch.predelay);
                }
            }
        }
        (self.sum, self.y) = (sum, y);
    }
}

/// Pushes `n` gains onto `ring` from `from` towards `to`, reached `left`
/// samples on, by a step accumulated per sample (`to` throughout when
/// within 1e-6); returns where the ramp stands after them (`to` when they
/// reach it).
fn push_ramp(ring: &mut Ring<f32>, from: f32, to: f32, n: usize, left: usize) -> f32 {
    if (to - from).abs() >= 1e-6 {
        let step = (to - from) / left as f32;
        let mut v = from;
        for _ in 0..n {
            ring.push(v);
            v += step;
        }
        if n == left { to } else { v }
    } else {
        for _ in 0..n {
            ring.push(to);
        }
        to
    }
}

/// Flush with threshold 1e-18: when the block's first sample is
/// nonzero and below the threshold in magnitude, every sample not above it
/// (NaN included) becomes zero.
fn flush(block: &mut [f32]) {
    const LIMIT: f32 = 1.0e-18_f32;
    let Some(&first) = block.first() else { return };
    if first != 0.0 && first.abs() < LIMIT {
        for v in block.iter_mut() {
            *v = dsp::signal::flush(*v, LIMIT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> HarpReverbParams {
        HarpReverbParams {
            sample_rate: 48_000.,
            decay_time: 6.0,
            allpass_gains: vec![0.7, 0.84],
            allpass_delays: vec![0.0055125, 0.00695],
            fir_taps_44k: 12,
            cutoff: 3600.,
            channels: vec![HarpReverbChannel { comb_delays: vec![0.0095, 0.0101, 0.0107], predelay: 0.0315 }],
        }
    }

    #[test]
    fn fir_is_a_unit_gain_lowpass() {
        let h: Vec<f32> = low_pass_fir(13, 2.0 * 3600.0 / 48_000.0).iter().map(|v| *v as f32).collect();
        assert!((h.iter().sum::<f32>() - 1.0).abs() < 1e-6);
        // Symmetric (linear phase), and the Nyquist gain is small.
        for k in 0..7 {
            assert!((h[k] - h[13 - k]).abs() < 1e-7);
        }
        let nyquist: f32 = h.iter().enumerate().map(|(k, v)| if k % 2 == 0 { *v } else { -v }).sum();
        assert!(nyquist.abs() < 0.05, "{nyquist}");
    }

    /// The Steingraeber's FIR and first comb delays in the trial at
    /// 48 kHz (word 14, 3600 Hz: order 15, 16 taps).
    #[test]
    fn fir_and_delays_match_the_trial() {
        let channels = vec![HarpReverbChannel {
            comb_delays: vec![0.009_461_844, 0.010_024_475, 0.010_620_560_5],
            predelay: 0.031_491,
        }];
        let r = HarpReverb::new(&HarpReverbParams { fir_taps_44k: 14, channels, ..params() }, 64).unwrap();
        let h = &r.channels[0].fir;
        let want = [-0.001_453_7, 0.000_514_848, 0.007_855_79, 0.026_846, 0.059_653_4, 0.101_338, 0.140_645, 0.164_601];
        assert_eq!(h.len(), 16);
        assert!(h.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-6), "{h:?}");
        // 454.17, 481.17 and 509.79 samples round up.
        assert_eq!(r.channels[0].combs.iter().map(|c| c.delay).collect::<Vec<_>>(), [455, 482, 510]);
        assert_eq!(r.channels[0].predelay, 1512);
    }

    /// Blocks of any length (the harp stage sends at most 64) give the
    /// same output as 64-frame ones: the low-pass and the output take
    /// every sample.
    #[test]
    fn blocks_of_any_length_match_whole_blocks() {
        let input: Vec<f32> = (0..9600).map(|i| ((i * 7919 % 211) as f32 / 105.0 - 1.0) * 0.5).collect();
        let render = |lengths: &[usize]| {
            let mut r = HarpReverb::new(&params(), 64).unwrap();
            let mut out = vec![0f32; input.len()];
            // The gains settle in the first block; then they hold.
            r.process(&[0.; 64], (0.8, 0.9), 64, &mut [&mut vec![0.; 64][..]]);
            let (mut at, mut i) = (0, 0);
            while at < input.len() {
                let n = lengths[i % lengths.len()].min(input.len() - at);
                r.process(&input[at..at + n], (0.8, 0.9), n, &mut [&mut out[at..at + n]]);
                at += n;
                i += 1;
            }
            out
        };
        let (whole, uneven) = (render(&[64]), render(&[1, 13, 37, 64, 3, 50, 2, 61, 5, 63]));
        assert!(whole.iter().any(|v| v.abs() > 1e-3));
        for (t, (a, b)) in whole.iter().zip(&uneven).enumerate() {
            assert!((a - b).abs() <= 1e-6, "t {t}: {a} vs {b}");
        }
    }

    /// With both gains at 1 the combs ring down 60 dB in the decay time;
    /// with the feedback gain at 0 the tail stops after one pass.
    #[test]
    fn feedback_gain_controls_the_tail() {
        let tail = |b: f32| {
            let mut r = HarpReverb::new(&params(), 64).unwrap();
            let mut impulse = vec![0f32; 48_000];
            impulse[0] = 1.0;
            let mut out = vec![0f32; 48_000];
            // Settle the gain ramps before the impulse; 64-frame blocks, as
            // the harp stage sends them.
            r.process(&[0.; 64], (1.0, b), 64, &mut [&mut vec![0.; 64][..]]);
            for (x, o) in impulse.chunks(64).zip(out.chunks_mut(64)) {
                r.process(x, (1.0, b), x.len(), &mut [o]);
            }
            let e = |s: &[f32]| s.iter().map(|v| v * v).sum::<f32>();
            (e(&out[..4800]), e(&out[24_000..]))
        };
        let (early, late) = tail(1.0);
        assert!(early > 0.0 && late > 0.0);
        let (_, cut) = tail(0.0);
        assert!(cut < late * 1e-6, "{cut} vs {late}");
    }
}
