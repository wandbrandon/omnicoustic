//! The block's excitation (the trial's `ReedSynthesis` render): the
//! pressure's modulation by the tremulant and the slow turbulence, and the
//! noises added to the flow and to the output.

use super::ReedVoice;
use crate::audio::AudioBuf;
use crate::shared::{DRAW_SCALE, filter_channels, upsample_block, upsample_tremulant, warm};

impl ReedVoice {
    /// The tremulant gain aims at its depth from the note's attack on
    /// (while the tremulant is on, or until the note's end) and at 0
    /// otherwise.
    pub(super) fn aim_tremulant(&mut self, on: bool) {
        let c = &self.clock;
        let up = if c.now < self.timing.attack.wrapping_add(c.on) { on } else { c.now < c.off || on };
        let w = &mut self.wind;
        let frames = w.tremulant_frames as f32;
        if up {
            if w.tremulant_gain.value == 0.0 {
                w.tremulant_gain.set_frames(w.tremulant_depth, frames);
            }
        } else if w.tremulant_gain.target != 0.0 {
            w.tremulant_gain.set_frames(0.0, frames);
        }
    }

    /// The modulation of sample n: ((turbulence·depth + tremulant)·δ)·p,
    /// through the 700 Hz low-pass. The oscillators rotate every sample.
    pub(super) fn modulate(&mut self, n: usize, tremulant: f32) {
        let w = &mut self.wind;
        let turbulence = w.bank.weighted_sum();
        w.bank.rotate();
        let d = (turbulence.mul_add(w.turbulence_depth, tremulant) * self.modulation[n]) * self.pressure[n];
        self.modulation[n] = w.filter.tick(d);
    }

    /// The gained tremulant at the internal rate.
    pub(super) fn upsample_tremulant(&mut self, tremulant: &AudioBuf) {
        let w = &mut self.wind;
        upsample_tremulant(
            tremulant,
            &mut w.tremulant_gain,
            &mut w.last_tremulant,
            &mut w.tremulant_upsampled,
            self.host_frames,
            self.oversampling.factor(),
            self.oversampling_inverse,
        );
    }

    /// One white sample, and the flow noise's colouring of it.
    fn noise_pair(&mut self) -> (f32, f32) {
        let z = &mut self.noise;
        let draw = z.generator.draw() as f32 * DRAW_SCALE - 0.5;
        let mut a = draw;
        for biquad in &mut z.biquads {
            a = biquad.filter.process(a);
        }
        (a, draw)
    }

    /// A block of host-rate noise into the two buffers.
    fn draw_block(&mut self) {
        for i in 0..self.host_frames as usize {
            let (a, b) = self.noise_pair();
            self.noise.flow.data[i] = a;
            self.noise.output.data[i] = b;
        }
    }

    /// Both noises scaled by p/p_mid at the internal rate.
    fn scale_noise(&mut self, oversampled: bool) {
        let inverse = self.pressure_map.nominal_inverse;
        let z = &mut self.noise;
        let (flow, output) =
            if oversampled { (&mut z.flow_upsampled, &mut z.output_upsampled) } else { (&mut z.flow, &mut z.output) };
        for n in 0..self.frames as usize {
            let q = self.pressure[n] * inverse;
            flow.data[n] *= z.flow_gain * q;
            output.data[n] *= q * z.output_gain;
        }
    }

    /// The noise at 1×.
    pub(super) fn render_noise(&mut self) {
        self.draw_block();
        let z = &mut self.noise;
        filter_channels(&mut z.flow_filter, &mut z.flow);
        filter_channels(&mut z.output_filter, &mut z.output);
        self.scale_noise(false);
    }

    /// The noise when oversampled: drawn and filtered at the host rate,
    /// then interpolated up from the previous block's last samples. At the
    /// note's first block the histories are a fresh draw, which also warms
    /// the filter banks.
    pub(super) fn render_noise_oversampled(&mut self) {
        let first = self.clock.now as u32 as i32 <= self.clock.start as u32 as i32;
        let host = self.host_frames as usize;
        if first {
            let (a, b) = self.noise_pair();
            self.noise.flow_history = a;
            self.noise.output_history = b;
        } else if host > 0 {
            let z = &mut self.noise;
            z.flow_history = z.flow.data[host - 1];
            z.output_history = z.output.data[host - 1];
        }
        self.draw_block();
        let z = &mut self.noise;
        if first {
            warm(&mut z.flow_filter, z.flow_history);
        }
        filter_channels(&mut z.flow_filter, &mut z.flow);
        if first {
            warm(&mut z.output_filter, z.output_history);
        }
        filter_channels(&mut z.output_filter, &mut z.output);

        let factor = self.oversampling.factor();
        let step = self.oversampling_inverse;
        upsample_block(&z.flow.data[..host], z.flow_history, &mut z.flow_upsampled.data, factor, step);
        upsample_block(&z.output.data[..host], z.output_history, &mut z.output_upsampled.data, factor, step);
        self.scale_noise(true);
    }
}
