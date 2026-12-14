//! A polyphase resampler. Every caller in the engine uses quality 10.
//!
//! The ratio is approximated by a continued fraction L/M. The prototype
//! low-pass is a least-squares FIR of length 2·q·max(L, M) + 1 with its band
//! edge at 1/max(L, M) of Nyquist, times a Kaiser window (beta 10) and L. It
//! is stored phase-major: phase p holds taps p, p + L, p + 2L, ...

use crate::design::firls::firls;
use crate::design::window::kaiser;
use crate::math::{Rounding, continued_fraction, ordered_sum};
use std::sync::{Arc, Mutex};

/// The polyphase table with the up (L) and down (M) factors and filter
/// length. Clones share the table.
#[derive(Clone, Debug)]
pub struct Resampler {
    table: Arc<[f32]>,
    up: usize,
    down: usize,
    len: usize,
}

/// The continued-fraction approximation of a ratio (to 1e-5), as
/// (numerator, denominator).
fn fraction(ratio: f32) -> (usize, usize) {
    let (p, q) = continued_fraction(ratio as f64, Rounding::Truncate);
    ((p as i32).unsigned_abs() as usize, (q as i32).unsigned_abs() as usize)
}

impl Resampler {
    /// `ratio` is output rate / input rate (an f32 quotient at every call
    /// site). The filter design (a least-squares FIR of order up to several
    /// thousand) is made once per ratio and quality and shared.
    pub fn new(ratio: f32, quality: usize) -> Self {
        static DESIGNED: Mutex<Vec<(u32, usize, Resampler)>> = Mutex::new(Vec::new());
        let known = |designs: &[(u32, usize, Resampler)]| {
            designs.iter().find(|(r, q, _)| *r == ratio.to_bits() && *q == quality).map(|(_, _, d)| d.clone())
        };
        if let Some(d) = DESIGNED.lock().ok().and_then(|d| known(&d)) {
            return d;
        }
        let d = Self::design(ratio, quality);
        if let Ok(mut designs) = DESIGNED.lock()
            && known(&designs).is_none()
        {
            designs.push((ratio.to_bits(), quality, d.clone()));
        }
        d
    }

    fn design(ratio: f32, quality: usize) -> Self {
        let (up, down) = fraction(ratio);
        if up == 1 && down == 1 {
            return Self { table: Arc::from([]), up, down, len: 0 };
        }
        let wide = up.max(down);
        let order = 2 * quality * wide;
        let len = order | 1;
        let half = (0.5 / wide as f64) as f32;
        let edge = (half + half) as f64;
        let mut h = firls(order, &[0.0, edge, edge, 1.0], &[vec![1.0, 1.0, 0.0, 0.0]], &[1.0, 1.0]).remove(0);
        let w = kaiser(10.0, len);
        for (v, w) in h.iter_mut().zip(&w) {
            *v = *v * w * up as f64;
        }
        let per = len.div_ceil(up);
        h.resize(per * up, 0.0);
        let mut table = vec![0.0f32; per * up];
        for p in 0..up {
            for k in 0..per {
                table[p * per + k] = h[p + k * up] as f32;
            }
        }
        Self { table: Arc::from(table), up, down, len }
    }

    /// The polyphase table (phase-major).
    pub fn table(&self) -> &[f32] {
        &self.table
    }

    /// (L, M).
    pub fn ratio(&self) -> (usize, usize) {
        (self.up, self.down)
    }

    /// Resamples interleaved `channels`: the output holds
    /// max(channels, ⌊frames·L/M⌋) frames, padded with zero frames to a
    /// multiple of 64. No channels give no output.
    pub fn process(&self, input: &[f32], channels: usize) -> Vec<f32> {
        if self.up == 1 && self.down == 1 {
            return input.to_vec();
        }
        if input.is_empty() || channels == 0 {
            return Vec::new();
        }
        let frames_in = input.len() / channels;
        let frames = ((frames_in as f64 * self.up as f64) / self.down as f64) as usize;
        let frames = frames.max(channels);
        let mut out = vec![0.0f32; ((frames + 63) & !63) * channels];
        let per = self.table.len() / self.up;
        // The input followed by one table's worth of zeros.
        let mut buf = vec![0.0f32; input.len() + self.table.len() * channels];
        buf[..input.len()].copy_from_slice(input);
        let start = self.len / 2;
        let at = |j: usize| start + j * self.down;
        if channels == 1 {
            fill(&mut out[..frames], |j| {
                let t = at(j);
                let i = t / self.up;
                let taps = &self.table[(t - i * self.up) * per..][..per.min(i + 1)];
                dot_reversed(taps, &buf[..=i])
            });
        } else {
            for j in 0..frames {
                let t = at(j);
                let i = t / self.up;
                let taps = &self.table[(t - i * self.up) * per..][..per.min(i + 1)];
                for c in 0..channels {
                    let mut s = 0.0f32;
                    for (k, &h) in taps.iter().enumerate() {
                        s = buf[(i - k) * channels + c].mul_add(h, s);
                    }
                    out[j * channels + c] = s;
                }
            }
        }
        out
    }
}

/// Σ taps[k]·x[last − k], summed in the order of [`ordered_sum`].
#[inline]
fn dot_reversed(taps: &[f32], x: &[f32]) -> f32 {
    debug_assert!(taps.len() <= x.len());
    ordered_sum(0.0, taps.iter().copied().zip(x.iter().rev().copied()))
}

/// Fills `out[j] = f(j)`; the samples are independent, so they are computed
/// in parallel (bit-for-bit the serial result).
fn fill(out: &mut [f32], f: impl Fn(usize) -> f32 + Sync) {
    use rayon::prelude::*;
    out.par_iter_mut().enumerate().for_each(|(j, v)| *v = f(j));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractions_of_the_engine_rates() {
        assert_eq!(fraction(48000.0 / 44100.0), (160, 147));
        assert_eq!(fraction(1.0), (1, 1));
        assert_eq!(fraction(0.5), (1, 2));
    }
}
