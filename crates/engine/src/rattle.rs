//! The rattle (bassoon) pedal's buzz: a strip of paper on the strings,
//! played as grains of the instrument's type-9 sample set off by the
//! string's own peaks.
//!
//! * Setup at the voice start: the window is one period of the
//!   fundamental, rate / f₀ samples; the grain gain 10^(G/20) for a curve
//!   level G in dB at the pitch; a threshold step from a second curve; the
//!   decay of every grain but the newest −60 dB per window. The pedal is
//!   the engine's rattle value, which every voice takes before each block
//!   (0x10045f6a0), so a note struck before the pedal goes down rattles too.
//! * Run on the first plane in place, after the voice equalizer: each
//!   window's peak |x|, once the pedal is down and the
//!   peak is above 1e-6 of the largest so far, is a level
//!   20·log10(pedal · peak) + 20 dB; the threshold rises by the step each
//!   time, and a level within 200 dB of it starts a grain in the next of
//!   [`SLOTS`] slots: the sample from its start through a 2 kHz high
//!   shelf (Q 0.4) at the level over the threshold,
//!   at gain pedal³ · peak · grain gain. The grains add into the plane.
use dsp::design::eq::{BandKind, design};
use dsp::math::db_to_gain;
use dsp::signal::biquad::Biquad;
use std::sync::Arc;

/// Grain slots.
pub(crate) const SLOTS: usize = 2;

#[derive(Debug, Clone, Copy, Default)]
struct Grain {
    /// The grain's high shelf.
    filter: Biquad,
    /// The next sample.
    pos: u32,
    gain: f32,
}

/// One voice's buzz state.
#[derive(Debug, Clone)]
pub(crate) struct Rattle {
    table: Arc<[f32]>,
    rate: f32,
    pedal: f32,
    /// Grain gain, threshold step.
    gain: f32,
    step: f32,
    /// Samples into the window, and its length.
    count: f32,
    period: f32,
    /// The window's peak, the largest peak, and the threshold.
    peak: f32,
    max: f32,
    threshold: f32,
    /// The older grains' per-sample decay.
    decay: f32,
    /// The newest grain's slot, and the grains playing.
    index: u32,
    active: u32,
    grains: [Grain; SLOTS],
}

impl Rattle {
    /// `pedal` is the rattle at the strike ([`Rattle::set_pedal`] then
    /// follows it), `gain_db` the grain gain and `step` the threshold step.
    pub(crate) fn new(table: Arc<[f32]>, rate: f32, fundamental: f32, gain_db: f32, step: f32, pedal: f32) -> Self {
        let period = (1.0 / fundamental) * rate;
        let gain = db_to_gain(gain_db);
        let d = -60.0 / period;
        let decay = db_to_gain(d);
        Self {
            table,
            rate,
            pedal,
            gain,
            step,
            count: 0.0,
            period,
            peak: 0.0,
            max: 0.0,
            threshold: 0.0,
            decay,
            index: 0,
            active: 0,
            grains: [Grain::default(); SLOTS],
        }
    }

    /// The engine's rattle value now.
    pub(crate) fn set_pedal(&mut self, pedal: f32) {
        self.pedal = pedal;
    }

    /// Counts the `frames` of silence ahead of the voice's first sample,
    /// from the start of its note-on's 64-frame block. The trial runs the
    /// rattle over the voice's blocks from there (0x100292f80, hooked on a
    /// Ruckers C5 starting 32 frames into its block: its count stands at 64
    /// after the first call), so the windows count from that block's start,
    /// through a register's start delay too; silence under the pedal only
    /// moves the count.
    pub(crate) fn lead(&mut self, frames: usize) {
        if self.pedal == 0.0 {
            return;
        }
        for _ in 0..frames {
            self.count += 1.0;
            if self.period <= self.count && self.count < self.period + 1.0 {
                self.count -= self.period;
            }
        }
    }

    /// Runs over `buf` (the first plane), in place.
    pub(crate) fn process(&mut self, buf: &mut [f32]) {
        let p = self.pedal;
        if p == 0.0 && self.active == 0 {
            self.count = 0.0;
            self.peak = 0.0;
            return;
        }
        let n = SLOTS as u32;
        let len = self.table.len() as u32;
        for i in 0..buf.len() {
            self.count += 1.0;
            let c = self.count;
            let x = buf[i].abs();
            let due = self.period <= c && c < self.period + 1.0;
            let value = if self.peak < x {
                self.peak = x;
                due.then_some(x)
            } else {
                due.then_some(self.peak)
            };
            if let Some(v) = value {
                let m = v.max(self.max);
                self.max = m;
                if 0.0 < p && (m as f64) * 1e-6 < v as f64 {
                    let level = if p * v == 0.0 { -980.0 } else { (p * v).log10().mul_add(20.0, 20.0) };
                    let old = self.threshold;
                    self.threshold = old + self.step;
                    let rel = level - old;
                    if rel > -200.0 {
                        let idx = if self.index != 0 { self.index } else { n } - 1;
                        self.index = idx;
                        if self.active < n {
                            self.active += 1;
                        }
                        let shelf = design(BandKind::HighShelf, 2000.0 / (self.rate * 0.5), 0.4_f32, rel);
                        let gr = &mut self.grains[idx as usize];
                        gr.filter = Biquad::from_section(shelf);
                        gr.pos = 0;
                        gr.gain = (p * p) * (p * (self.peak * self.gain));
                    }
                }
                self.count -= self.period;
                self.peak = 0.0;
            }
            if self.active == 0 {
                continue;
            }
            let base = self.index;
            let g = &mut self.grains[(base % n) as usize];
            if g.pos < len {
                let y = g.filter.tick(self.table[g.pos as usize]);
                g.pos += 1;
                buf[i] = y.mul_add(g.gain, buf[i]);
            } else {
                self.active -= 1;
            }
            let mut k = 1;
            while k < self.active {
                let g = &mut self.grains[((base + k) % n) as usize];
                if g.pos < len {
                    let y = g.filter.tick(self.table[g.pos as usize]);
                    g.pos += 1;
                    buf[i] = y.mul_add(g.gain, buf[i]);
                    g.gain *= self.decay;
                } else {
                    self.active -= 1;
                }
                k += 1;
            }
        }
    }
}
