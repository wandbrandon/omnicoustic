//! The block's wind (the trial's `ReedSynthesis` setWind): the wind
//! controller's samples, or the pipe's own schedule, through the
//! three-point pressure map into the mouth pressure.

use super::{ReedVoice, TongueModel};
use crate::flue::{Oversampling, map_pressure, take_pending};
use dsp::math::{smoothstep_fall, smoothstep_rise};
use library::{Boundary, interpolate};

/// A piecewise-linear curve over the mouth pressure, which the
/// controller-tuned wind follows for the tongue's frequency.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PressureCurve {
    pub knots: Vec<f32>,
    pub values: Vec<f32>,
}

impl PressureCurve {
    /// The value at `x`: the first segment (or the last) holds x outside
    /// the knots; a segment of no width gives its right end.
    pub fn eval(&self, x: f32) -> f32 {
        interpolate(&self.knots, &self.values, x, Boundary::Extrapolate)
    }
}

impl ReedVoice {
    /// The envelope applied to the whole block, from the clock's low 32
    /// bits at the block's start: 0 before the note, a smoothstep up over
    /// the attack, 1 while held, a smoothstep down over the release.
    fn block_envelope(&self) -> f32 {
        let c = &self.clock;
        let t = u64::from(c.now as u32);
        let timing = &self.timing;
        if t < c.on {
            0.0
        } else if t < timing.attack.wrapping_add(c.on) {
            smoothstep_rise(timing.attack_inverse * t.wrapping_sub(c.on) as f32)
        } else if t > c.off {
            smoothstep_fall(timing.release_inverse * t.wrapping_sub(c.off) as f32)
        } else {
            1.0
        }
    }

    pub(super) fn apply_wind(&mut self, wind: &[f32]) {
        if self.tongue.model == TongueModel::Trapezoidal {
            let e = &mut self.schedule;
            let (on, off) = take_pending(&mut e.pending_on, &mut e.pending_off, &mut self.clock, e.unreleased_off);
            if on.is_some() {
                self.gain_events.attack_at = on;
            }
            if off.is_some() {
                self.gain_events.release_at = off;
            }
        }
        debug_assert_eq!(self.pressure.len(), self.oversampling.factor() as usize * wind.len());
        let envelope = self.block_envelope();
        let source = if self.oversampling == Oversampling::X1 {
            wind
        } else {
            let u = &mut self.wind_upsampler;
            debug_assert!(u.input_frames == wind.len() as u64 && u.buffer.channels == 1);
            u.process(wind);
            u.buffer.channel(0)
        };
        debug_assert_eq!(source.len(), self.pressure.len());
        let map = self.pressure_map;
        for (n, &w) in source.iter().enumerate() {
            let p = map_pressure(envelope * w, map.low, map.nominal, map.high);
            self.pressure[n] = p;
            self.modulation[n] = p;
        }
    }
}
