//! The output upsampler for host rates above the engine's rate.
//!
//! The engine runs at 44.1 or 48 kHz. For a host rate r it runs at r·M/L,
//! with (L, M) the entry of a nine-row table whose L/M is
//! nearest to r / 48 kHz; at 44.1 and 48 kHz that is 1/1 and no upsampler
//! runs. The rows with L > 1 all have M = 1: the output is the engine's
//! interpolated by L.
//!
//! The interpolator is a polyphase FIR: a least-squares low-pass of order
//! 2·q·L (q = 10) with its band edge at 1/L of the engine's Nyquist (the
//! edge 1/(2L) + 1/(2L) in double), times a Kaiser window (β = 10) and L.
//! Each engine sample gives L outputs, phase p from taps p, p + L, ….
//!
//! This is the vendor's streaming resampler, not the piano's whole-signal
//! `pqresample` (whose edge rounds through float and whose length follows
//! max(L, M)); it reuses the same least-squares and window designs. It is
//! ported to the mathematics, not to the bit: the original sums its dot
//! products as four interleaved partial sums per L.
//!
//! In the original it runs between the master gain and the peak limiter,
//! which (with the metering and the safety clip) then work at the host
//! rate ([`super::output::OutputStage`]).

use dsp::design::firls::firls;
use dsp::design::window::kaiser;

/// The ratio table: (L, M), engine rate = host rate · M / L.
pub const RATIOS: [(u32, u32); 9] = [(1, 4), (1, 2), (1, 1), (2, 1), (4, 1), (5, 1), (8, 1), (12, 1), (16, 1)];

/// The rate the table's ratios are measured against. Inferred: it makes
/// every standard host rate land on 44.1 or 48 kHz.
pub const REFERENCE_RATE: f32 = 48_000.0;

/// The upsampler's design quality and window.
const QUALITY: u32 = 10;
const KAISER_BETA: f64 = 10.0;

/// The table row for `host_rate`: the nearest ratio, the
/// first on a tie).
pub fn ratio(host_rate: f32) -> (u32, u32) {
    let x = host_rate / REFERENCE_RATE;
    let mut best = (f32::INFINITY, RATIOS[0]);
    for &(l, m) in &RATIOS {
        let d = (x - l as f32 / m as f32).abs();
        if d < best.0 {
            best = (d, (l, m));
        }
    }
    best.1
}

/// The engine rate for `host_rate`, and the upsampling factor L; `None`
/// for the rows that would need the engine above the host rate.
pub fn engine_rate(host_rate: f32) -> Option<(f32, u32)> {
    match ratio(host_rate) {
        (1, 1) => Some((host_rate, 1)),
        (l, 1) => Some((host_rate / l as f32, l)),
        _ => None,
    }
}

/// An interpolator by L for `channels` channels.
#[derive(Debug, Clone, PartialEq)]
pub struct Upsampler {
    pub factor: usize,
    /// Phase-major taps: phase p holds taps p, p + L, …
    pub table: Vec<f32>,
    /// Taps per phase.
    pub per_phase: usize,
    /// Per channel, the last `per_phase` engine samples, newest first.
    history: Vec<Vec<f32>>,
}

impl Upsampler {
    pub fn new(factor: u32, channels: usize) -> Self {
        let l = factor as usize;
        let order = (2 * QUALITY * factor) as usize;
        let half = 1.0 / f64::from(2 * factor);
        let edge = half + half;
        let mut h = firls(order, &[0.0, edge, edge, 1.0], &[vec![1.0, 1.0, 0.0, 0.0]], &[1.0, 1.0]).remove(0);
        let w = kaiser(KAISER_BETA, h.len());
        for (v, w) in h.iter_mut().zip(&w) {
            *v = *v * w * f64::from(factor);
        }
        let per_phase = h.len().div_ceil(l);
        h.resize(per_phase * l, 0.0);
        let mut table = vec![0.0f32; per_phase * l];
        for p in 0..l {
            for k in 0..per_phase {
                table[p * per_phase + k] = h[p + k * l] as f32;
            }
        }
        Upsampler { factor: l, table, per_phase, history: vec![vec![0.0; per_phase]; channels] }
    }

    /// Channel `c`'s `input` interpolated into `output` (L × as long).
    pub fn process(&mut self, c: usize, input: &[f32], output: &mut [f32]) {
        let (l, per) = (self.factor, self.per_phase);
        let history = &mut self.history[c];
        for (n, &x) in input.iter().enumerate() {
            history.rotate_right(1);
            history[0] = x;
            for p in 0..l {
                let taps = &self.table[p * per..(p + 1) * per];
                output[n * l + p] = taps.iter().zip(history.iter()).map(|(a, b)| a * b).sum();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_standard_rates_run_the_engine_at_44_1_or_48_khz() {
        for (host, engine, l) in [
            (44_100.0, 44_100.0, 1),
            (48_000.0, 48_000.0, 1),
            (88_200.0, 44_100.0, 2),
            (96_000.0, 48_000.0, 2),
            (176_400.0, 44_100.0, 4),
            (192_000.0, 48_000.0, 4),
        ] {
            assert_eq!(engine_rate(host), Some((engine, l)), "{host}");
        }
    }

    #[test]
    fn a_constant_comes_through_at_unit_gain() {
        let mut up = Upsampler::new(2, 1);
        let input = vec![1.0f32; 256];
        let mut out = vec![0.0f32; 512];
        up.process(0, &input, &mut out);
        for v in &out[300..] {
            assert!((v - 1.0).abs() < 1e-3, "{v}");
        }
    }
}
