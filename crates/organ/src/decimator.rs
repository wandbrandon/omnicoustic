//! The oversampled pipe's decimators: polyphase FIR filters that take the
//! internal rate down by 2 or 4 (the trial's `Decimator2`, `Decimator4`).
//!
//! Each reads its input 4 samples at a time and spreads input × tap-vector
//! products over a ring of 4-lane partial sums (a polyphase delay line: a
//! partial sum collects the products that reach one output over successive
//! input groups). An output sample is the sum of one partial sum's lanes,
//! (l₀ + l₂) + (l₁ + l₃). Each product is rounded to f32 before it is added.

use crate::audio::AudioBuf;
use dsp::math::lane_sum;

/// The decimator by 4's taps h[0..16] (the rest mirror them; h[31] = 0).
const DECIMATOR4_TAPS: [f32; 16] = [
    7.8233564e-4,
    3.1885258e-3,
    6.529e-3,
    9.545507e-3,
    8.894359e-3,
    1.6309523e-3,
    -1.0993753e-2,
    -2.494712e-2,
    -3.283883e-2,
    -2.6704e-2,
    -2.0718612e-3,
    4.042378e-2,
    9.443581e-2,
    1.484411e-1,
    1.8838353e-1,
    2.0309962e-1,
];
/// The decimator by 2's 13 symmetric taps.
const DECIMATOR2_TAPS: [f32; 13] = [
    1.8701615e-3,
    -2.024252e-2,
    -4.8067514e-2,
    -1.9164551e-2,
    1.089612e-1,
    2.8033584e-1,
    3.608028e-1,
    2.8033584e-1,
    1.089612e-1,
    -1.9164551e-2,
    -4.8067514e-2,
    -2.024252e-2,
    1.8701615e-3,
];

/// The decimator by 4's 32 taps: h[0..16], those but the last mirrored,
/// then 0.
pub fn decimator4_taps() -> Vec<f32> {
    let half: Vec<f32> = DECIMATOR4_TAPS.to_vec();
    let mut taps = half.clone();
    taps.extend(half[..15].iter().rev());
    taps.push(0.0);
    taps
}

/// ring[at] + x·taps (lane by lane).
#[inline]
fn accumulate(ring: &mut [f32], at: usize, x: &[f32], taps: &[f32]) {
    for k in 0..4 {
        ring[4 * at + k] += x[k] * taps[k];
    }
}

#[inline]
fn store(ring: &mut [f32], at: usize, x: &[f32], taps: &[f32]) {
    for k in 0..4 {
        ring[4 * at + k] = x[k] * taps[k];
    }
}

#[inline]
fn take(ring: &[f32], at: usize, x: &[f32], taps: &[f32]) -> f32 {
    lane_sum(std::array::from_fn(|k| ring[4 * at + k] + x[k] * taps[k]))
}

/// Halves the rate: two 16-tap phases, each with a ring of 4 accumulators
/// per channel, giving the even (A) and odd (B) output samples.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Decimator2 {
    pub taps_a: Vec<f32>,
    pub taps_b: Vec<f32>,
    /// 32 per channel: ring A's 4 accumulators, then ring B's.
    pub state: Vec<f32>,
    pub channels: u32,
    /// Where each ring's current accumulator is (mod 4).
    pub phase_a: u64,
    pub phase_b: u64,
}

impl Decimator2 {
    /// A decimator by 2 for `channels` channels, its rings empty.
    pub fn new(channels: u32) -> Self {
        let h: Vec<f32> = DECIMATOR2_TAPS.to_vec();
        let mut taps_a = h.clone();
        taps_a.extend([0.0; 3]);
        let mut taps_b = vec![0.0; 2];
        taps_b.extend(&h);
        taps_b.push(0.0);
        Decimator2 { taps_a, taps_b, state: vec![0.0; 32 * channels as usize], channels, phase_a: 0, phase_b: 0 }
    }

    /// `input` has twice `output`'s frames and the same channels.
    pub fn process(&mut self, input: &AudioBuf, output: &mut AudioBuf) {
        debug_assert!(self.channels == input.channels && self.channels == output.channels);
        debug_assert!(input.frames == 2 * output.frames);
        let n = output.frames as u64;
        for c in 0..self.channels as usize {
            if n == 0 {
                continue;
            }
            let (ring_a, ring_b) = self.state[32 * c..32 * c + 32].split_at_mut(16);
            let input_at = c * input.frames as usize;
            let output_at = c * output.frames as usize;
            for i in 0..(n - 1) / 2 + 1 {
                let x = &input.data[input_at + 4 * i as usize..input_at + 4 * i as usize + 4];
                for (ring, taps, phase, lane) in
                    [(&mut *ring_a, &self.taps_a, self.phase_a, 0), (&mut *ring_b, &self.taps_b, self.phase_b, 1)]
                {
                    let p = phase.wrapping_add(i);
                    let at = (p & 3) as usize;
                    output.data[output_at + 2 * i as usize + lane] = take(ring, at, x, &taps[12..16]);
                    accumulate(ring, (p.wrapping_add(1) & 3) as usize, x, &taps[8..12]);
                    accumulate(ring, at ^ 2, x, &taps[4..8]);
                    store(ring, (p.wrapping_sub(1) & 3) as usize, x, &taps[0..4]);
                }
            }
        }
        self.phase_a = self.phase_a.wrapping_add(n >> 1) & 3;
        self.phase_b = self.phase_b.wrapping_add(n >> 1) & 3;
    }
}

/// Quarters the rate: 32 taps (8 vectors) and a ring of 8 accumulators per
/// channel. The ring position restarts at 0 every call, so a block is a
/// multiple of 8 output frames in use.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Decimator4 {
    pub taps: Vec<f32>,
    /// 8 per channel used by the upsampling direction (not ported), then
    /// 32 per channel: the decimating ring.
    pub state: Vec<f32>,
    pub channels: u32,
}

impl Decimator4 {
    /// `input` has four times `output`'s frames and the same channels
    /// (the original's decimating direction).
    pub fn process(&mut self, input: &AudioBuf, output: &mut AudioBuf) {
        debug_assert!(self.channels == input.channels && self.channels == output.channels);
        let nch = self.channels as usize;
        let n = output.frames as usize;
        let taps = &self.taps;
        for c in 0..nch {
            let ring = &mut self.state[8 * nch + 32 * c..8 * nch + 32 * c + 32];
            let input_at = c * input.frames as usize;
            let output_at = c * output.frames as usize;
            for i in 0..n {
                let x = &input.data[input_at + 4 * i..input_at + 4 * i + 4];
                let at = i & 7;
                let tap = |k: usize| &taps[4 * k..4 * k + 4];
                output.data[output_at + i] = take(ring, at, x, tap(7));
                for (ahead, k) in [(1, 6), (2, 5), (3, 4), (4, 3), (5, 2), (6, 1)] {
                    accumulate(ring, (i + ahead) & 7, x, tap(k));
                }
                store(ring, i.wrapping_sub(1) & 7, x, tap(0));
            }
        }
    }
}
