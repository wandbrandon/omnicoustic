//! Tremolo.
//!
//! Parameters (slot vector):
//! * `[1]` rate in Hz (it also scales the per-channel offsets)
//! * `[2]` depth in dB: `depth = 1 - 10^(-p/20)` when p > 0.01 and the slot is
//!   enabled
//! * `[3]` mono: when non-zero all channels share one phase (otherwise the
//!   phases are spread over `[0, 0.5]` across the channels)
//! * `[4]` shape in 0..2: below 1 it is "flat" (`1-p`), from 1 to 2 it is
//!   "round" (`p-1`)
//! * `[5]` skew, divided by 1.1
//!
//! Each channel runs a shaped LFO into a 700 Hz one-pole low-pass. The output
//! is `x * (1 - lp(lfo))`.

use crate::lfo::{Lfo, Params};
use crate::tempo::NoteValue;
use crate::{AudioEffect, EffectKind, EffectSetup, ProcessContext, param};
use dsp::math::db_to_gain;
use dsp::signal::one_pole::OnePole;
use dsp::signal::ramp::Linear;
use library::{Boundary, Curve};

/// One channel: its LFO and filter.
#[derive(Clone, Debug)]
struct Record {
    /// The LFO parameters prepare computed; install retargets the LFO to
    /// them.
    target: Params,
    lfo: Lfo,
    filter: OnePole,
}

#[derive(Clone, Debug)]
struct Data {
    tempo_sync: Option<NoteValue>,
    phase: f32,
    inv_fs: f32,
    rate: f32,
    records: Vec<Record>,
}

pub(crate) struct TremoloEffect {
    data: Data,
    rate: Linear,
    meters: [f32; 4],
}

impl TremoloEffect {
    /// Installed with no previous Data: the rate jumps.
    pub(crate) fn new(setup: &EffectSetup, p: &[f32]) -> Self {
        let mut t = Self { data: Self::prepare_data(setup, p), rate: Linear::default(), meters: [-100.0; 4] };
        t.install(0.0);
        t
    }

    /// A fresh Data from the slot's parameters.
    fn prepare_data(setup: &EffectSetup, p: &[f32]) -> Data {
        let fs = setup.sample_rate;
        let rate = param(p, 1);
        let depth_db = param(p, 2);
        let mono = param(p, 3);
        let shape = param(p, 4);
        let skew = param(p, 5);
        let depth = if 0.01 < depth_db as f64 && setup.enabled { 1.0 - db_to_gain(-depth_db) } else { 0.0 };
        // The spread curve: one point per phase at k/n, closed by (1, first + 1).
        let points: &[f32] = if mono == 0.0 { &[0.0, 0.5] } else { &[0.0] };
        let n = points.len() as f32;
        let mut knots: Vec<f32> = (0..points.len()).map(|k| k as f32 / n).collect();
        let mut values = points.to_vec();
        knots.push(1.0);
        values.push(points[0] + 1.0);
        let curve = Curve { knots, values };
        let filter = OnePole::lowpass((700.0 / (fs * 0.5)) as f64);
        let skew = (skew as f64 / 1.1) as f32;
        let flat = if shape < 1.0 { 1.0 - shape } else { 0.0 };
        let round = if shape <= 2.0 && !(shape < 1.0) { shape - 1.0 } else { 0.0 };
        let nch = setup.channels;
        // x % 1 is inlined as x - trunc(x) with the sign of x.
        let offset = |ch: usize| setup.channel_offsets.get(ch).map(|&o| (rate * o) % 1.0);
        let records = (0..nch)
            .map(|ch| {
                let x = if mono != 0.0 {
                    offset(ch).unwrap_or(0.0)
                } else {
                    // The end values held.
                    let c = curve.at_divided(ch as f32 / nch as f32, Boundary::Clamp) % 1.0;
                    offset(ch).map_or(c, |o| c + o)
                };
                let x = x.max(0.0);
                Record { target: [flat, round, skew, 0.0, depth, x], lfo: Lfo::default(), filter }
            })
            .collect();
        Data { tempo_sync: setup.tempo_sync, phase: 0.0, inv_fs: 1.0 / fs, rate, records }
    }

    /// The rate toward the Data's over `steps` samples, then every LFO
    /// retargeted.
    fn install(&mut self, steps: f32) {
        self.rate.set(self.data.rate, steps);
        for r in &mut self.data.records {
            r.lfo.retarget(r.target);
        }
    }

    /// The phase wrapped (truncated) and the first four
    /// channels' LFOs read once more (state and all) for the meters.
    fn update_meters(&mut self) {
        let d = &mut self.data;
        d.phase -= d.phase as i32 as f32;
        for (k, m) in self.meters.iter_mut().enumerate() {
            *m = match d.records.get_mut(k) {
                Some(r) => {
                    let v = r.lfo.value(d.phase) as f64;
                    let t = (r.lfo.hi as f64).mul_add(-0.5, v);
                    (t + t) as f32
                }
                None => -100.0,
            };
        }
    }
}

impl AudioEffect for TremoloEffect {
    fn kind(&self) -> EffectKind {
        EffectKind::Tremolo
    }

    /// With the old Data of as many channels the LFOs carry over (and the
    /// filter states at the same rate); the phase carries over and the
    /// rate ramps over 100 samples.
    fn prepare(&mut self, setup: &EffectSetup, p: &[f32]) {
        let mut new = Self::prepare_data(setup, p);
        let old = &self.data;
        if old.records.len() == new.records.len() {
            for (n, o) in new.records.iter_mut().zip(&old.records) {
                n.lfo = o.lfo;
                if new.inv_fs == old.inv_fs {
                    n.filter.y1 = o.filter.y1;
                    n.filter.x1 = o.filter.x1;
                }
            }
        }
        new.phase = old.phase;
        self.data = new;
        self.install(100.0);
    }

    fn process(&mut self, buf: &mut [Vec<f32>], ctx: &ProcessContext) {
        let d = &mut self.data;
        if !d.records.iter().any(|r| r.lfo.hi != 0.0 || r.lfo.lo != 0.0 || r.target[4] != 0.0) {
            return;
        }
        assert_eq!(buf.len(), d.records.len(), "tremolo: channel count");
        if let Some(v) = d.tempo_sync {
            let t = ctx.tempo_bpm as f32;
            let t = t.clamp(1.0, 1000.0);
            self.rate.set(v.rate(t), 1000.0);
        }
        let frames = buf.first().map_or(0, std::vec::Vec::len);
        for i in 0..frames {
            for (r, chan) in d.records.iter_mut().zip(buf.iter_mut()) {
                let g = r.lfo.value(d.phase);
                let y = r.filter.tick(g);
                chan[i] *= 1.0 - y;
            }
            d.phase = d.inv_fs.mul_add(self.rate.next(), d.phase);
        }
        self.update_meters();
    }

    fn reset(&mut self) {
        self.meters = [-100.0; 4];
    }

    fn meters(&self) -> [f32; 4] {
        self.meters
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    fn trem(params: &[f32]) -> TremoloEffect {
        TremoloEffect::new(&EffectSetup::new(48000.0, 2), params)
    }

    #[test]
    fn zero_depth_is_transparent() {
        let mut t = trem(&[0.0, 5.0, 0.0, 0.0, 1.0, 0.0]);
        let mut b = sine(2, 4800, 440.0, 48000.0, 0.5);
        let r = b.clone();
        t.process(&mut b, &ProcessContext::default());
        assert_eq!(b, r);
    }

    #[test]
    fn modulates_with_depth_and_stays_bounded() {
        let mut t = trem(&[0.0, 5.0, 20.0, 0.0, 1.0, 0.0]);
        let mut b = vec![vec![1.0f32; 48000]; 2];
        t.process(&mut b, &ProcessContext::default());
        assert!(all_finite(&b));
        let (mn, mx) = b[0][4800..].iter().fold((f32::MAX, f32::MIN), |(a, c), v| (a.min(*v), c.max(*v)));
        assert!(mx <= 1.0 + 1e-5 && mn >= 0.1 - 1e-3, "{mn} {mx}");
        assert!(mx - mn > 0.5, "{mn} {mx}");
        // Stereo: the two channels run half a cycle apart.
        let diff: f32 = b[0].iter().zip(&b[1]).map(|(a, c)| (a - c).abs()).sum();
        assert!(diff > 100.0);
    }

    #[test]
    fn mono_flag_locks_channels() {
        let mut t = trem(&[0.0, 3.0, 12.0, 1.0, 0.5, 0.0]);
        let mut b = vec![vec![1.0f32; 9600]; 2];
        t.process(&mut b, &ProcessContext::default());
        assert_eq!(b[0], b[1]);
    }
}
