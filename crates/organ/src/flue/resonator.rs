//! The modes' two updates and the read-outs from them.
//!
//! The original runs these loops 4 lanes wide with no fused multiply-add,
//! and sums each read-out's lanes as (l₀ + l₂) + (l₁ + l₃). The scalar
//! loops here keep both: every product is rounded, and the accumulators are
//! kept per lane.

use super::FlueVoice;
use dsp::math::lane_sum;

impl FlueVoice {
    /// y_k(n+1) = G_k·(a_k·y_k(n) + c_k·x_k(n)), for every mode.
    pub fn update_mode_y(&mut self) {
        let r = &mut self.resonator;
        // Slices of one length, so the loop runs without a bounds check per
        // read and 4 modes at a time.
        let n = r.y_next.len();
        let (y_scale, y_feedback, coupling) = (&r.y_scale[..n], &r.y_feedback[..n], &r.coupling[..n]);
        let (y, x) = (&r.y[..n], &r.x[..n]);
        for (k, y_next) in r.y_next.iter_mut().enumerate() {
            *y_next = y_scale[k] * (y_feedback[k] * y[k] + coupling[k] * x[k]);
        }
    }

    /// The transient jets' single modes, updated the same way as scalar
    /// code: G·fma(y, a, x·c).
    pub fn update_transient_y(&mut self) {
        if !self.chiff.enabled {
            return;
        }
        let p = &self.chiff.params;
        for jet in &mut self.chiff.jets {
            if jet.is_active() {
                jet.y_next = p.y_scale * jet.y.mul_add(p.y_feedback, jet.x * p.coupling);
            }
        }
    }

    /// The x update and everything read from the new state: the radiated
    /// pressure M, the second channel N₂, the mouth velocity through the
    /// mouth filter, the energy tracker, the delay rings, and the transient
    /// jets' modes (the trial's `FlueSynthesis` modal update).
    pub fn update_modes(&mut self) {
        let r = &mut self.resonator;
        let modes = r.y_next.len();
        let s = &self.jet_state;
        let drive = s.gate * s.drive;
        let shared = s.gate.mul_add(s.noise_drive, s.bernoulli);
        // Slices of one length: no bounds check per read.
        let (jet_weight, x_feedback, coupling, x_scale) =
            (&r.jet_weight[..modes], &r.x_feedback[..modes], &r.coupling[..modes], &r.x_scale[..modes]);
        let (x, y, y_next) = (&r.x[..modes], &r.y[..modes], &r.y_next[..modes]);
        let x_next = &mut r.x_next[..modes];
        for k in 0..modes {
            let v = shared + jet_weight[k] * drive;
            let v = v + x_feedback[k] * x[k];
            let v = v - coupling[k] * y_next[k];
            x_next[k] = x_scale[k] * v;
        }

        // Mode k adds to lane k mod 4: whole groups of four first, then the
        // modes left over, each on its own lane.
        let (radiation_x, radiation_y) = (&r.radiation_x[..modes], &r.radiation_y[..modes]);
        let (side_x, side_y, mouth_weight) = (&r.side_x[..modes], &r.side_y[..modes], &r.mouth_weight[..modes]);
        let mut side = [0.0f32; 4];
        let mut radiated = [0.0f32; 4];
        let mut mouth = [0.0f32; 4];
        let whole = modes - modes % 4;
        for first in (0..whole).step_by(4) {
            for lane in 0..4 {
                let k = first + lane;
                let sum = y_next[k] + y[k];
                let m = radiation_x[k] * x_next[k] + sum * radiation_y[k];
                let n = x_next[k] * side_x[k] + sum * side_y[k];
                side[lane] += n;
                radiated[lane] += m;
                mouth[lane] += m * mouth_weight[k];
            }
        }
        for k in whole..modes {
            let lane = k - whole;
            let sum = y_next[k] + y[k];
            let m = radiation_x[k] * x_next[k] + sum * radiation_y[k];
            let n = x_next[k] * side_x[k] + sum * side_y[k];
            side[lane] += n;
            radiated[lane] += m;
            mouth[lane] += m * mouth_weight[k];
        }
        let mouth_velocity = lane_sum(mouth);
        self.output.radiated = lane_sum(radiated);
        self.output.side = lane_sum(side);

        let v = self.mouth.process(mouth_velocity);
        self.jet_state.velocity = v;

        if self.regime.tracking {
            let r = &self.resonator;
            let energy = r.y_next[0] * r.y_next[0] + r.x_next[0] * r.x_next[0];
            self.tracker.estimate = self.tracker.filter.process(energy);
            let regime = &mut self.regime;
            let list = regime.regime.map(|r| &regime.lists[r.index()]);
            if let Some(list) = list {
                for &k in list {
                    let k = k as usize;
                    if regime.peaks.len() <= k {
                        continue;
                    }
                    let level = r.x_next[k].abs();
                    let held = regime.peaks[k];
                    regime.peaks[k] = if held < level { level } else { held };
                }
            }
        }

        let s = &mut self.jet_state;
        s.velocity_ring.push(s.velocity);
        s.derivative_ring.push((s.velocity - s.velocity_previous) * self.sample_rate);

        if self.chiff.enabled {
            let p = &self.chiff.params;
            for jet in &mut self.chiff.jets {
                if !jet.is_active() {
                    continue;
                }
                let mut x = jet.gate.mul_add(jet.drive, jet.bernoulli);
                x = p.x_feedback.mul_add(jet.x, x);
                x = (-p.coupling).mul_add(jet.y_next, x);
                x *= p.x_scale;
                jet.x_next = x;
                let read = p.radiation_y * (jet.y_next + jet.y);
                let velocity = p.radiation_x.mul_add(x, read);
                jet.velocity = velocity;
                jet.velocity_ring.push(velocity);
            }
        }
    }
}
