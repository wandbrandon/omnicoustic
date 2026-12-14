//! Arming the transient jets: at its sample index in the block, a jet takes
//! its start state from the seed snapshot and becomes active.

use super::{FlueVoice, JetPhase};

impl FlueVoice {
    /// Arms each transient jet due at this sample (the trial's
    /// `FlueSynthesis` transient snapshot).
    pub fn arm_transients(&mut self) {
        let t = &mut self.chiff;
        if !t.enabled {
            return;
        }
        let seed = &t.seed;
        for jet in &mut t.jets {
            if jet.phase != (JetPhase::Armed { at: self.frame }) {
                continue;
            }
            jet.phase = JetPhase::Active;
            jet.y = seed.y[0];
            jet.x = seed.x[0];
            jet.velocity_previous = seed.velocity;
            jet.velocity = seed.velocity;
            jet.flow_previous = seed.flow;
            jet.velocity_ring.samples.clone_from(&seed.velocity_ring.samples);
            jet.velocity_ring.newest = seed.velocity_ring.newest;
        }
    }
}
