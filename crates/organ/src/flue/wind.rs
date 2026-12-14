//! The block's wind: the classic jets read the wind controller's last
//! value through the three-point pressure map; the table jet builds its
//! envelope sample by sample from the (upsampled) wind (the trial's
//! `FlueSynthesis` setWind).

use super::FlueVoice;
use crate::audio::AudioBuf;
use dsp::math::lerp;

/// Linear interpolation of a block up to the internal rate: `factor`
/// samples per input sample, from the last input of the previous block.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LinearUpsampler {
    pub factor: f32,
    /// 1/factor.
    pub step: f32,
    pub input_frames: u64,
    pub output_frames: u64,
    pub buffer: AudioBuf,
    /// The last input of the previous block, per channel.
    pub history: Vec<f32>,
}

impl LinearUpsampler {
    /// Upsamples one channel into `buffer`: each input x gives
    /// fma(1 − f, previous, x·f) for f = 0, step, 2·step, … while
    /// (float)k < factor.
    pub fn process(&mut self, input: &[f32]) {
        let Some(&final_input) = input.last() else { return };
        if !(self.factor > 0.0) {
            self.history[0] = final_input;
            return;
        }
        let mut previous = self.history[0];
        let mut at = 0;
        for &x in input {
            if self.factor > 0.0 {
                let mut f = 0.0f32;
                let mut k = 0u64;
                loop {
                    self.buffer.data[at + k as usize] = lerp(previous, x, f);
                    f += self.step;
                    k += 1;
                    if !(self.factor > k as f32) {
                        break;
                    }
                }
                at += k as usize;
            }
            previous = x;
        }
        self.history[0] = previous;
    }
}

/// The three-point pressure map: low at 0, nominal at ½, high at 1.
#[inline]
pub(crate) fn map_pressure(x: f32, low: f32, nominal: f32, high: f32) -> f32 {
    if x == 0.5 {
        nominal
    } else if x < 0.5 {
        (x * (nominal - low)).mul_add(2.0, low)
    } else {
        ((x - 0.5) * (high - nominal)).mul_add(2.0, nominal)
    }
}

impl FlueVoice {
    /// The classic jets: the wind's last value through the pressure map;
    /// a new pressure re-arms the regime controller's low-pressure test.
    pub(super) fn set_classic_wind(&mut self, wind: &[f32]) {
        let w = wind[wind.len().wrapping_sub(1)];
        debug_assert!((0.0..=1.0).contains(&w), "wind outside [0, 1]");
        if !(0.0..=1.0).contains(&w) {
            return;
        }
        let map = &mut self.envelope.map;
        map.wind = w;
        let nominal = map.nominal;
        let pressure = map_pressure(w, map.low, nominal, map.high);
        if map.current == pressure {
            return;
        }
        map.current = pressure;
        let g = &mut self.regime;
        if g.regime.is_some() {
            let low = nominal as f64 * 0.95 > pressure as f64;
            g.low_pressure = low;
            g.margin = if low { (g.nominal_margin as f64 * 0.1) as f32 } else { g.nominal_margin };
            g.margin_inverse = 1.0 / g.margin;
        }
        self.envelope.pending_change = Some(0);
    }
}
