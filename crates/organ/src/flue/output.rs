//! Writing a sample: the radiated pressure is the time derivative of the
//! modes' radiated flow, plus the radiated noise and the transient jets,
//! through the onset fade and the output gains (the trial's `FlueSynthesis`
//! output write).

use super::{FlueVoice, JetPhase};
use crate::audio::AudioBuf;
use dsp::math::smoothstep_rise;

impl FlueVoice {
    /// Writes sample n of `out` (and of its second channel for a two-channel
    /// pipe), then advances the clock and moves this sample's state to the
    /// previous sample's.
    pub fn write_output(&mut self, out: &mut AudioBuf) {
        let n = self.frame as usize;
        let fs = self.sample_rate;
        let noise = self.jet_state.gate * self.noise_levels.radiated * self.radiated_noise(n);
        let now = self.clock.now;
        let o = &self.output;
        let change = o.radiated - o.radiated_previous;

        // The transient jets radiate the change of their velocity, at their level.
        let radiated = change.mul_add(fs, noise);
        let mut transient = 0.0;
        let enabled = self.chiff.enabled;
        let duration = self.chiff.params.duration;
        for jet in &mut self.chiff.jets {
            if enabled && jet.is_active() {
                let level = jet.level.next();
                let step = level * (jet.velocity - jet.velocity_previous);
                if jet.level.target == 0.0 && jet.level.value == 0.0 {
                    jet.phase = JetPhase::Idle;
                }
                transient = step.mul_add(fs, transient);
                if jet.onset_time + duration < now as f32 {
                    jet.phase = JetPhase::Idle;
                    jet.level.set_frames(0.0, 0.0);
                }
            }
        }

        let o = &self.output;
        let fade = if now < self.clock.start {
            0.0
        } else if now >= self.clock.start + o.onset_fade_length as u64 {
            1.0
        } else {
            smoothstep_rise(o.onset_fade_inverse * (now - self.clock.start) as f32)
        };
        let stride = out.frames as usize;
        out.data[n] = ((radiated + transient) * fade) * o.gains.gains[0].value;
        if o.channels == 2 {
            let side = (o.side - o.side_previous).mul_add(fs, noise * self.noise_levels.side_ratio);
            out.data[stride + n] = o.gains.gains[1].value * (fade * (transient + side));
        }

        self.clock.now = now + 1;
        let s = &mut self.jet_state;
        s.velocity_previous = s.velocity;
        s.flow_previous = s.flow;
        s.delay_previous = s.delay;
        let o = &mut self.output;
        o.radiated_previous = o.radiated;
        o.side_previous = o.side;
        if enabled {
            for jet in self.chiff.jets.iter_mut().filter(|j| j.is_active()) {
                jet.y = jet.y_next;
                jet.x = jet.x_next;
                jet.flow_previous = jet.flow;
                jet.velocity_previous = jet.velocity;
            }
        }
        let r = &mut self.resonator;
        std::mem::swap(&mut r.y, &mut r.y_next);
        std::mem::swap(&mut r.x, &mut r.x_next);
    }
}
