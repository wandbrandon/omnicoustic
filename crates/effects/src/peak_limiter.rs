//! Look-ahead peak limiter.
//!
//! It runs on the host-rate output buffer after the final mixer, the master
//! gain and the resampler, on every bus channel.
//!
//! Config: detector corner = 200 · 10^clamp(limiter_sharpness, 1e-6, 3) Hz,
//! threshold = limiter_threshold, gain = limiter_gain, sample rate = the
//! host rate, channels = the sum of the bus channels.
//!
//! The detector is `y = IIR(|x|)`. The output is
//! `x[n - L] * g_in * c / ((1 + e) + sqrt((e-1)^2 + b))`, with `e = |y|*c/2`.
//! This tends to a 0 dBFS ceiling as `e` grows and to unity gain while
//! `c > 1`. `L` is the index of the impulse-response peak of the detector
//! over 1 ms, plus 1 (lookahead). `c` and `b` come from the threshold:
//! `r = 10^(-0.3/20)`, `m = max(10^(threshold/20), 1/r - r + 0.001)`,
//! `u = fma(m, −r, 1)`, `c = (u - r)*2r / (u - r^2)`, `b = c*(c - 2)`, with
//! `r`, `2r`, `r²` and the floor of `m` folded into constants. Process runs
//! the frames four at a time (the square root and the reciprocal from
//! their estimates and two refinement steps) and leaves a tail of fewer
//! than four alone.

use dsp::math::{db_to_gain, db_to_gain_f64};
use dsp::signal::ring::Ring;

/// The limiter configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PeakLimiterConfig {
    /// The limiter switch. The build also requires `gain_db > -200`.
    pub enabled: bool,
    pub sample_rate: f32,
    /// The total channel count.
    pub channels: usize,
    /// Detector shelf gain in dB.
    pub shelf_db: f32,
    /// Detector corner in Hz, `200 * 10^clamp(limiter_sharpness, 1e-6, 3)`.
    pub corner_hz: f32,
    /// Detector order, 1 or 2. Orders 3..9 pass the range check but hit the
    /// design assertion.
    pub order: u32,
    /// Limiter threshold in dB, clamped to -100..100.
    pub threshold_db: f32,
    /// Limiter gain in dB, clamped to -200..96.
    pub gain_db: f32,
}

impl PeakLimiterConfig {
    /// PROVISIONAL defaults: the instrument model and parameter tree supply
    /// the real values (see [`Self::from_preset`]).
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        Self {
            enabled: true,
            sample_rate,
            channels,
            shelf_db: 0.0,
            corner_hz: 2000.0,
            order: 1,
            threshold_db: -100.0,
            gain_db: 0.0,
        }
    }

    /// The config from preset values (`switch`, `sharpness`, `threshold_db`,
    /// `gain_db`) and the instrument model's `shelf_db` and `order` (K1: -90 dB, 2).
    pub fn from_preset(
        sample_rate: f32,
        channels: usize,
        switch: u32,
        sharpness: f32,
        threshold_db: f32,
        gain_db: f32,
        shelf_db: f32,
        order: u32,
    ) -> Self {
        Self {
            enabled: switch as f32 != 0.0,
            sample_rate,
            channels,
            shelf_db,
            corner_hz: Self::corner_from_param(sharpness),
            order,
            threshold_db,
            gain_db,
        }
    }

    /// The corner in Hz from limiter_sharpness: clamped to 1e-6..3, then
    /// `exp(x·ln 10)·200`.
    pub fn corner_from_param(p: f32) -> f32 {
        (p.max(1.0e-6).min(3.0) * std::f32::consts::LN_10).exp() * 200.0
    }
}

/// The detector filter design. Returns `(den, num)`
/// with `den[0] == 1`.
pub fn detector_design(order: u32, shelf_db: f64, f: f64) -> (Vec<f64>, Vec<f64>) {
    let g = shelf_db.min(40.0).max(-400.0);
    let f = f.min(0.95);
    let t = (f * std::f64::consts::FRAC_PI_2).tan();
    if order == 1 {
        let ag = g.abs();
        let gg = db_to_gain_f64(ag);
        let a = (t - 1.0) / (t + 1.0);
        let h = (a + 1.0) * (gg - 1.0) * 0.5;
        let (n0, n1) = ((h + 1.0) / gg, (h + a) / gg);
        if 0.0 < g {
            // A boost: the allpass-shelf's numerator and denominator trade places, normalised by n0.
            (vec![1.0, n1 / n0], vec![1.0 / n0, a / n0])
        } else {
            (vec![1.0, a], vec![n0, n1])
        }
    } else {
        let (num, den) = dsp::design::butterworth::high_shelf(g, f);
        (vec![1.0, den[0], den[1]], num.to_vec())
    }
}

/// A channel's history of (input, detector output), `[x, y][n − k]`.
type Channel = Ring<[f32; 2]>;

#[derive(Clone, Debug)]
pub struct PeakLimiter {
    active: bool,
    /// `[b0, a1, b1, a2, b2, ...]`.
    coefs: Vec<f32>,
    order: usize,
    b: f32,
    c: f32,
    gain_in: f32,
    delay: usize,
    channels: Vec<Channel>,
    meter: f32,
    hold: u32,
    count: u32,
}

impl PeakLimiter {
    pub fn new(config: PeakLimiterConfig) -> Self {
        let active = config.enabled && config.gain_db > -200.0;
        let g = config.gain_db.max(-200.0);
        let g = if g <= 96.0 { g } else { 96.0 };
        let gain_in = db_to_gain(g);
        let s = config.threshold_db.max(-100.0);
        let s = if s <= 100.0 { s } else { 100.0 };
        let s = db_to_gain(s);
        let floor = 0.07009132_f32;
        let m = if floor <= s { s } else { floor };
        let r = 0.96605086_f32;
        let u = m.mul_add(-r, 1.0);
        let c = ((u + -r) * 1.9321017_f32) / (u + -0.93325424_f32);
        let b = c * (c + -2.0);
        let order = config.order.clamp(1, 2) as usize;
        let (den, num) = detector_design(
            order as u32,
            config.shelf_db as f64,
            (config.corner_hz / (config.sample_rate * 0.5)) as f64,
        );
        let mut coefs = vec![num[0] as f32];
        for k in 1..=order {
            coefs.push(den[k] as f32);
            coefs.push(num[k] as f32);
        }
        // The impulse-response peak over round(fs/1000) samples (rounded half away from zero).
        let n = (config.sample_rate / 1000.0).round() as u32 as usize;
        let mut hist = Channel::new(order);
        let (mut best, mut arg) = (0.0f32, 0usize);
        for i in 0..n {
            let x = if i == 0 { 1.0f32 } else { 0.0 };
            let mut y = x.abs() * coefs[0];
            for k in 0..order {
                let e = hist.past(k);
                y += coefs[2 * k + 2].mul_add(e[0].abs(), -(coefs[2 * k + 1] * e[1]));
            }
            hist.push([x, y]);
            if best < y {
                best = y;
                arg = i;
            }
        }
        let delay = arg + 1;
        let channels = vec![Channel::new(order + delay); config.channels];
        Self {
            active,
            coefs,
            order,
            b,
            c,
            gain_in,
            delay,
            channels,
            meter: 1.0,
            hold: (config.sample_rate / 10.0) as i32 as u32,
            count: 0,
        }
    }

    pub fn lookahead(&self) -> usize {
        self.delay
    }

    /// The minimum gain of the last 100 ms.
    pub fn meter(&self) -> f32 {
        self.meter
    }

    /// The gain for detector level `y`: with `e = |y|·c/2`, it is
    /// `c / ((e + 1) + √((e − 1)² + b))`, 1 at low levels and falling as
    /// the level passes the threshold.
    fn gain(&self, y: f32) -> f32 {
        let e = y.abs() * (self.c * 0.5);
        let d = e + -1.0;
        let q = d.mul_add(d, self.b);
        self.c / ((e + 1.0) + q.sqrt())
    }

    /// In place, every frame of every channel; the meter takes the gain
    /// at every fourth frame from the block's start.
    pub fn process(&mut self, buf: &mut [Vec<f32>]) {
        let frames = buf.first().map_or(0, std::vec::Vec::len);
        self.process_range(buf, 0..frames);
    }

    /// [`Self::process`] over the frames `range` of every channel, as one
    /// block (the manager runs the limiter on each 64-frame block, its
    /// meter's 100 ms counted in them).
    pub fn process_range(&mut self, buf: &mut [Vec<f32>], range: std::ops::Range<usize>) {
        if !self.active {
            self.meter = 1.0;
            return;
        }
        self.count += range.len() as u32;
        if self.hold < self.count {
            self.count = 0;
            self.meter = 1.0;
        }
        let g = self.gain_in;
        for ch in 0..self.channels.len().min(buf.len()) {
            for (i, f) in range.clone().enumerate() {
                let st = &mut self.channels[ch];
                let raw = buf[ch][f];
                let mut y = raw.abs() * self.coefs[0];
                for k in 0..self.order {
                    let e = st.past(k);
                    y += self.coefs[2 * k + 2].mul_add(e[0].abs(), -(self.coefs[2 * k + 1] * e[1]));
                }
                st.push([raw, y]);
                let delayed = st.past(self.delay)[0] * g;
                let gain = self.gain(y);
                buf[ch][f] = delayed * gain;
                if i % 4 == 0 && gain < self.meter {
                    self.meter = gain;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn transparent_for_small_signals_and_limits_large() {
        let mut l = PeakLimiter::new(PeakLimiterConfig::new(48000.0, 2));
        let la = l.lookahead();
        assert!(la >= 1);
        let mut b = sine(2, 4800, 200.0, 48000.0, 0.01);
        let r = b.clone();
        l.process(&mut b);
        for i in la + 100..4800 {
            assert!((b[0][i] - r[0][i - la]).abs() < 2e-4, "{i}");
        }
        let mut b = sine(2, 48000, 200.0, 48000.0, 8.0);
        l.process(&mut b);
        assert!(all_finite(&b));
        assert!(peak(&b) <= 1.05, "{}", peak(&b));
        assert!(l.meter() < 0.2);
    }

    /// Every frame is limited, whatever the block length: blocks of any
    /// length give what 64-frame blocks give.
    #[test]
    fn blocks_of_any_length_match_whole_blocks() {
        let c = PeakLimiterConfig::from_preset(48000.0, 1, 1, 1.0, -12.0, 0.0, -90.0, 2);
        let input: Vec<f32> =
            (0..9600).map(|i| (i as f32 * 0.031).sin() * if (2000..5000).contains(&i) { 2.0 } else { 0.3 }).collect();
        let render = |lengths: &[usize]| {
            let mut l = PeakLimiter::new(c);
            let mut out = input.clone();
            let (mut at, mut i) = (0, 0);
            while at < out.len() {
                let n = lengths[i % lengths.len()].min(out.len() - at);
                let mut block = vec![out[at..at + n].to_vec()];
                l.process(&mut block);
                out[at..at + n].copy_from_slice(&block[0]);
                at += n;
                i += 1;
            }
            out
        };
        assert_eq!(render(&[64]), render(&[1, 13, 37, 64, 3, 100, 2, 511, 5, 63]));
    }

    #[test]
    fn detector_designs_are_stable() {
        for order in [1, 2] {
            for g in [-24.0, 0.0, 12.0] {
                let (den, num) = detector_design(order, g, 0.1);
                assert_eq!(den[0], 1.0);
                // DC gain = sum(num)/sum(den), finite and positive.
                let dc: f64 = num.iter().sum::<f64>() / den.iter().sum::<f64>();
                assert!(dc.is_finite() && dc > 0.0, "{order} {g} {dc}");
            }
        }
    }

    #[test]
    fn limiter_passes_quiet_signal_and_holds_loud_one() {
        // limiter on, sharpness 1, threshold -12 dB, gain 0 dB, model -90 dB / order 2.
        let c = PeakLimiterConfig::from_preset(48000.0, 2, 1, 1.0, -12.0, 0.0, -90.0, 2);
        assert!((c.corner_hz - 2000.0).abs() < 0.1);
        let mut l = PeakLimiter::new(c);
        let la = l.lookahead();
        let mut b = sine(2, 9600, 220.0, 48000.0, 0.05);
        let r = b.clone();
        l.process(&mut b);
        for i in la + 2000..9600 {
            assert!((b[0][i] - r[0][i - la]).abs() < 2e-3, "{i}");
        }
        let mut b = sine(2, 48000, 220.0, 48000.0, 4.0);
        l.process(&mut b);
        assert!(all_finite(&b) && peak(&b) <= 1.05, "{}", peak(&b));
    }

    #[test]
    fn corner_mapping() {
        assert!((PeakLimiterConfig::corner_from_param(1.0) - 2000.0).abs() < 0.1);
        assert!((PeakLimiterConfig::corner_from_param(10.0) - 200000.0).abs() < 10.0);
    }
}
