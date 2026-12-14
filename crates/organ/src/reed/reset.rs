//! The voice's reset and the generator's synth interface (the trial's
//! `ReedSynthesis` slot 1; the slots that copy, clone and destroy a voice
//! are Rust's `Clone` and `Drop`).

use super::grains::AuxMode;
use super::{ReedVoice, WindSource};
use crate::audio::AudioBuf;
use crate::engine::pipes::PipeVoice;
use crate::flue::setup::filters::block_biquad;
use crate::flue::{Oversampling, Segment};
use crate::generator::{PipeSynth, trial_muted};
use crate::shared::filter_channels;

impl PipeSynth for ReedVoice {
    /// Takes this block's wind (one channel of host frames). With the
    /// pipe's own schedule as the wind source the pressure comes from
    /// [`Self::render`] instead, and only the tuned curve is read here.
    fn set_wind(&mut self, wind: &[f32]) {
        if self.wind_source != WindSource::Schedule {
            self.apply_wind(wind);
        }
        if self.wind_source == WindSource::ControllerTuned {
            for n in 0..self.frames as usize {
                self.tongue_curves.omega[n] = self.pressure_curve.eval(self.pressure[n]);
            }
        }
    }

    /// One block of excitation, from the tremulant's block (host frames)
    /// and whether the tremulant is on.
    fn render(&mut self, tremulant: &AudioBuf, tremulant_on: bool) {
        if self.wind_source == WindSource::Schedule {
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
                self.modulate(n, term);
                self.wind.tremulant_gain.next();
            }
            self.render_noise();
        } else {
            self.upsample_tremulant(tremulant);
            for n in 0..self.frames as usize {
                let term = self.wind.tremulant_upsampled.data[n];
                self.modulate(n, term);
            }
            self.render_noise_oversampled();
        }
    }

    /// The block's samples into `out` (host rate): every internal sample,
    /// then the grains' resonances, the decimation when oversampled and
    /// the output filter. A dead pipe or a trial-muted key writes zeros.
    fn output(&mut self, out: &mut AudioBuf) {
        if self.dead || (self.demo_mute.0 && trial_muted(self.key)) {
            out.zero();
            return;
        }
        let mut oversampled = (self.oversampling != Oversampling::X1).then(|| std::mem::take(&mut self.oversampled));
        self.frame = 0;
        while self.frame < self.frames {
            self.step(oversampled.as_mut().unwrap_or(&mut *out));
            self.frame += 1;
        }
        self.mix_grain_resonances(oversampled.as_mut().unwrap_or(&mut *out));
        if let Some(block) = oversampled {
            match self.oversampling {
                Oversampling::X4 => self.decimator4.process(&block, out),
                Oversampling::X2 => self.decimator2.process(&block, out),
                Oversampling::X1 => {}
            }
            self.oversampled = block;
        }
        let bank = &mut self.output_filter;
        if bank.channel_count == 0 || bank.channels[0].sections.is_empty() {
            return;
        }
        filter_channels(bank, out);
    }

    /// Dead, or released and past its release and tail.
    fn is_finished(&self) -> bool {
        if self.dead {
            return true;
        }
        self.timing.release.wrapping_add(self.clock.off).wrapping_add(self.timing.tail) < self.clock.now
    }

    /// Blew up (the reed never does: nothing sets this but a reset).
    fn is_dead(&self) -> bool {
        self.dead
    }

    /// Back to the state before any note: the tongue at rest, the bore
    /// silent, the filters and buffers cleared, new oscillator phases, the
    /// clock at 0 and the schedule one idle segment. The note's start time
    /// stays.
    fn reset(&mut self) {
        let ts = &mut self.tongue_state;
        ts.previous_filtered = 0.0;
        ts.opening = self.tongue.rest_opening;
        ts.opening_previous = self.tongue.rest_opening;
        ts.previous_radiation = 0.0;
        ts.position = 0.0;
        ts.position_previous = 0.0;
        ts.velocity = 0.0;
        self.wind.bank.draw_phases();
        self.gain_envelope.set(1.0, 0.0);
        self.gain_events.release_at = None;
        self.gain_events.attack_at = None;
        self.schedule.pending_on = None;
        self.schedule.pending_off = None;
        self.clock.now = 0;
        self.clock.on = 0;
        self.clock.off = self.schedule.unreleased_off;
        self.schedule.segments.truncate(1);
        if self.schedule.segments.is_empty() {
            self.schedule.segments.push(Segment::default());
        }
        self.schedule.segments[0] = Segment::default();
        self.pressure.fill(0.0);
        self.modulation.fill(0.0);
        let (t, c) = (&self.tongue, &mut self.tongue_curves);
        c.omega.fill(t.omega);
        c.opening_gain.fill(t.opening_gain);
        c.coupling.fill(t.coupling);
        c.q.fill(t.q);
        c.softness.fill(t.softness);
        for buffer in [
            &mut self.grains.buffer,
            &mut self.noise.flow_upsampled,
            &mut self.noise.output_upsampled,
            &mut self.noise.flow,
            &mut self.noise.output,
            &mut self.oversampled,
            &mut self.wind.tremulant_upsampled,
        ] {
            buffer.zero();
        }
        self.noise.flow_history = 0.0;
        self.noise.output_history = 0.0;
        self.wind.tremulant_gain.set_frames(0.0, 0.0);
        self.wind.last_tremulant = 0.0;
        for v in [&mut self.bore.x, &mut self.bore.y, &mut self.bore.x_next, &mut self.bore.y_next] {
            v.fill(0.0);
        }
        for b in &mut self.noise.biquads {
            *b = block_biquad(b.filter);
        }
        self.flow_filter = block_biquad(self.flow_filter.filter);
        let f = &mut self.wind.filter;
        f.x1 = 0.0;
        f.y1 = ((f.b_x + f.b_x1) * 0.0) / (f.a1 + 1.0);
        self.dead = false;
        for bank in [
            &mut self.output_filter,
            &mut self.grains.filter,
            &mut self.noise.flow_filter,
            &mut self.noise.output_filter,
        ] {
            bank.clear_state();
        }
        let g = &mut self.grains;
        g.gain_ramp.set(if g.mode == AuxMode::ClosureGrains { 0.0 } else { 1.0 }, 0.0);
        for bank in &mut g.banks {
            bank.draw_phases();
        }
        g.countdown = g.update_period;
        g.active.clear();
        match self.oversampling {
            Oversampling::X2 => {
                self.decimator2.state.fill(0.0);
                self.decimator2.phase_b = 0;
                self.decimator2.phase_a = 0;
            }
            Oversampling::X4 => self.decimator4.state.fill(0.0),
            Oversampling::X1 => {}
        }
    }
}

impl PipeVoice for ReedVoice {
    /// Note-on at `offset` host samples into the block. A new note
    /// restarts the clock; a retrigger keeps it. The velocity does not
    /// shape the reed.
    fn note_on(&mut self, offset: u32, _velocity: f32, retrigger: bool) {
        self.note_schedule().note_on(offset, retrigger);
    }

    /// Note-off at `offset` host samples; returns whether the pipe still
    /// sounds.
    fn note_off(&mut self, offset: u32) -> bool {
        self.note_schedule().note_off(offset)
    }

    /// Seconds since note-on, by which the engine ranks pipes to steal.
    fn age(&self) -> f32 {
        self.sample_period * self.clock.now.wrapping_sub(self.clock.on) as f32
    }
}
