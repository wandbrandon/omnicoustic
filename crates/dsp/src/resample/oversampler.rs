//! The 4× resampler: a polyphase upsampler and a decimator through a ring
//! of partial sums, both on one 31-tap low-pass ([`kernel`]). Tap group k,
//! phase p is `h[4k + p]`.
//!
//! [`OversamplerX4`] runs a block up (mode 0) and a block down (mode 1);
//! `physics::tine::Preamp` runs [`upsample_frame`] and [`decimate_frame`]
//! per sample with its clipper between them.

use crate::design::firls::firls1;
use crate::design::window::kaiser;
use std::sync::OnceLock;

/// The 32-float polyphase kernel: firls of order 30 times a Kaiser window
/// (beta 2), cast to float and padded to 32.
///
/// # Panics
///
/// Only on a bug here: the filter design returns 31 taps for order 30.
pub fn kernel() -> &'static [f32; 32] {
    static K: OnceLock<[f32; 32]> = OnceLock::new();
    K.get_or_init(|| {
        // Float constants, widened.
        let edges = [0.0f32, 0.17, 0.24, 0.4, 0.4, 0.6, 0.6, 0.9, 0.9, 1.0].map(f64::from);
        let desired = [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let weights = [1.0, 1.0, 100.0, 1.0, 100.0];
        let h = firls1(30, &edges, &desired, &weights);
        assert_eq!(h.len(), 31, "oversampler kernel length");
        let w = kaiser(2.0, 31);
        let mut out = [0.0f32; 32];
        for i in 0..31 {
            out[i] = (h[i] * w[i]) as f32;
        }
        out
    })
}

/// One input through the upsampler: four outputs from the 8 previous
/// inputs ×4 (newest last), fused in the build's order (tap groups 6, 7,
/// 5, 4, 3, 2, 1, 0); then `4·x` joins the history.
#[inline]
pub fn upsample_frame(h: &[f32; 32], history: &mut [f32; 8], x: f32) -> [f32; 4] {
    let tap = |k: usize, p: usize| h[4 * k + p];
    let w = *history;
    let mut frame = [0.0f32; 4];
    for (p, u) in frame.iter_mut().enumerate() {
        *u = tap(6, p) * w[1];
        for (k, j) in [(7, 0), (5, 2), (4, 3), (3, 4), (2, 5), (1, 6), (0, 7)] {
            *u = tap(k, p).mul_add(w[j], *u);
        }
    }
    history.copy_within(1..8, 0);
    history[7] = x * 4.0;
    frame
}

/// One frame of four through the decimator's ring of 8 partial sums: the
/// slot due at `at` takes group 7 and is summed into the output, the next
/// six take groups 6 down to 1, and the freed slot starts again at group 0.
#[inline]
pub fn decimate_frame(h: &[f32; 32], ring: &mut [[f32; 4]; 8], at: usize, frame: [f32; 4]) -> f32 {
    let tap = |k: usize, p: usize| h[4 * k + p];
    let mut acc = ring[at];
    for l in 0..4 {
        acc[l] = frame[l].mul_add(tap(7, l), acc[l]);
    }
    let out = (acc[0] + acc[2]) + (acc[1] + acc[3]);
    for d in 1..7 {
        let slot = &mut ring[(at + d) & 7];
        for l in 0..4 {
            slot[l] = frame[l].mul_add(tap(7 - d, l), slot[l]);
        }
    }
    ring[(at + 7) & 7] = std::array::from_fn(|l| frame[l] * tap(0, l));
    out
}

/// 4x oversampler with per-channel histories (the state
/// vector holds every channel's 8 scaled inputs, then every channel's
/// decimator ring of 8×4 partial sums).
#[derive(Clone, Debug)]
pub struct OversamplerX4 {
    up: Vec<[f32; 8]>,
    down: Vec<[[f32; 4]; 8]>,
}

impl OversamplerX4 {
    pub fn new(channels: usize) -> Self {
        Self { up: vec![[0.0; 8]; channels], down: vec![[[0.0; 4]; 8]; channels] }
    }

    pub fn channels(&self) -> usize {
        self.up.len()
    }

    pub fn reset(&mut self) {
        self.up.fill([0.0; 8]);
        self.down.fill([[0.0; 4]; 8]);
    }

    /// Mode 0: four outputs per input ([`upsample_frame`]). Inputs are
    /// taken four at a time; a tail of fewer than four is left alone.
    pub fn upsample(&mut self, ch: usize, input: &[f32], output: &mut [f32]) {
        let h = kernel();
        let w = &mut self.up[ch];
        let n = input.len() & !3;
        for (x, out) in input[..n].iter().zip(output.chunks_exact_mut(4)) {
            out.copy_from_slice(&upsample_frame(h, w, *x));
        }
    }

    /// Mode 1: one output per four inputs ([`decimate_frame`]). The ring
    /// position restarts at 0 with every call.
    pub fn downsample(&mut self, ch: usize, input: &[f32], output: &mut [f32]) {
        let h = kernel();
        let ring = &mut self.down[ch];
        for (m, (o, frame)) in output.iter_mut().zip(input.chunks_exact(4)).enumerate() {
            *o = decimate_frame(h, ring, m & 7, [frame[0], frame[1], frame[2], frame[3]]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_is_symmetric_lowpass_with_unity_dc() {
        let h = kernel();
        let dc: f32 = h.iter().sum();
        assert!((dc - 1.0).abs() < 0.02, "{dc}");
        for i in 0..31 {
            assert!((h[i] - h[30 - i]).abs() < 1e-6);
        }
        assert_eq!(h[31], 0.0);
        // The stopband centred on the first image (0.5 of 4x Nyquist) is deep.
        let mag = |f: f64| {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, v) in h.iter().enumerate() {
                let w = std::f64::consts::PI * f * i as f64;
                re += *v as f64 * w.cos();
                im -= *v as f64 * w.sin();
            }
            (re * re + im * im).sqrt()
        };
        assert!(mag(0.5) < 0.01, "{}", mag(0.5));
        assert!((mag(0.05) - 1.0).abs() < 0.05);
    }

    #[test]
    fn round_trip_passes_low_frequencies() {
        let mut os = OversamplerX4::new(1);
        let n = 2048;
        let x: Vec<f32> = (0..n).map(|i| (2.0 * std::f32::consts::PI * 0.01 * i as f32).sin()).collect();
        let mut up = vec![0.0; 4 * n];
        os.upsample(0, &x, &mut up);
        let mut y = vec![0.0; n];
        os.downsample(0, &up, &mut y);
        // A pure delay plus small ripple: compare RMS over the tail.
        let r = |v: &[f32]| (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt();
        assert!((r(&y[512..]) - r(&x[512..])).abs() < 0.05, "{} {}", r(&y[512..]), r(&x[512..]));
    }
}
