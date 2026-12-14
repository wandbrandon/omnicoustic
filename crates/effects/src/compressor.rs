//! Compressor with a running-sum RMS detector (a window of channel-summed
//! squares) and a lookahead delay line (an 8-wide ring with a power-of-two
//! length).
//!
//! Parameters:
//! * `[1]` mix (0 = dry, 1 = compressed)
//! * `[2]` ratio
//! * `[3]` make-up gain in dB
//! * `[4]` threshold in dB
//! * `[5]` attack in ms
//! * `[6]` release in ms
//! * `[7]` knee half-width in dB
//!
//! The detector is the RMS over `n = round(min(attack/2, 1.5 ms) * fs)`
//! samples of the channel-summed squares, followed by a one-pole attack or
//! release with `coef = 10^(-0.5 / (t*fs))`. The audio is delayed by
//! `round(16 * fs / 44100)` samples (lookahead).

use crate::{AudioEffect, EffectKind, EffectSetup, ProcessContext, param};
use dsp::math::{db_to_gain, gain_to_db};

/// Running sum: the sum is updated by differences and recomputed in
/// order after 1001 updates or when it goes negative.
#[derive(Clone, Debug, Default)]
pub(crate) struct RunningSum {
    ring: Vec<f32>,
    pos: usize,
    since_recompute: u32,
    sum: f32,
}

impl RunningSum {
    pub(crate) fn new(len: usize) -> Self {
        Self { ring: vec![0.0; len.max(1)], pos: 0, since_recompute: 0, sum: 0.0 }
    }

    /// The window length.
    pub(crate) fn window(&self) -> usize {
        self.ring.len()
    }

    fn recompute(&mut self) {
        self.sum = 0.0;
        for v in &self.ring {
            self.sum += *v;
        }
        self.since_recompute = 0;
    }

    #[inline]
    pub(crate) fn push(&mut self, x: f32) -> f32 {
        let old = self.ring[self.pos];
        self.ring[self.pos] = x;
        self.pos += 1;
        if self.ring.len() <= self.pos {
            self.pos = 0;
        }
        if self.since_recompute < 1001 {
            self.since_recompute += 1;
            self.sum += x - old;
            if self.sum < 0.0 {
                self.recompute();
            }
        } else {
            self.recompute();
        }
        self.sum
    }

    pub(crate) fn clear(&mut self) {
        self.ring.fill(0.0);
        self.pos = 0;
        self.since_recompute = 0;
        self.sum = 0.0;
    }
}

/// Delay line: `rows` x `width` ring. Advance, clear row, write,
/// read `delay` rows back.
#[derive(Clone, Debug, Default)]
pub(crate) struct StupidDelayLine {
    buf: Vec<f32>,
    width: usize,
    mask: usize,
    pos: usize,
}

impl StupidDelayLine {
    /// `rows` must be a power of two.
    pub(crate) fn new(width: usize, rows: usize) -> Self {
        Self { buf: vec![0.0; width * rows], width, mask: rows.wrapping_sub(1), pos: 0 }
    }

    #[inline]
    pub(crate) fn advance(&mut self) {
        self.pos = (self.pos + 1) & self.mask;
        let w = self.width;
        self.buf[self.pos * w..self.pos * w + w].iter_mut().for_each(|v| *v = 0.0);
    }

    #[inline]
    pub(crate) fn write(&mut self, ch: usize, x: f32) {
        self.buf[self.pos * self.width + ch] = x;
    }

    #[inline]
    pub(crate) fn read(&self, ch: usize, delay: usize) -> f32 {
        let row = (self.pos.wrapping_sub(delay)) & self.mask;
        self.buf[row * self.width + ch]
    }

    pub(crate) fn rows(&self) -> usize {
        self.mask.wrapping_add(1)
    }

    pub(crate) fn clear(&mut self) {
        self.buf.fill(0.0);
    }
}

/// The power of two at or above `x` (2 for 0), as the delay lines are sized.
pub(crate) fn line_rows(x: u64) -> usize {
    let k = if x < 2 { 0 } else { 63 - x.leading_zeros() };
    if 1u64 << k == x { 1 << k } else { 2 << k }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Data {
    attack: f32,
    release: f32,
    mix: f32,
    makeup: f32,
    inv_norm: f32,
    knee: f32,
    knee_lo: f32,
    knee_hi: f32,
    threshold: f32,
    ratio: f32,
    delay: usize,
    channels: usize,
}

pub(crate) struct CompressorEffect {
    data: Data,
    sum: RunningSum,
    delay: StupidDelayLine,
    env: f32,
    meters: [f32; 4],
}

impl CompressorEffect {
    pub(crate) fn new(setup: &EffectSetup, p: &[f32]) -> Self {
        let (data, window, rows) = Self::data(setup, p);
        Self { data, sum: RunningSum::new(window), delay: StupidDelayLine::new(8, rows), env: 0.0, meters: [-100.0; 4] }
    }

    /// The Data for the slot's parameters, with the running sum's window
    /// and the line's rows it needs.
    fn data(setup: &EffectSetup, p: &[f32]) -> (Data, usize, usize) {
        let fs = setup.sample_rate;
        let ms = 0.001_f32; // 0.001
        let att = param(p, 5) * ms;
        let rel = param(p, 6) * ms;
        let thr = param(p, 4);
        let knee = param(p, 7);
        let n_att = (att * fs).max(1.0);
        let n_rel = (rel * fs).max(1.0);
        let half = att * 0.5;
        let lim = 0.0015_f32; // 0.0015
        let w = if half > lim { lim } else { half };
        // Rounds to nearest, ties away from zero.
        let window = ((fs * w).round() as u32).max(1) as usize;
        let rows = line_rows(((fs as f64 * 0.05) as f32).round() as u32 as u64);
        let data = Data {
            attack: db_to_gain(-10.0 / n_att),
            release: db_to_gain(-10.0 / n_rel),
            mix: param(p, 1),
            makeup: db_to_gain(param(p, 3)),
            inv_norm: 1.0 / ((setup.channels as u32 * window as u32) as f32).max(1.0),
            knee,
            knee_lo: db_to_gain(thr - knee),
            knee_hi: db_to_gain(thr + knee),
            threshold: thr,
            ratio: param(p, 2),
            delay: ((fs * 16.0) / 44100.0).round() as u32 as usize,
            channels: setup.channels,
        };
        (data, window, rows)
    }

    /// The static curve as a gain.
    pub(crate) fn gain_for_level(&self, level: f32) -> f32 {
        let d = &self.data;
        if (level as f64) < 1.0e-5 || !(d.knee_lo < level) {
            return 1.0;
        }
        let db = gain_to_db(level);
        let r = 1.0 / d.ratio;
        let (thr, knee) = (d.threshold, d.knee);
        let out = if thr + knee <= db || (knee as f64) < 0.01 {
            r.mul_add(db - thr, thr)
        } else {
            let base = thr - knee;
            let x = db - base;
            base + ((r + -1.0) / (knee * 4.0)).mul_add(x * x, x)
        };
        let gdb = out - db;
        db_to_gain(gdb)
    }
}

impl AudioEffect for CompressorEffect {
    fn kind(&self) -> EffectKind {
        EffectKind::Compressor
    }

    /// Prepares and installs; the running sum and the line are resized when
    /// their shape changes.
    fn prepare(&mut self, setup: &EffectSetup, p: &[f32]) {
        let (data, window, rows) = Self::data(setup, p);
        if self.sum.window() != window {
            self.sum = RunningSum::new(window);
        }
        if self.delay.rows() != rows {
            self.delay = StupidDelayLine::new(8, rows);
        }
        self.data = data;
    }

    fn process(&mut self, buf: &mut [Vec<f32>], _: &ProcessContext) {
        assert_eq!(buf.len(), self.data.channels, "compressor: channel count");
        let frames = buf.first().map_or(0, std::vec::Vec::len);
        let d = self.data;
        let mut gain = 0.0f32;
        for i in 0..frames {
            self.delay.advance();
            let mut sq = 0.0f32;
            for (ch, c) in buf.iter().enumerate() {
                let x = c[i];
                self.delay.write(ch, x);
                sq = x.mul_add(x, sq);
            }
            let rms = (self.sum.push(sq) * d.inv_norm).sqrt();
            let c = if rms <= self.env { d.release } else { d.attack };
            self.env = self.env.mul_add(c, rms * (1.0 - c));
            gain = self.gain_for_level(self.env);
            let m = d.mix.mul_add(gain * d.makeup, 1.0 - d.mix);
            for (ch, c) in buf.iter_mut().enumerate() {
                c[i] = m * self.delay.read(ch, d.delay);
            }
        }
        self.meters[0] = self.env;
        self.meters[1] = gain;
    }

    fn reset(&mut self) {
        self.sum.clear();
        self.delay.clear();
        self.env = 0.0;
    }

    fn meters(&self) -> [f32; 4] {
        self.meters
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    fn comp(p: &[f32]) -> CompressorEffect {
        CompressorEffect::new(&EffectSetup::new(44100.0, 2), p)
    }

    #[test]
    fn delays_by_lookahead() {
        let mut c = comp(&[0.0, 0.0, 4.0, 0.0, -20.0, 5.0, 50.0, 0.0]);
        let mut b = impulse(2, 64);
        c.process(&mut b, &ProcessContext::default());
        assert_eq!(b[0][16], 1.0);
        assert!(b[0][..16].iter().all(|v| *v == 0.0));
    }

    #[test]
    fn reduces_loud_steady_signal_by_ratio() {
        let mut c = comp(&[0.0, 1.0, 4.0, 0.0, -20.0, 1.0, 50.0, 0.0]);
        let mut b = sine(2, 44100, 1000.0, 44100.0, 1.0);
        c.process(&mut b, &ProcessContext::default());
        // A -3 dB RMS input is 17 dB over the threshold; 4:1 leaves 4.25 dB over.
        let out_db = 20.0 * rms(&b[0][22050..]).log10();
        assert!((out_db - (-20.0 + 17.0 / 4.0)).abs() < 0.5, "{out_db}");
        assert!(all_finite(&b));
    }

    #[test]
    fn quiet_signal_untouched_after_lookahead() {
        let mut c = comp(&[0.0, 1.0, 10.0, 0.0, -10.0, 5.0, 50.0, 2.0]);
        let mut b = sine(2, 4096, 300.0, 44100.0, 0.01);
        let r = b.clone();
        c.process(&mut b, &ProcessContext::default());
        for i in 16..4096 {
            assert!((b[0][i] - r[0][i - 16]).abs() < 1e-6);
        }
    }

    #[test]
    fn soft_knee_is_continuous() {
        let c = comp(&[0.0, 1.0, 8.0, 0.0, -20.0, 5.0, 50.0, 6.0]);
        let mut prev = c.gain_for_level(0.001);
        for k in 1..400 {
            let lvl = 10f32.powf((-60.0 + k as f32 * 0.15) / 20.0);
            let g = c.gain_for_level(lvl);
            assert!((g - prev).abs() < 0.05, "{k} {g} {prev}");
            prev = g;
        }
    }
}
