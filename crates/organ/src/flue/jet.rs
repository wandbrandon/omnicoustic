//! The jet: the pressure gate, the delayed mouth velocity, the flow
//! nonlinearity and the turbulence level, for the main jet and the
//! transient jets (the trial's `FlueSynthesis` jet).

use super::{ChiffParams, FlueVoice, JetKind, TransientJet};
use dsp::math::{smootherstep, smoothstep_fall, smoothstep_rise};

/// E₁'s attack, the derivative of the smoothstep scaled to a peak of 1:
/// 30u²(u − 1)²·(16/30), as compiled: u²·fma(u, fma(u, 30, −60), 30)·0.53333336.
#[inline]
fn attack_bump(u: f32) -> f32 {
    let u2 = u * u;
    u2 * u.mul_add(u.mul_add(30.0, -60.0), 30.0) * 0.533_333_36
}

impl FlueVoice {
    /// One sample of the jet: sets the gate, the drive, the noise drive
    /// and the turbulence levels, then runs the transient jets.
    pub fn jet(&mut self) {
        let p = self.jet_state.pressure;
        let at = self.frame as usize;
        let env = self.drive.envelope[at];
        let params = &self.jet;
        let now = self.clock.now;
        let off = self.clock.off;

        // The gate: 0 at or below the onset, 1 above full, a smoothstep between.
        let blowing = if p <= params.full_pressure {
            if p <= params.onset_pressure {
                None
            } else {
                Some(smoothstep_rise((p - params.onset_pressure) * params.onset_width_inverse))
            }
        } else {
            Some(1.0)
        };
        self.jet_state.gate = match blowing {
            Some(gate) => {
                let fade = params.release_fade_rate;
                if !(fade <= 0.0) && !(gate <= 0.0) && now > off {
                    let u = fade * (now - off) as f32;
                    gate * if u > 1.0 { 0.0 } else { 1.0 - smootherstep(u) }
                } else {
                    gate
                }
            }
            None => 0.0,
        };

        let model = params.model;
        let inverse;
        let delay = if blowing.is_some() && !(p <= params.onset_pressure) {
            inverse = 1.0 / p;
            match model {
                JetKind::Windway | JetKind::Scaled => {
                    let delay = params.delay_coefficient.mul_add(inverse, -1.0);
                    self.jet_state.delay = delay;
                    delay
                }
                JetKind::Table => self.table_delay(env),
            }
        } else if model != JetKind::Table {
            // No jet: the flow holds, the delay rests at its idle value.
            let s = &mut self.jet_state;
            s.drive = 0.0;
            s.flow = s.flow_previous;
            let resting = params.delay_coefficient / params.resting_pressure - 1.0;
            s.delay_previous = resting;
            s.delay = resting;
            s.noise_drive = 0.0;
            self.transient_jets();
            return;
        } else {
            inverse = 1.0 / p;
            self.table_delay(env)
        };

        let velocity = self.jet_state.velocity_ring.read(delay);
        let params = &self.jet;
        let s = &mut self.jet_state;
        match model {
            JetKind::Windway | JetKind::Scaled => {
                let argument = inverse * (velocity * params.gain) - params.offset;
                let flow = p * argument.tanh();
                s.flow = flow;
                s.drive = params.drive_scale * (flow - s.flow_previous);
            }
            JetKind::Table => {
                let drive = if params.uses_velocity_derivative {
                    let derivative = s.derivative_ring.read(delay);
                    let flow_scale = params.flow_table.eval(env);
                    let gain = params.gain_table.eval(env);
                    let t = ((velocity * gain).mul_add(params.table_argument_scale, -params.table_offset)).tanh();
                    // The derivative of the flow, with no κ on this path.
                    (derivative * flow_scale) * (1.0 - t * t)
                } else {
                    let argument = velocity * params.gain_table.eval(env);
                    let flow = params.flow_table.eval(env) * (argument - params.offset).tanh();
                    s.flow = flow;
                    params.drive_scale * (flow - s.flow_previous)
                };
                s.drive = drive;
                // The gate fades linearly over one period after note-off.
                s.gate = 1.0;
                if now >= off {
                    let period = (self.sample_rate / self.fundamental).round();
                    s.gate = if !(period + off as f32 <= now as f32) { 1.0 - (now - off) as f32 / period } else { 0.0 };
                }
            }
        }

        let jet_level = self.turbulence_level(env);
        self.jet_state.noise_drive = jet_level * self.jet_noise(at);
        self.transient_jets();
    }

    /// Model 3's delay: the delay table at the envelope, less one, moved at
    /// most the slew limit from the last sample's.
    fn table_delay(&mut self, env: f32) -> f32 {
        let params = &self.jet;
        let s = &mut self.jet_state;
        let mut delay = params.delay_table.eval(env) - 1.0;
        s.delay = delay;
        let limit = params.delay_slew;
        if !(limit <= 0.0) {
            let previous = s.delay_previous;
            let mut change = delay - previous;
            if change < -limit {
                change = -limit;
            }
            if limit < change {
                change = limit;
            }
            delay = previous + change;
            s.delay = delay;
        }
        delay
    }

    /// E₁ and E₂ at this sample; returns E₁ as it drives the noise.
    fn turbulence_level(&mut self, env: f32) -> f32 {
        let at = self.frame as usize;
        let wind = self.drive.wind_factor[at];
        let c = self.clock;
        let t = &mut self.noise_levels;
        if self.jet.model != JetKind::Table {
            if c.now < c.on {
                t.jet_level = 0.0;
                t.radiated = 0.0;
                return 0.0;
            }
            if c.now < t.attack + c.on {
                // The attack: a bump for E₁, a smoothstep for E₂.
                let u = t.attack_inverse * (c.now - c.on) as f32;
                let (level, rise) = if (u >= 0.0 || u.is_nan()) && !(u > 1.0) {
                    (t.attack_peak * attack_bump(u), smootherstep(u))
                } else {
                    (t.attack_peak * 0.0, if u < 0.0 { 0.0 } else { 1.0 })
                };
                let mut level = level;
                t.radiated = t.radiated_level * rise;
                if c.now > t.hold + c.on && level < t.sustain {
                    level = t.sustain;
                }
                return self.scale_turbulence(level, wind);
            }
            let (level, radiated) = if c.now <= c.off {
                (t.sustain, t.radiated_level)
            } else {
                let fade = smoothstep_fall((c.now - c.off) as f32 * self.timing.release_inverse);
                (fade * t.sustain, fade * t.radiated_level)
            };
            t.jet_level = level * wind;
            t.radiated = radiated * wind;
            return t.jet_level;
        }
        // The table jet: E₁ rises to the sustain level over the first half of
        // the envelope and to the attack peak over the second, in double.
        let level = if env <= 0.5 {
            env * (t.sustain + t.sustain)
        } else {
            let slope = ((t.attack_peak - t.sustain) + (t.attack_peak - t.sustain)) as f64;
            slope.mul_add(env as f64 - 0.5, t.sustain as f64) as f32
        };
        t.radiated = (t.radiated_level + t.radiated_level) * env;
        self.scale_turbulence(level, wind)
    }

    fn scale_turbulence(&mut self, level: f32, wind: f32) -> f32 {
        let t = &mut self.noise_levels;
        t.jet_level = wind * level;
        t.radiated *= wind;
        t.jet_level
    }

    /// The transient jets' gates and flows (the same nonlinearity on their
    /// own rings and pressures, always the classic model).
    fn transient_jets(&mut self) {
        if !self.chiff.enabled {
            return;
        }
        let kappa = self.jet.drive_scale;
        let params = &self.chiff.params;
        for jet in &mut self.chiff.jets {
            if jet.is_active() {
                transient_jet(jet, params, kappa);
            }
        }
    }
}

fn transient_jet(jet: &mut TransientJet, params: &ChiffParams, kappa: f32) {
    let p = jet.pressure;
    let onset = params.onset_pressure;
    jet.gate = if p > onset + params.onset_width {
        1.0
    } else if p <= onset {
        0.0
    } else {
        smoothstep_rise((p - onset) * params.onset_width_inverse)
    };
    if p <= onset {
        jet.drive = 0.0;
        jet.flow = jet.flow_previous;
        return;
    }
    let inverse = 1.0 / p;
    let delay = params.delay_coefficient.mul_add(inverse, -1.0);
    let velocity = jet.velocity_ring.read(delay);
    let argument = inverse * (params.gain * velocity) - params.offset;
    let flow = p * argument.tanh();
    jet.flow = flow;
    jet.drive = kappa * (flow - jet.flow_previous);
}
