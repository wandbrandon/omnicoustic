//! Feedback-delay reverb behind the Legacy rooms and the electric pianos'
//! pickup "soundboard", run block by block: combs, then allpasses and
//! pre-delay.
//!
//! Every stage is a delay line of `block`-sample blocks, with
//! `(((block − 1 + length) / block) + 4) & !3` blocks. A block reads its
//! sources at `start + i − D` before (or while) it is written, in sample
//! order, so delays shorter than a block read what the line held one ring
//! ago or what the block just wrote.
//! Delays are `ceil(rate · seconds)`, at least 1.
//!
//! Per block: the input goes into the input line; each comb c writes
//! `in[n − D_c] + fb_c · c[n − D_c]` and adds `out_c · c[n]` into the bus
//! (cleared each block); each allpass a reads its predecessor p as
//! `p[n − D_a] − g_a · p[n] + g_a · a[n − D_a]` (blocks whose first sample
//! is non-zero but below 1e−18 are flushed); the output line
//! reads the last stage `pre_delay` samples back.

/// The reverb's parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    pub rate: f32,
    pub block: usize,
    /// Comb feedback gains, delays (s) and output gains.
    pub comb_feedback: Vec<f32>,
    pub comb_delay: Vec<f32>,
    pub comb_output: Vec<f32>,
    /// Allpass gains and delays (s).
    pub allpass_gain: Vec<f32>,
    pub allpass_delay: Vec<f32>,
    /// Pre-delay (s).
    pub pre_delay: f32,
}

struct Line {
    block: usize,
    buf: Vec<f32>,
    start: usize,
    current: usize,
}

impl Line {
    fn new(block: usize, length: usize) -> Self {
        let blocks = (length.div_ceil(block) + 4) & !3;
        // As if the last block were just written: the first advance starts at 0.
        Line { block, buf: vec![0.0; blocks * block], start: 0, current: blocks - 1 }
    }

    fn advance(&mut self, clear: bool) {
        let blocks = self.buf.len() / self.block;
        self.current = (self.current + 1) % blocks;
        self.start = self.current * self.block;
        if clear {
            self.buf[self.start..self.start + self.block].fill(0.0);
        }
    }

    fn at(&self, i: usize, delay: usize) -> usize {
        let n = self.buf.len();
        (self.start + i + n - delay % n) % n
    }
}

fn samples(rate: f32, seconds: f32) -> usize {
    ((rate * seconds).ceil() as usize).max(1)
}

/// The reverb's response to a unit impulse over `seconds`:
/// whole blocks of `round(seconds · rate)` samples, values below 1e−5 of
/// the peak zeroed, trailing zeros dropped).
pub fn impulse(p: &Params, seconds: f32) -> Vec<f32> {
    let b = p.block.max(1);
    let combs: Vec<usize> = p.comb_delay.iter().map(|&d| samples(p.rate, d)).collect();
    let aps: Vec<usize> = p.allpass_delay.iter().map(|&d| samples(p.rate, d)).collect();
    let pre = (p.rate * p.pre_delay).ceil() as usize;
    let mut input = Line::new(b, combs.iter().copied().max().unwrap_or(0));
    let mut comb_lines: Vec<Line> = combs.iter().map(|&d| Line::new(b, d)).collect();
    let mut bus = Line::new(b, aps.first().copied().unwrap_or(pre));
    let mut ap_lines: Vec<Line> =
        (0..aps.len()).map(|i| Line::new(b, aps[i].max(aps.get(i + 1).copied().unwrap_or(pre)))).collect();
    let mut out = Line::new(b, 0);
    let total = (seconds * p.rate) as usize;
    let mut res = Vec::with_capacity(total + b);
    let mut done = 0;
    while done < total {
        input.advance(false);
        for i in 0..b {
            input.buf[input.start + i] = if done == 0 && i == 0 { 1.0 } else { 0.0 };
        }
        bus.advance(true);
        for (k, c) in comb_lines.iter_mut().enumerate() {
            let (d, g, o) = (combs[k], p.comb_feedback[k], p.comb_output[k]);
            c.advance(false);
            for i in 0..b {
                c.buf[c.start + i] = input.buf[input.at(i, d)];
            }
            for i in 0..b {
                let j = c.at(i, d);
                c.buf[c.start + i] += g * c.buf[j];
            }
            for i in 0..b {
                bus.buf[bus.start + i] += o * c.buf[c.start + i];
            }
        }
        for k in 0..ap_lines.len() {
            let (d, g) = (aps[k], p.allpass_gain[k]);
            let (before, rest) = ap_lines.split_at_mut(k);
            let a = &mut rest[0];
            let prev: &Line = if k == 0 { &bus } else { &before[k - 1] };
            a.advance(false);
            for i in 0..b {
                a.buf[a.start + i] = prev.buf[prev.at(i, d)];
            }
            for i in 0..b {
                a.buf[a.start + i] += -g * prev.buf[prev.start + i];
            }
            for i in 0..b {
                let j = a.at(i, d);
                a.buf[a.start + i] += g * a.buf[j];
            }
            let blk = &mut a.buf[a.start..a.start + b];
            let flush = 1.0e-18_f32;
            if blk[0] != 0.0 && blk[0].abs() < flush {
                for v in blk.iter_mut() {
                    *v = dsp::signal::flush(*v, flush);
                }
            }
        }
        let last: &Line = ap_lines.last().unwrap_or(&bus);
        out.advance(false);
        for i in 0..b {
            out.buf[out.start + i] = last.buf[last.at(i, pre)];
        }
        res.extend_from_slice(&out.buf[out.start..out.start + b]);
        done += b;
    }
    let peak = res.iter().fold(0f32, |m, v| m.max(v.abs())) * 1e-5;
    for v in &mut res {
        if v.abs() < peak {
            *v = 0.0;
        }
    }
    while res.last() == Some(&0.0) {
        res.pop();
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MKII (Vintage Tines MKII) pickup 10001: checkpoints of the trial's own
    /// result (9449 samples, every sample equal in a full comparison).
    #[test]
    fn mkii_pickup_impulse_matches_the_trial() {
        let p = Params {
            rate: 48000.0,
            block: 64,
            comb_feedback: vec![0.05; 10],
            comb_delay: vec![
                0.01102401,
                0.011447452,
                0.017689737,
                0.019991457,
                0.028563239,
                0.034025654,
                0.042125795,
                0.05248966,
                0.06535941,
                0.08194314,
            ],
            comb_output: vec![-0.01, 0.01, -0.01, 0.01, -0.01, 0.009, -0.008, 0.007, -0.006, 0.005],
            allpass_gain: vec![0.05],
            allpass_delay: vec![0.00034013606],
            pre_delay: 0.0,
        };
        let r = impulse(&p, 0.2);
        assert_eq!(r.len(), 9449);
        assert_eq!(r.iter().filter(|v| **v != 0.0).count(), 124);
        assert!((r[530] - 0.0005).abs() < 1e-9);
        assert!((r[547] + 0.009975).abs() < 1e-7);
        assert!((r[567] - 0.009975).abs() < 1e-7);
    }
}
