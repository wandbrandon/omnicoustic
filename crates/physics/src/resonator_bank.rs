//! A bank of two-pole resonators summed into one output: the string
//! network's modes. Every mode filters the shared input with
//!
//! ```text
//! y[n] = b0·x[n] + b1·x[n−1] + a1·y[n−1] + a2·y[n−2]
//! ```
//!
//! and the bank adds the sum of all modes' `y[n]` to the output.
//!
//! Modes are stored structure-of-arrays, [`LANES`] to a SIMD vector. The
//! kernel runs [`CHAINS`] vectors side by side, so their independent
//! recurrences hide the multiply-add latency of the feedback.
use crate::mode_bank::STATE_FLOOR;
use dsp::simd::level;
use fearless_simd::{dispatch, f32x8, prelude::*};
use fearless_simd_macros::simd;

/// Modes per SIMD vector.
pub(crate) const LANES: usize = 8;
/// Vectors processed together in the inner loop.
const CHAINS: usize = 4;
/// Modes are padded to a whole number of these.
const GROUP: usize = LANES * CHAINS;
/// Every this many blocks the state is flushed below [`STATE_FLOOR`].
const FLUSH_EVERY: u32 = 5;
/// One vector's worth of modes, as stored between blocks.
type V = [f32; LANES];

/// One block of [`CHAINS`] vectors: coefficients and state of
/// `CHAINS · LANES` modes.
#[derive(Debug, Clone, Copy, Default)]
struct Group {
    b0: [V; CHAINS],
    b1: [V; CHAINS],
    a1: [V; CHAINS],
    a2: [V; CHAINS],
    y1: [V; CHAINS],
    y2: [V; CHAINS],
}

#[derive(Debug, Clone, Default)]
pub struct ResonatorBank {
    modes: usize,
    groups: Vec<Group>,
    /// The last input sample of the previous block.
    x_prev: f32,
    blocks: u32,
    /// Per-sample vector sums, reduced once per sample at the end.
    acc: Vec<V>,
}

impl ResonatorBank {
    /// A bank of `modes` silent resonators.
    pub fn new(modes: usize) -> Self {
        let mut bank = Self::default();
        bank.resize(modes);
        bank
    }

    /// Resizes to `modes` resonators, all silent and zero.
    pub fn resize(&mut self, modes: usize) {
        if self.modes == modes && !self.groups.is_empty() {
            return;
        }
        self.modes = modes;
        self.groups = vec![Group::default(); modes.div_ceil(GROUP)];
        self.blocks = 0;
    }

    pub fn modes(&self) -> usize {
        self.modes
    }

    fn slot(i: usize) -> (usize, usize, usize) {
        (i / GROUP, (i % GROUP) / LANES, i % LANES)
    }

    /// Sets mode `i` to `y[n] = b0·x[n] + b1·x[n−1] − c·y[n−1] − d·y[n−2]`.
    pub fn set_mode(&mut self, i: usize, b0: f32, b1: f32, c: f32, d: f32) {
        let (g, v, l) = Self::slot(i);
        let group = &mut self.groups[g];
        group.b0[v][l] = b0;
        group.b1[v][l] = b1;
        group.a1[v][l] = -c;
        group.a2[v][l] = -d;
    }

    /// `(y[n−2], y[n−1])` of mode `i`.
    pub fn state(&self, i: usize) -> (f32, f32) {
        let (g, v, l) = Self::slot(i);
        (self.groups[g].y2[v][l], self.groups[g].y1[v][l])
    }

    /// Silences every resonator.
    pub fn reset(&mut self) {
        for g in &mut self.groups {
            g.y1 = [[0.0; LANES]; CHAINS];
            g.y2 = [[0.0; LANES]; CHAINS];
        }
        self.x_prev = 0.0;
    }

    /// Adds the bank's response to `input` into `out` (same length).
    pub fn process(&mut self, input: &[f32], out: &mut [f32]) {
        assert_eq!(input.len(), out.len(), "resonator bank: input and output lengths differ");
        let n = input.len();
        if n == 0 {
            return;
        }
        self.blocks += 1;
        if self.blocks == FLUSH_EVERY {
            self.blocks = 0;
            self.flush();
        }
        self.acc.clear();
        self.acc.resize(n, [0.0; LANES]);
        dispatch!(level(), simd => self.accumulate(simd, input));
        // Each sample's lanes are added in lane order.
        for (o, acc) in out.iter_mut().zip(&self.acc) {
            *o += acc.iter().sum::<f32>();
        }
        self.x_prev = input[n - 1];
    }

    /// Every group's response to `input`, summed per sample into `acc`.
    #[simd]
    fn accumulate<S: Simd>(&mut self, simd: S, input: &[f32]) {
        let load = |v: &[V; CHAINS]| v.map(|v| f32x8::load_array(simd, v));
        for g in &mut self.groups {
            let (b0, b1, a1, a2) = (load(&g.b0), load(&g.b1), load(&g.a1), load(&g.a2));
            let (mut y1, mut y2) = (load(&g.y1), load(&g.y2));
            let mut xp = f32x8::splat(simd, self.x_prev);
            for (acc, &x) in self.acc.iter_mut().zip(input) {
                let x = f32x8::splat(simd, x);
                let mut sum = f32x8::splat(simd, 0.0);
                for c in 0..CHAINS {
                    // The input and y[n−2] terms are off the feedback path;
                    // only a1·y[n−1] waits for the previous sample.
                    let partial = a2[c].mul_add_precise(y2[c], b1[c].mul_add_precise(xp, b0[c] * x));
                    let y = a1[c].mul_add_precise(y1[c], partial);
                    y2[c] = y1[c];
                    y1[c] = y;
                    sum += y;
                }
                *acc = (f32x8::load_array(simd, *acc) + sum).to_array();
                xp = x;
            }
            g.y1 = y1.map(fearless_simd::SimdBase::to_array);
            g.y2 = y2.map(fearless_simd::SimdBase::to_array);
        }
    }

    fn flush(&mut self) {
        for g in &mut self.groups {
            for y in g.y1.iter_mut().chain(g.y2.iter_mut()).flatten() {
                // A NaN state is zeroed too.
                *y = dsp::signal::flush(*y, STATE_FLOOR);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bank against the difference equation evaluated mode by mode in
    /// f64.
    #[test]
    fn matches_the_difference_equation() {
        let modes = 37;
        let mut bank = ResonatorBank::new(modes);
        let coef: Vec<[f32; 4]> = (0..modes)
            .map(|i| {
                let w = 0.01 + 0.03 * i as f32;
                let r = 0.999 - 0.0005 * i as f32;
                [0.1 + 0.01 * i as f32, -0.05, 2.0 * r * w.cos(), r * r]
            })
            .map(|[b0, b1, two_r_cos, r2]| [b0, b1, -two_r_cos, r2])
            .collect();
        for (i, c) in coef.iter().enumerate() {
            bank.set_mode(i, c[0], c[1], c[2], c[3]);
        }
        let input: Vec<f32> =
            (0..512).map(|n| if n % 97 == 0 { 1.0 } else { 0.01 * ((n * 7 % 13) as f32 - 6.0) }).collect();
        let mut out = vec![0f32; input.len()];
        for (x, o) in input.chunks(64).zip(out.chunks_mut(64)) {
            bank.process(x, o);
        }
        let mut want = vec![0f64; input.len()];
        for c in &coef {
            let (b0, b1, a1, a2) = (c[0] as f64, c[1] as f64, -c[2] as f64, -c[3] as f64);
            let (mut y1, mut y2, mut xp) = (0f64, 0f64, 0f64);
            for (n, &x) in input.iter().enumerate() {
                let y = b0 * x as f64 + b1 * xp + a1 * y1 + a2 * y2;
                y2 = y1;
                y1 = y;
                xp = x as f64;
                want[n] += y;
            }
        }
        let peak = want.iter().fold(0f64, |m, v| m.max(v.abs()));
        let err = out.iter().zip(&want).fold(0f64, |m, (a, b)| m.max((*a as f64 - b).abs()));
        assert!(err < peak * 1e-4, "max error {err} against peak {peak}");
    }

    #[test]
    fn layout_round_trips() {
        let mut bank = ResonatorBank::new(70);
        bank.set_mode(69, 1.0, 2.0, 3.0, 4.0);
        let (g, v, l) = ResonatorBank::slot(69);
        assert_eq!(bank.groups[g].a1[v][l], -3.0);
        assert_eq!(bank.state(69), (0.0, 0.0));
    }

    #[test]
    fn flush_zeroes_tiny_states_only() {
        let mut bank = ResonatorBank::new(8);
        bank.groups[0].y1[0][0] = 1e-19;
        bank.groups[0].y1[0][1] = 2e-18;
        bank.groups[0].y2[0][2] = -1e-19;
        bank.flush();
        assert_eq!(bank.groups[0].y1[0][0], 0.0);
        assert_eq!(bank.groups[0].y1[0][1], 2e-18);
        assert_eq!(bank.groups[0].y2[0][2], 0.0);
    }
}
