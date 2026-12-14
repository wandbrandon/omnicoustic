//! The block's excitation (the trial's `FlueSynthesis` render, vtable
//! slot 6): the pressure envelope of a pipe not yet started, the tremulant
//! and turbulence modulation of the wind, and the turbulence noise.

use super::{BlockBiquad, FlueVoice, TurbulenceBank};
use crate::audio::AudioBuf;
use crate::shared::{DRAW_SCALE, filter_channels, upsample_block, upsample_tremulant, warm};
use dsp::math::lane_sum;

impl TurbulenceBank {
    /// The weighted sum Σ w·im of the phasors, then every phasor rotated
    /// one step.
    pub(crate) fn sum_and_rotate(&mut self) -> f32 {
        let mut lanes = [0.0f32; 4];
        for k in 0..self.cos.len() {
            lanes[k % 4] += self.weights[k] * self.imaginary[k];
        }
        for k in 0..self.cos.len() {
            let (re, im) = (self.real[k], self.imaginary[k]);
            self.real[k] = re * self.cos[k] - im * self.sin[k];
            self.imaginary[k] = im * self.cos[k] + re * self.sin[k];
        }
        lane_sum(lanes)
    }

    /// One sample of the slow turbulence: every `period` samples the bank
    /// is summed (Σ w·im, before the phasors rotate) and the slope aims at
    /// the sum. Returns the value before this sample's step.
    fn next(&mut self) -> f32 {
        self.count = self.count.wrapping_add(1);
        if !(self.count < self.period) {
            self.slope = (self.sum_and_rotate() - self.value) / self.period as f32;
            self.count = 0;
        }
        let value = self.value;
        self.value = self.slope + value;
        value
    }
}

impl BlockBiquad {
    /// The block form over `blocks` groups of four samples, in place:
    /// out = M_x·x + M_s·state, then state = (out₂, out₃, x₂, x₃).
    fn process_blocks(&mut self, samples: &mut [f32], blocks: usize) {
        let m = |row: usize, lane: usize| self.matrix[row * 4 + lane];
        let mut s = self.filter.state;
        for block in samples.chunks_exact_mut(4).take(blocks) {
            let x = [block[0], block[1], block[2], block[3]];
            let mut out = [0.0f32; 4];
            for (l, y) in out.iter_mut().enumerate() {
                let input = m(3, l) * x[0] + (m(2, l) * x[1] + (m(0, l) * x[3] + m(1, l) * x[2]));
                let state = ((m(4, l) * s[3] + m(5, l) * s[2]) + m(6, l) * s[1]) + m(7, l) * s[0];
                *y = input + state;
            }
            block.copy_from_slice(&out);
            s = [out[2], out[3], x[2], x[3]];
        }
        self.filter.state = s;
    }
}

impl FlueVoice {
    /// The tremulant gain aims at its depth while the tremulant is on and
    /// the note sounds (unless a tracked pipe's energy has fallen below the
    /// threshold), and at 0 otherwise.
    pub(super) fn aim_tremulant(&mut self, on: bool) {
        let quiet = self.tracker.estimate < self.wind.tremulant_threshold && self.regime.tracking;
        let c = &self.clock;
        let off = !on || quiet || c.now < c.on || c.now >= c.off;
        let w = &mut self.wind;
        let frames = w.tremulant_frames as f32;
        if off {
            if w.tremulant_gain.target != 0.0 {
                w.tremulant_gain.set_frames(0.0, frames);
            }
        } else if w.tremulant_gain.value == 0.0 {
            w.tremulant_gain.set_frames(w.tremulant_depth, frames);
        }
    }

    /// w[n] = (turbulence·depth + tremulant)·w[n] + 1, fused.
    pub(super) fn modulate_wind(&mut self, n: usize, tremulant: f32) {
        let w = &mut self.wind;
        let turbulence = w.bank.next();
        let factor = &mut self.drive.wind_factor[n];
        *factor = turbulence.mul_add(w.turbulence_depth, tremulant).mul_add(*factor, 1.0);
    }

    pub(super) fn filter_wind(&mut self, n: usize) {
        self.drive.wind_factor[n] = self.wind.filter.tick(self.drive.wind_factor[n]);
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

    /// One noise sample, `elapsed` host samples after note-on: silent
    /// before it, the main generator's draw, mixed with the attack
    /// generator's during the attack.
    fn noise_sample(&mut self, elapsed: i32) -> f32 {
        let z = &mut self.noise;
        if elapsed < 0 {
            return 0.0;
        }
        let main = z.generator.draw() as f32 * DRAW_SCALE - 0.5;
        if !(elapsed < z.attack_length) {
            return main;
        }
        let attack = z.attack_generator.draw() as f32 * DRAW_SCALE - 0.5;
        z.attack_weight.mul_add(attack, main * z.main_weight)
    }

    /// The radiated noise's block, from `elapsed` on.
    fn draw_block(&mut self, mut elapsed: i32) {
        for i in 0..self.host_frames as usize {
            let x = self.noise_sample(elapsed);
            self.noise.radiated.data[i] = x;
            elapsed = elapsed.wrapping_add(1);
        }
    }

    /// Path A from path B: a copy through the biquads' block form.
    fn colour_jet_noise(&mut self, frames: u32) {
        let z = &mut self.noise;
        z.jet.copy_from(&z.radiated);
        let blocks = if frames >= 4 { (frames >> 2) as usize } else { 0 };
        for biquad in &mut z.biquads {
            biquad.process_blocks(&mut z.jet.data, blocks);
        }
    }

    /// The noise at 1×.
    pub(super) fn render_noise(&mut self) {
        let elapsed = (self.clock.now as u32).wrapping_sub(self.clock.on as u32) as i32;
        self.draw_block(elapsed);
        self.colour_jet_noise(self.frames);
        let z = &mut self.noise;
        filter_channels(&mut z.jet_filter, &mut z.jet);
        filter_channels(&mut z.radiated_filter, &mut z.radiated);
    }

    /// The noise when oversampled: drawn and filtered at the host rate,
    /// then interpolated up from the previous block's last samples. At the
    /// note's first block the histories are a fresh draw (and its path-A
    /// colouring), which also warms the filter banks.
    pub(super) fn render_noise_oversampled(&mut self) {
        let now = self.clock.now as u32 as i32;
        let start = self.clock.start as u32 as i32;
        let since_on = (now as u32).wrapping_sub(self.clock.on as u32) as i32;
        let mut elapsed = (self.oversampling_inverse * since_on as f32) as i32;
        let started = now > start;
        let host = self.host_frames as usize;
        if started {
            let z = &mut self.noise;
            let last = host.wrapping_sub(1);
            z.jet_history = z.jet.data[last];
            z.radiated_history = z.radiated.data[last];
        } else {
            self.noise.radiated_history = self.noise_sample(elapsed);
            elapsed = elapsed.wrapping_add(1);
        }
        self.draw_block(elapsed);
        let z = &mut self.noise;
        if !started {
            let mut x = z.radiated_history;
            for biquad in &mut z.biquads {
                x = biquad.filter.process(x);
            }
            z.jet_history = x;
        }
        self.colour_jet_noise(self.host_frames);
        let z = &mut self.noise;
        if started {
            filter_channels(&mut z.jet_filter, &mut z.jet);
        } else {
            warm(&mut z.jet_filter, z.jet_history);
            filter_channels(&mut z.jet_filter, &mut z.jet);
            warm(&mut z.radiated_filter, z.radiated_history);
        }
        filter_channels(&mut z.radiated_filter, &mut z.radiated);

        let factor = self.oversampling.factor();
        let step = self.oversampling_inverse;
        upsample_block(&z.jet.data[..host], z.jet_history, &mut z.jet_upsampled.data, factor, step);
        upsample_block(&z.radiated.data[..host], z.radiated_history, &mut z.radiated_upsampled.data, factor, step);
    }
}
