//! The block methods the pipe generator calls: the sample loop with its
//! decimation, blow-up check and output filter (the trial's `FlueSynthesis`
//! output, vtable slot 7).

use super::FlueVoice;

impl FlueVoice {
    /// One internal sample of the model, from the output gains to the
    /// modal update.
    pub fn step(&mut self) {
        self.output.gains.step();
        self.regime_control();
        self.arm_transients();
        self.update_mode_y();
        self.update_transient_y();
        let n = self.frame as usize;
        self.jet_state.pressure = self.drive.pressure[n] * self.drive.wind_factor[n];
        if self.chiff.enabled {
            for jet in self.chiff.jets.iter_mut().filter(|j| j.is_active()) {
                jet.pressure = jet.pressure_input[n];
            }
        }
        self.jet();
        let beta = self.jet.bernoulli;
        let s = &mut self.jet_state;
        s.bernoulli = s.velocity_previous * (beta * s.velocity_previous.abs());
        if self.chiff.enabled {
            for jet in self.chiff.jets.iter_mut().filter(|j| j.is_active()) {
                jet.bernoulli = jet.velocity_previous * (beta * jet.velocity_previous.abs());
            }
        }
        self.update_modes();
    }
}
