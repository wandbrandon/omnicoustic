//! The regime controller: it watches the fundamental's energy and, when the
//! blowing pressure leaves the margin the pipe speaks in, moves chosen
//! modes' coefficients toward alternative sets (the pipe's other regimes:
//! overblowing and its octave changes).

use super::Resonator;
use dsp::signal::ramp::Linear;

/// One value per mode for the five coefficients the controller moves
/// (G, d, a, e, f of [`super::Resonator`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ModeCoefficients {
    pub y_scale: Vec<f32>,
    pub x_scale: Vec<f32>,
    pub y_feedback: Vec<f32>,
    pub x_feedback: Vec<f32>,
    pub jet_weight: Vec<f32>,
}

/// The pipe's other regime that the controller moves the modes toward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Regime {
    /// A gain on the chosen modes' x update, with the damping change.
    Gain,
    /// A shift of the chosen modes' x update and feedback, with the
    /// damping change.
    Shift,
    /// A weight on how strongly the jet drives the chosen modes.
    JetWeight,
}

impl Regime {
    /// The regime a library law number (1 to 3) names; 0 is none.
    pub fn from_law(law: u32) -> Option<Self> {
        match law {
            1 => Some(Self::Gain),
            2 => Some(Self::Shift),
            3 => Some(Self::JetWeight),
            _ => None,
        }
    }

    /// The law number, and the index of the regime's lists and ramps
    /// (one less).
    pub fn law(self) -> u32 {
        self as u32 + 1
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

/// The controller's state (the trial's regime controller inside
/// `FlueSynthesis`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RegimeController {
    /// The regime the pipe is set up to move toward (none: it holds still).
    pub regime: Option<Regime>,
    /// The constant the damping is added to and subtracted from:
    /// G = 1/(unity + σ), a = e = unity − σ.
    pub unity: f32,
    /// The controller and the energy tracker run.
    pub tracking: bool,
    /// Set when the pressure falls below 0.95 of nominal.
    pub low_pressure: bool,
    /// Per regime 1–3: each mode's target, ramp, and the modes it moves.
    pub targets: [Vec<f32>; 3],
    pub ramps: [Vec<Linear>; 3],
    pub lists: [Vec<u32>; 3],
    /// The damping change every regime shares.
    pub damping_targets: Vec<f32>,
    pub damping_ramps: Vec<Linear>,
    pub damping_list: Vec<u32>,
    /// Regimes 1 and 2: the modes whose x update is re-derived.
    pub retune_lists: [Vec<u32>; 2],
    /// Per-sample increments while sliding, and the set snapped to when
    /// the controller is off.
    pub increments: ModeCoefficients,
    pub alternates: ModeCoefficients,
    /// Peak |x_k| per mode and the level each must exceed to restart.
    pub peaks: Vec<f32>,
    pub peak_thresholds: Vec<f32>,
    /// Regime 1's gain multiplier, the current and the base damping per mode.
    pub gain: Vec<f32>,
    pub damping: Vec<f32>,
    pub base_damping: Vec<f32>,
    /// Slide length in samples.
    pub slide_length: u32,
    /// The sample the controller starts at (none: not set).
    pub start_time: Option<u64>,
    /// Samples left on the slide (none: idle). A stopped controller has 0
    /// left, which takes one more step before it is idle.
    pub slide_left: Option<u32>,
    /// The controller runs every `period` samples; `countdown` counts to it.
    pub period: u32,
    /// 1/slide length, scaling the increments.
    pub slide_rate: f32,
    pub countdown: i32,
    /// The fundamental's energy margin and its inverse, the nominal margin.
    pub margin: f32,
    pub margin_inverse: f32,
    pub nominal_margin: f32,
}

impl RegimeController {
    /// The ramps and modes of the current regime (none for regime 0).
    fn current(&mut self) -> Option<(&mut Vec<Linear>, &[u32], &[f32])> {
        let k = self.regime?.index();
        Some((&mut self.ramps[k], &self.lists[k], &self.targets[k]))
    }

    /// Starts sliding toward the regime's targets: every listed mode's ramp
    /// and the damping ramps aim at their targets over the slide length,
    /// the peaks are cleared and the controller runs.
    pub fn start(&mut self) {
        self.slide_left = Some(self.slide_length);
        self.countdown = 1;
        let length = self.slide_length as f32;
        if let Some((ramps, list, targets)) = self.current() {
            for &k in list {
                let k = k as usize;
                ramps[k].set_frames(targets[k], length);
            }
        }
        for &k in &self.damping_list {
            let k = k as usize;
            self.damping_ramps[k].set_frames(self.damping_targets[k], length);
        }
        self.peaks.fill(0.0);
        self.tracking = true;
    }

    /// Stops the controller: the ramps return to 0 at once, regime 1's
    /// gains to 1 and the damping to its base.
    pub fn stop(&mut self) {
        self.tracking = false;
        self.slide_left = Some(0);
        self.countdown = 1;
        let regime = self.regime;
        if let Some((ramps, list, _)) = self.current() {
            for &k in list {
                ramps[k as usize].set_frames(0.0, 0.0);
            }
        }
        if regime == Some(Regime::Gain) {
            for &k in &self.lists[0] {
                self.gain[k as usize] = 1.0;
            }
        }
        for &k in &self.damping_list {
            let k = k as usize;
            self.damping_ramps[k].set_frames(0.0, 0.0);
            self.damping[k] = self.base_damping[k];
        }
    }

    /// At note-off: a running controller slides every ramp back to 0; one
    /// that is not running starts.
    pub fn release(&mut self) {
        if !self.tracking {
            self.start();
            return;
        }
        self.slide_left = Some(self.slide_length);
        self.countdown = 1;
        let length = self.slide_length as f32;
        if let Some((ramps, list, _)) = self.current() {
            for &k in list {
                ramps[k as usize].set_frames(0.0, length);
            }
        }
        for &k in &self.damping_list {
            self.damping_ramps[k as usize].set_frames(0.0, length);
        }
    }

    /// One controller period of the slide: the listed ramps step, and on
    /// the slide's last sample snap to their targets.
    fn advance(&mut self) {
        let Some(left) = self.slide_left else { return };
        self.slide_left = left.checked_sub(1);
        let snap = left == 1;
        let move_ramp = |r: &mut Linear| {
            if snap {
                r.count = 0;
                r.value = r.target;
            } else {
                r.next();
            }
        };
        if let Some((ramps, list, _)) = self.current() {
            for &k in list {
                move_ramp(&mut ramps[k as usize]);
            }
        }
        for &k in &self.damping_list {
            move_ramp(&mut self.damping_ramps[k as usize]);
        }
    }

    /// Restarts the slide of every listed mode whose peak passed its
    /// threshold.
    fn restart_peaked(&mut self, regime: usize) {
        let length = self.slide_length;
        for &k in &self.lists[regime] {
            let k = k as usize;
            if k < self.peaks.len() && self.peaks[k] > self.peak_thresholds[k] {
                self.slide_left = Some(length);
                self.countdown = 1;
                self.ramps[regime][k].set_frames(0.0, length as f32);
            }
        }
    }

    /// The damping each mode slides to: base − depth·ramp.
    fn slide_damping(&mut self, depth: f32) {
        for &k in &self.damping_list {
            let k = k as usize;
            self.damping[k] = (-depth).mul_add(self.damping_ramps[k].value, self.base_damping[k]);
        }
    }

    /// The per-sample increments that move the modes toward the slide's
    /// coefficients, for a depth in [0, 1] of the margin.
    fn slew(&mut self, depth: f32, modes: &Resonator) {
        let rate = self.slide_rate;
        let unity = self.unity;
        match self.regime {
            Some(Regime::Gain) => {
                for &k in &self.lists[0] {
                    let k = k as usize;
                    if k < self.peaks.len() && self.peaks[k] > self.peak_thresholds[k] {
                        self.slide_left = Some(self.slide_length);
                        self.countdown = 1;
                        self.ramps[0][k].set_frames(0.0, self.slide_length as f32);
                    }
                    self.gain[k] = self.ramps[0][k].value.mul_add(depth, 1.0);
                }
                self.slide_damping(depth);
                let inc = &mut self.increments;
                for &k in &self.retune_lists[0] {
                    let k = k as usize;
                    let damping = self.damping[k];
                    let y_scale = 1.0 / (unity + damping);
                    inc.y_scale[k] = (y_scale - modes.y_scale[k]) * rate;
                    inc.x_scale[k] = self.gain[k].mul_add(y_scale, -modes.x_scale[k]) * rate;
                    let feedback = unity - damping;
                    inc.y_feedback[k] = (feedback - modes.y_feedback[k]) * rate;
                    inc.x_feedback[k] = (feedback - modes.x_feedback[k]) * rate;
                }
            }
            Some(Regime::Shift) => {
                self.restart_peaked(1);
                self.slide_damping(depth);
                let inc = &mut self.increments;
                for &k in &self.retune_lists[1] {
                    let k = k as usize;
                    let damping = self.damping[k];
                    let shift = depth * self.ramps[1][k].value;
                    let sum = unity + damping;
                    inc.y_scale[k] = (1.0 / sum - modes.y_scale[k]) * rate;
                    inc.x_scale[k] = (1.0 / (sum - shift) - modes.x_scale[k]) * rate;
                    let feedback = unity - damping;
                    inc.y_feedback[k] = (feedback - modes.y_feedback[k]) * rate;
                    inc.x_feedback[k] = ((feedback + shift) - modes.x_feedback[k]) * rate;
                }
            }
            Some(Regime::JetWeight) => {
                self.restart_peaked(2);
                for &k in &self.lists[2] {
                    let k = k as usize;
                    let weight = depth.mul_add(self.ramps[2][k].value, 1.0);
                    self.increments.jet_weight[k] = (weight - modes.jet_weight[k]) * rate;
                }
            }
            None => {}
        }
    }

    /// Moves the modes: by the increments while the controller runs, else
    /// straight to the alternative set.
    fn apply(&self, modes: &mut Resonator) {
        let (from, add) = if self.tracking { (&self.increments, true) } else { (&self.alternates, false) };
        let set = |to: &mut [f32], from: &[f32], k: usize| {
            to[k] = if add { from[k] + to[k] } else { from[k] };
        };
        match self.regime {
            Some(Regime::JetWeight) => {
                for &k in &self.lists[2] {
                    set(&mut modes.jet_weight, &from.jet_weight, k as usize);
                }
            }
            Some(r @ (Regime::Gain | Regime::Shift)) => {
                for &k in &self.damping_list {
                    let k = k as usize;
                    set(&mut modes.y_scale, &from.y_scale, k);
                    set(&mut modes.y_feedback, &from.y_feedback, k);
                }
                for &k in &self.retune_lists[r.index()] {
                    let k = k as usize;
                    set(&mut modes.x_scale, &from.x_scale, k);
                    set(&mut modes.x_feedback, &from.x_feedback, k);
                }
            }
            None => {}
        }
    }
}

impl super::FlueVoice {
    /// The fundamental's energy E = x₀² + y₀², and the tracker's filter set
    /// to its steady state for it.
    fn restart_tracker(&mut self, energy: f32) {
        let f = &mut self.tracker.filter;
        let steady = (energy * ((f.b0 + f.b1) + f.b2)) / ((1.0 - f.a1) - f.a2);
        f.state = [energy, energy, steady, steady];
    }

    /// One sample of the regime controller (the trial's `FlueSynthesis`
    /// regime control): start at its start time, release at note-off,
    /// drop the damping while the pressure is low, and every period
    /// compare the energy margin, then move the modes.
    pub fn regime_control(&mut self) {
        let now = self.clock.now;
        if Some(now) == self.regime.start_time {
            self.regime.start();
            let r = &self.resonator;
            let energy = r.x[0] * r.x[0] + r.y[0] * r.y[0];
            self.tracker.estimate = energy;
            self.restart_tracker(energy);
        }
        let g = &mut self.regime;
        if self.clock.now == self.clock.off && g.tracking {
            g.release();
        }
        if g.tracking && g.low_pressure {
            g.countdown = 1;
            for (i, ramp) in g.damping_ramps.iter_mut().enumerate() {
                let target = if i == 0 { 0.0 } else { g.base_damping[i] * -20.0 };
                ramp.set_frames(target, 0.0);
            }
            match g.regime {
                Some(Regime::Gain) => g.ramps[0].iter_mut().for_each(|r| r.set_frames(0.0, 0.0)),
                Some(Regime::Shift) => g.ramps[1].iter_mut().for_each(|r| r.set_frames(0.0, 0.0)),
                Some(Regime::JetWeight) | None => {}
            }
        }
        if !g.tracking {
            return;
        }
        g.countdown = g.countdown.wrapping_sub(1);
        if g.countdown == 0 {
            g.countdown = g.period as i32;
            g.advance();
            let estimate = self.tracker.estimate;
            let energy = if estimate < 0.0 { 0.0 } else { estimate };
            let left = g.margin - energy.sqrt();
            if !(left > 0.0) {
                g.stop();
                self.restart_tracker(self.tracker.estimate);
            } else {
                g.slew(left * g.margin_inverse, &self.resonator);
            }
        }
        self.regime.apply(&mut self.resonator);
    }
}
