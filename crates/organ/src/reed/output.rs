//! The block's samples (the trial's `ReedSynthesis` output): per internal
//! sample the tongue, the flow through its gap, the bore's modes and the
//! closure grains; then the grains' resonances, the decimation and the
//! output filter.

use super::grains::AuxMode;
use super::{ReedVoice, TongueModel};
use crate::audio::AudioBuf;
use crate::flue::WindSource;
use crate::shared::filter_channels;
use dsp::math::smoothstep_rise;

/// Adds `src` to `dst`, channel by channel.
fn add_into(dst: &mut AudioBuf, src: &AudioBuf) {
    debug_assert!(dst.channels == src.channels && dst.frames == src.frames);
    if dst.channels != src.channels || dst.frames != src.frames {
        return;
    }
    for c in 0..dst.channels as usize {
        for (d, s) in dst.channel_mut(c).iter_mut().zip(src.channel(c)) {
            *d += *s;
        }
    }
}

/// The tongue's parameters at one sample.
struct SampleTongue {
    omega: f32,
    coupling_root: f32,
    opening_gain: f32,
    q: f32,
    softness: f32,
}

impl ReedVoice {
    /// The tongue's parameters at sample `n`: the constants, or with a
    /// controller-tuned wind the curves over the pressure.
    fn sample_tongue(&self, n: usize) -> SampleTongue {
        let t = &self.tongue;
        if self.wind_source == WindSource::Schedule {
            return SampleTongue {
                omega: t.omega,
                coupling_root: t.coupling_root,
                opening_gain: t.opening_gain,
                q: t.q,
                softness: t.softness,
            };
        }
        let c = &self.tongue_curves;
        SampleTongue {
            omega: c.omega[n],
            coupling_root: (c.coupling[n] * c.omega[n]).sqrt(),
            opening_gain: c.opening_gain[n],
            q: c.q[n],
            softness: c.softness[n],
        }
    }

    /// The bore's pressure at the reed, Σ tongue_y·y + tongue_x·x, in order.
    fn bore_pressure(&self) -> f32 {
        let b = &self.bore;
        let mut sum = 0.0f32;
        for i in 0..b.x.len() {
            sum += b.tongue_y[i].mul_add(b.y[i], b.tongue_x[i] * b.x[i]);
        }
        sum
    }

    /// The radiated pressure, Σ radiation_x·x + radiation_y·y, in order.
    fn radiated_pressure(&self) -> f32 {
        let b = &self.bore;
        let mut sum = 0.0f32;
        for i in 0..b.x.len() {
            sum += b.radiation_x[i].mul_add(b.x[i], b.radiation_y[i] * b.y[i]);
        }
        sum
    }

    /// Each mode driven by the flow `g`: x′ = c·x + s·y − a_x·g and
    /// y′ = c·y − s·x − a_y·g, fused.
    fn drive_modes(&mut self, g: f32) {
        let b = &mut self.bore;
        for i in 0..b.x.len() {
            let (c, s) = (b.rotation_cos[i], b.rotation_sin[i]);
            let (x, y) = (b.x[i], b.y[i]);
            let rotated_x = c.mul_add(x, s * y);
            b.x_next[i] = (-b.drive_x[i]).mul_add(g, rotated_x);
            let rotated_y = (-s).mul_add(x, c * y);
            b.y_next[i] = (-b.drive_y[i]).mul_add(g, rotated_y);
        }
    }

    /// The first model's radiation: Σ monopole·state, after the update.
    fn monopole_sum(&self) -> f32 {
        let b = &self.bore;
        let mut sum = 0.0f32;
        for i in 0..b.x.len() {
            sum += b.monopole_x[i].mul_add(b.x_next[i], b.monopole_y[i] * b.y_next[i]);
        }
        sum
    }

    /// One internal sample.
    pub(super) fn step(&mut self, dst: &mut AudioBuf) {
        let n = self.frame as usize;
        let model = self.tongue.model;
        let fs = self.sample_rate;
        let dt = self.sample_period;
        let p = self.sample_tongue(n);
        let t = self.tongue;
        let st = self.tongue_state;

        let reed_pressure = self.bore_pressure();
        let mouth = self.pressure[n] + self.modulation[n];
        let z = t.inverse_impedance;
        let delta = if model == TongueModel::First {
            let d = f64::from(reed_pressure + st.previous_filtered).mul_add(0.5, -f64::from(mouth));
            (d * f64::from(z)) as f32
        } else {
            (reed_pressure - mouth) * z
        };

        // The opening, the quadratic's coefficient b and the free flow X0.
        let (b, x0, k, s, opening) = if model != TongueModel::Trapezoidal {
            let h = st.opening;
            let b = (h + (h * h + t.softness).sqrt()) * t.opening_scale;
            let s = t.bilinear_gain * (t.rest_force + t.bilinear_a.mul_add(h, t.bilinear_b * st.opening_previous));
            (b, t.rest_coupling.mul_add(s, delta), t.implicit_gain, s, h)
        } else {
            let h = ((p.omega / p.coupling_root) * st.position.mul_add(3.0, -st.position_previous)).mul_add(0.5, 1.0);
            let hh = (h + (p.softness + h * h).sqrt()) * 0.5;
            let wide = f64::from(fs.mul_add(2.0, p.omega / p.q));
            let denominator = (0.5 * f64::from(dt)).mul_add(f64::from(p.omega * p.omega), wide) as f32;
            let a = 1.0 / denominator;
            let s = (fs + fs).mul_add(st.velocity, -(st.position * p.omega)) * a;
            let k = 1.0 / p.coupling_root.mul_add(p.coupling_root * a, z);
            let b = (p.opening_gain * hh) * k;
            (b, (-p.coupling_root).mul_add(s, delta), k, s, h)
        };
        if model == TongueModel::Trapezoidal {
            self.tongue_state.opening = opening;
            self.tongue.implicit_gain = k;
        }

        // The flow through the gap: r² + b·r = |X|, F = −sgn(X)·r².
        let x = x0 * k;
        let r = (b.mul_add(b, x.abs() * 4.0).sqrt() - b) * 0.5;
        let flow = r * if x < 0.0 { r } else { -r };
        let u = z.mul_add(flow, delta);
        let u_noise = u + self.flow_noise(n);

        // The tongue's next state, and the flow through the shallot filter.
        let tongue_force = (-t.force_coupling).mul_add(flow, s);
        let mut opening_next = 0.0f32;
        let mut velocity_next = 0.0f32;
        let mut position_next = 0.0f32;
        let mut filtered_reed = 0.0f32;
        let drive = match model {
            TongueModel::Trapezoidal => {
                let filtered = self.flow_filter.filter.process(u_noise);
                position_next = (p.omega * dt).mul_add(tongue_force, st.position);
                velocity_next = tongue_force.mul_add(2.0, -st.velocity);
                filtered
            }
            TongueModel::Bilinear => {
                let filtered = self.flow_filter.filter.process(u_noise);
                opening_next = (dt + dt).mul_add(tongue_force, st.opening_previous);
                filtered
            }
            TongueModel::First => {
                opening_next = (dt + dt).mul_add(tongue_force, st.opening_previous);
                filtered_reed = self.flow_filter.filter.process((-self.bore.impedance).mul_add(u_noise, reed_pressure));
                u_noise
            }
        };

        // The radiated pressure from the old states, and the modes driven.
        let mut output = 0.0f32;
        if model != TongueModel::First {
            output = (-self.bore.feed_through).mul_add(drive, self.radiated_pressure());
        }
        self.drive_modes(drive);
        let mut monopole = 0.0f32;
        if model == TongueModel::First {
            monopole = self.monopole_sum();
            output = (monopole - st.previous_radiation) * fs;
        }

        // The gain envelope's events at this sample.
        let frame = Some(self.frame);
        if frame == self.gain_events.attack_at {
            self.gain_events.attack_at = None;
            self.gain_envelope.set(1.0, self.gain_events.attack_frames as f32);
        }
        if frame == self.gain_events.release_at {
            self.gain_events.release_at = None;
            self.gain_envelope.set(0.0, self.gain_events.release_frames as f32);
        }

        // A rising zero crossing of the opening (or its velocity).
        let closure = if model == TongueModel::Trapezoidal {
            velocity_next > 0.0 && st.velocity < 0.0
        } else {
            opening_next > 0.0 && st.opening < 0.0
        };
        match self.grains.mode {
            AuxMode::ClosureGrains => self.grain_sample(n, closure),
            AuxMode::FlowTap => self.grains.buffer.data[n] = u,
            AuxMode::None => {}
        }

        // Commit.
        self.clock.now += 1;
        self.bore.x.copy_from_slice(&self.bore.x_next);
        self.bore.y.copy_from_slice(&self.bore.y_next);
        let ts = &mut self.tongue_state;
        match model {
            TongueModel::Trapezoidal => {
                ts.position_previous = ts.position;
                ts.position = position_next;
                ts.velocity = velocity_next;
            }
            TongueModel::Bilinear => {
                ts.opening_previous = ts.opening;
                ts.opening = opening_next;
            }
            TongueModel::First => {
                ts.previous_filtered = filtered_reed;
                ts.previous_radiation = monopole;
            }
        }

        self.gain_envelope.advance();
        let gain = f64::from(self.gain_envelope.value);
        let fade = self.onset_fade();
        let sample = ((fade * self.output_gain) * f64::from(output + self.output_noise(n))) * gain;
        dst.data[n] = sample as f32;
        if self.grains.mode == AuxMode::FlowTap {
            let tap = ((fade * self.grain_output_gain) * gain) * f64::from(self.grains.buffer.data[n]);
            self.grains.buffer.data[n] = tap as f32;
        }
    }

    /// The onset fade at the clock, in double: 0 before the note's start,
    /// a smoothstep over the fade's length, then 1.
    fn onset_fade(&self) -> f64 {
        let c = &self.clock;
        if c.now < c.start {
            return 0.0;
        }
        if c.now >= c.start.wrapping_add(u64::from(self.onset_fade_length)) {
            return 1.0;
        }
        f64::from(smoothstep_rise(self.onset_fade_inverse * (c.now - c.start) as f32))
    }

    /// After the samples: the grains (or the flow tap) through their
    /// resonance bank, scaled by the mouth pressure over its nominal, added
    /// to the block.
    pub(super) fn mix_grain_resonances(&mut self, dst: &mut AudioBuf) {
        match self.grains.mode {
            AuxMode::ClosureGrains => {
                let g = &mut self.grains;
                debug_assert_eq!(g.buffer.channels, g.filter.channel_count);
                filter_channels(&mut g.filter, &mut g.buffer);
                let scale = f64::from(self.pressure_map.nominal_inverse);
                for i in 0..g.buffer.frames as usize {
                    let mouth = self.pressure[i] + self.modulation[i];
                    let gain = ((f64::from(mouth) * self.grain_output_gain) * scale) as f32;
                    g.buffer.data[i] *= gain;
                }
                add_into(dst, &g.buffer);
            }
            AuxMode::FlowTap => {
                let g = &mut self.grains;
                let has_sections = g.filter.channels.first().is_some_and(|c| !c.sections.is_empty());
                if g.filter.channel_count != 0 && has_sections {
                    filter_channels(&mut g.filter, &mut g.buffer);
                    add_into(dst, &g.buffer);
                }
            }
            AuxMode::None => {}
        }
    }
}
