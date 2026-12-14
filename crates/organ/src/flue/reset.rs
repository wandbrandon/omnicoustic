//! The voice's reset and the generator's synth interface (the trial's
//! `FlueSynthesis` vtable slots 1 and 8; slots 11–14 — same model, copy
//! state, clone, destroy — are Rust's `PartialEq`, `Clone::clone_from`,
//! `Clone` and `Drop`).
//!
//! The reset (slot 1) and a note-on after it are proven on configured
//! voices of real stops (the `flue_pipe_reset` oracle case), and two
//! seconds of played blocks after them in `flue_pipe`
//! (research/organ/notes/flue-autotune-port.md).

use super::envelope::take_pending;
use super::wind::map_pressure;
use super::{FlueVoice, JetKind, JetPhase, Oversampling, Regime, Segment, WindSource};
use crate::audio::AudioBuf;
use crate::engine::pipes::PipeVoice;
use crate::generator::{PipeSynth, trial_muted};
use dsp::math::{smoothstep_fall, smoothstep_rise};
use dsp::rng::Xorshift128;

/// A sample larger than this means the model blew up.
const BLOW_UP: f32 = 100.0;

/// `dst` becomes `src` cut or padded with zeros to `len`, in its own storage.
fn pad_into(dst: &mut Vec<f32>, src: &[f32], len: usize) {
    dst.clear();
    dst.extend_from_slice(&src[..src.len().min(len)]);
    dst.resize(len, 0.0);
}

/// A schedule of one idle segment, in its own storage.
fn idle_schedule(segments: &mut Vec<Segment>) {
    segments.clear();
    segments.push(Segment::default());
}

impl PipeSynth for FlueVoice {
    /// Takes this block's wind (one channel of host frames). Runs only
    /// while the pipe sounds.
    ///
    /// The original also notifies the wind controller while the key is
    /// held; that is the controller's side and is left to the caller.
    fn set_wind(&mut self, wind: &[f32]) {
        if self.wind_source == WindSource::Schedule {
            return;
        }
        if self.jet.model != JetKind::Table {
            self.set_classic_wind(wind);
            return;
        }
        let e = &mut self.envelope;
        take_pending(&mut e.pending_on, &mut e.pending_off, &mut self.clock, e.unreleased_off);
        debug_assert_eq!(self.drive.pressure.len(), self.oversampling.factor() as usize * wind.len());
        let source = if self.oversampling == Oversampling::X1 {
            wind
        } else {
            let u = &mut self.wind_upsampler;
            debug_assert!(u.input_frames == wind.len() as u64 && u.buffer.channels == 1);
            u.process(wind);
            u.buffer.channel(0)
        };
        debug_assert_eq!(source.len(), self.drive.pressure.len());

        // The attack and release smoothsteps, on a 32-bit clock.
        let map = &self.envelope.map;
        let (on, off) = (self.clock.on, self.clock.off);
        let t = &self.timing;
        let mut now = self.clock.now as u32;
        for n in 0..self.frames as usize {
            let at = now as u64;
            let level = if at < on {
                0.0
            } else if at < t.attack.wrapping_add(on) {
                smoothstep_rise(t.attack_inverse * (at - on) as f32)
            } else if at <= off {
                1.0
            } else {
                smoothstep_fall(t.release_inverse * (at - off) as f32)
            };
            let e = level * source[n];
            self.drive.pressure[n] = map_pressure(e, map.low, map.nominal, map.high);
            self.drive.envelope[n] = e;
            self.drive.wind_factor[n] = 1.0;
            now = now.wrapping_add(1);
        }
    }

    /// One block of excitation, from the tremulant's block (host frames)
    /// and whether the tremulant is on.
    fn render(&mut self, tremulant: &AudioBuf, tremulant_on: bool) {
        if self.wind_source == WindSource::Schedule && self.jet.model != JetKind::Table {
            self.render_pressure_envelope();
        }
        debug_assert_eq!(tremulant.frames, self.host_frames);
        if tremulant.frames != self.host_frames {
            return;
        }
        self.aim_tremulant(tremulant_on);
        if self.oversampling == Oversampling::X1 {
            for n in 0..self.frames as usize {
                let term = self.wind.tremulant_gain.value * tremulant.data[n];
                self.modulate_wind(n, term);
                self.wind.tremulant_gain.next();
                self.filter_wind(n);
            }
            self.render_noise();
        } else {
            self.upsample_tremulant(tremulant);
            for n in 0..self.frames as usize {
                let term = self.wind.tremulant_upsampled.data[n];
                self.modulate_wind(n, term);
                self.filter_wind(n);
            }
            self.render_noise_oversampled();
        }
    }

    /// The block's samples into `out` (host rate): every internal sample
    /// from the note's start, decimated when oversampled, then the output
    /// filter. A pipe whose block peaks at 100 or more (or NaN) is dead and
    /// silent from then on; a dead pipe or a trial-muted key writes zeros.
    fn output(&mut self, out: &mut AudioBuf) {
        if self.dead || (self.demo_mute.0 && trial_muted(self.key)) {
            out.zero();
            return;
        }
        let mut oversampled = (self.oversampling != Oversampling::X1).then(|| std::mem::take(&mut self.oversampled));
        self.frame = 0;
        while self.frame < self.frames {
            if self.clock.start <= self.clock.now {
                self.step();
            }
            self.write_output(oversampled.as_mut().unwrap_or(&mut *out));
            self.frame += 1;
        }
        if let Some(block) = oversampled {
            match self.oversampling {
                Oversampling::X4 => self.decimator4.process(&block, out),
                Oversampling::X2 => self.decimator2.process(&block, out),
                Oversampling::X1 => {}
            }
            self.oversampled = block;
        }

        if !(out.peak() < BLOW_UP) {
            self.dead = true;
            out.zero();
            return;
        }
        let bank = &mut self.output_filter;
        if bank.channel_count == 0 || bank.channels[0].sections.is_empty() {
            return;
        }
        debug_assert!(out.channels == bank.channel_count && out.frames.is_multiple_of(8));
        if out.channels != bank.channel_count || !out.frames.is_multiple_of(8) {
            return;
        }
        let stride = out.frames as usize;
        for c in 0..out.channels as usize {
            // AudioBuf data is 16-byte aligned; a channel is when its offset is.
            bank.process(c, out.channel_mut(c), (c * stride).is_multiple_of(4));
        }
    }

    /// Dead, or released and past its release and tail (slot 9).
    fn is_finished(&self) -> bool {
        if self.dead {
            return true;
        }
        self.clock.now > self.timing.release.wrapping_add(self.clock.off).wrapping_add(self.timing.tail)
    }

    /// Blew up (slot 10).
    fn is_dead(&self) -> bool {
        self.dead
    }

    /// Back to the state before any note: the steady start state, fresh
    /// noise, turbulence phases and schedules, the clock at 0 (slot 1).
    fn reset(&mut self) {
        let snap = &self.start;
        // The jet at rest, its rings and the modes from the start state.
        self.jet_state.pressure = self.jet.resting_pressure;
        let delay = (1.0 / self.jet.resting_pressure).mul_add(self.jet.delay_coefficient, -1.0);
        self.jet_state.delay = delay;
        self.jet_state.delay_previous = delay;
        self.wind.bank.draw_phases();
        self.wind.bank.count = self.wind.bank.period;
        self.noise.attack_generator = Xorshift128::seeded(self.noise.attack_seed);
        self.noise_levels.jet_level = 0.0;
        self.noise_levels.radiated = 0.0;
        self.jet_state.noise_drive = 0.0;
        self.jet_state.bernoulli = 0.0;
        self.jet_state.gate = 0.0;
        self.jet_state.drive = 0.0;
        for v in [&mut self.drive.pressure, &mut self.drive.envelope, &mut self.drive.wind_factor] {
            v.fill(0.0);
        }
        for b in [
            &mut self.noise.jet,
            &mut self.noise.radiated,
            &mut self.noise.jet_upsampled,
            &mut self.noise.radiated_upsampled,
            &mut self.oversampled,
            &mut self.wind.tremulant_upsampled,
        ] {
            b.zero();
        }
        self.noise.jet_history = 0.0;
        self.noise.radiated_history = 0.0;
        self.regime.peaks.fill(0.0);
        for v in [
            &mut self.regime.increments.y_scale,
            &mut self.regime.increments.x_scale,
            &mut self.regime.increments.y_feedback,
            &mut self.regime.increments.x_feedback,
        ] {
            v.fill(0.0);
        }
        self.wind.tremulant_gain.set_frames(0.0, 0.0);
        self.wind.last_tremulant = 0.0;
        for b in &mut self.noise.biquads {
            b.filter.state = [0.0; 4];
        }
        self.wind.filter.x1 = 1.0;
        self.wind.filter.y1 = (self.wind.filter.b_x + self.wind.filter.b_x1) / (self.wind.filter.a1 + 1.0);
        self.output.gains.samples_left = 0;
        self.envelope.pending_on = None;
        self.envelope.pending_off = None;
        self.clock.on = 0;
        self.clock.now = 0;
        self.clock.off = self.envelope.unreleased_off;
        idle_schedule(&mut self.envelope.segments);
        let ramp = &mut self.envelope.pressure_ramp;
        ramp.remaining = 0;
        ramp.value = ramp.target;
        self.envelope.pending_change = None;
        for g in &mut self.output.gains.gains {
            g.remaining = 0;
            g.value = g.target;
        }
        if self.chiff.enabled {
            let seed = &self.chiff.seed;
            for (jet, schedule) in self.chiff.jets.iter_mut().zip(&mut self.envelope.transient_arming.schedules) {
                jet.phase = JetPhase::Idle;
                jet.level.set_frames(0.0, 0.0);
                jet.y = seed.y.first().copied().unwrap_or(0.0);
                jet.x = seed.x.first().copied().unwrap_or(0.0);
                jet.velocity_previous = seed.velocity;
                jet.velocity = seed.velocity;
                jet.flow_previous = seed.flow;
                jet.velocity_ring.clone_from(&seed.velocity_ring);
                idle_schedule(schedule);
            }
        }
        // The regime controller back to its initial coefficients: the
        // current regime's ramps at their targets, the damping ramps at
        // theirs (mode 0's at 0 while the wind is below 80 % of nominal).
        let rc = &mut self.regime;
        rc.countdown = rc.period as i32;
        if let Some(r) = rc.regime.map(Regime::index) {
            for (ramp, &target) in rc.ramps[r].iter_mut().zip(&rc.targets[r]) {
                ramp.set_frames(target, 0.0);
            }
        }
        let map = &self.envelope.map;
        let low = map.current <= map.nominal * 0.8;
        for (i, (ramp, &target)) in rc.damping_ramps.iter_mut().zip(&rc.damping_targets).enumerate() {
            ramp.set_frames(if low && i == 0 { 0.0 } else { target }, 0.0);
        }
        self.regime.start_time = None;
        self.regime.tracking = true;
        let lanes = self.resonator.y_scale.len();
        let init = &self.initial_coefficients;
        pad_into(&mut self.resonator.y_scale, &init.y_scale, lanes);
        pad_into(&mut self.resonator.x_scale, &init.x_scale, lanes);
        pad_into(&mut self.resonator.y_feedback, &init.y_feedback, lanes);
        pad_into(&mut self.resonator.x_feedback, &init.x_feedback, lanes);
        pad_into(&mut self.resonator.jet_weight, &init.jet_weight, lanes);
        let n = self.resonator.y.len();
        pad_into(&mut self.resonator.y, &snap.state.y, n);
        pad_into(&mut self.resonator.x, &snap.state.x, n);
        self.resonator.y_next.clone_from(&self.resonator.y);
        self.resonator.x_next.clone_from(&self.resonator.x);
        self.jet_state.velocity_ring.clone_from(&snap.state.velocity_ring);
        self.jet_state.derivative_ring.clone_from(&snap.state.derivative_ring);
        self.jet_state.velocity_previous = snap.state.velocity;
        self.jet_state.velocity = snap.state.velocity;
        self.output.radiated_previous = snap.radiated;
        self.output.radiated = snap.radiated;
        self.output.side_previous = snap.side;
        self.output.side = snap.side;
        self.mouth.state = snap.mouth_state;
        self.tracker.filter.state = snap.tracker_state;
        self.tracker.estimate = snap.energy;
        self.jet_state.flow = snap.state.flow;
        self.jet_state.flow_previous = snap.state.flow;
        // The three banks' running states: the output filter's and the two noise
        // filters'.
        self.output_filter.clear_state();
        self.noise.jet_filter.clear_state();
        self.noise.radiated_filter.clear_state();
        self.dead = false;
        self.decimator2.state.fill(0.0);
        self.decimator2.phase_a = 0;
        self.decimator2.phase_b = 0;
        self.decimator4.state.fill(0.0);
    }
}

impl PipeVoice for FlueVoice {
    /// Note-on at `offset` host samples into the block (the trial's
    /// `FlueSynthesis` slot 2). A new note restarts the clock; a retrigger
    /// keeps it. The schedule after the sounding segment is dropped and an
    /// attack appended, crossfading from a release still running. The
    /// velocity does not shape the flue pipe.
    fn note_on(&mut self, offset: u32, _velocity: f32, retrigger: bool) {
        self.schedule().note_on(offset, retrigger);
    }

    /// Note-off at `offset` host samples into the block (the trial's
    /// `FlueSynthesis` slot 3); returns whether the pipe still sounds. The
    /// schedule after the sounding segment is dropped and a release
    /// appended, crossfading from an attack still running.
    fn note_off(&mut self, offset: u32) -> bool {
        self.schedule().note_off(offset)
    }

    /// Seconds since note-on, by which the engine ranks pipes to steal
    /// (vtable slot 4).
    fn age(&self) -> f32 {
        self.sample_period * self.clock.now.wrapping_sub(self.clock.on) as f32
    }
}
