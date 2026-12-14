//! A pipe generator: one sounding pipe (stop rank × key) as the engine
//! drives it every block. It runs the pipe's synthesis, the swell box and
//! the gain ramp, and retires the pipe when it is finished (the trial's
//! `PipeGenerator`).

use dsp::signal::ramp::Linear;

use crate::audio::AudioBuf;
use crate::swell::SwellFilter;

/// Multiplies a block by a linear ramp (the trial's `AudioBuf::applyRamp`):
/// frame by frame by the ramp's value before each step, or, when the ramp
/// is idle, the whole buffer by its value (unless that is 1).
pub fn apply_ramp(buffer: &mut AudioBuf, ramp: &mut Linear) {
    if ramp.count == 0 {
        let gain = ramp.value;
        if gain != 1.0 {
            for x in &mut buffer.data {
                *x *= gain;
            }
        }
        return;
    }
    let stride = buffer.frames as usize;
    for n in 0..buffer.frames as usize {
        let gain = ramp.next();
        for channel in 0..buffer.channels as usize {
            buffer.data[channel * stride + n] *= gain;
        }
    }
}

/// The keys the trial's trial keeps silent: MIDI 42, 44, 46, 85, 87, 90, 92
/// and 94. An engine with the trial's mute on never starts a pipe on one
/// (`Pipe::set_trial_mute`), so its generator
/// stays idle and silent.
pub fn trial_muted(key: i32) -> bool {
    matches!(key, 42 | 44 | 46 | 85 | 87 | 90 | 92 | 94)
}

/// The synthesis side of a pipe, as a generator calls it each block.
pub trait PipeSynth {
    /// The wind for this block: the division and stop's wind buffer.
    fn set_wind(&mut self, wind: &[f32]);
    /// The excitation, with the tremulant's buffer and whether it is on.
    fn render(&mut self, tremulant: &AudioBuf, tremulant_on: bool);
    /// The pipe's samples for the block.
    fn output(&mut self, out: &mut AudioBuf);
    /// Released and silent: the generator may retire the pipe.
    fn is_finished(&self) -> bool;
    /// Blew up (and was silenced).
    fn is_dead(&self) -> bool;
    /// Back to the state before any note.
    fn reset(&mut self);
}

/// Where a pipe is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PipeState {
    /// Silent and free: renders zeros and holds nothing.
    #[default]
    Idle,
    /// Sounding, until its synthesis finishes. `held` is whether a key
    /// holds it (a note-on until the note-off).
    Sounding { held: bool },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PipeGenerator<S> {
    pub key: i32,
    pub synth: S,
    pub state: PipeState,
    /// The generator's gain (steal and retrigger fades). A target of 0 is a
    /// steal: ramping to silence to make room for another pipe.
    pub gain: Linear,
    pub swell: Option<SwellFilter>,
    pub output: AudioBuf,
    pub tremulant: AudioBuf,
    pub tremulant_on: bool,
}

impl<S: PipeSynth> PipeGenerator<S> {
    /// The pipe sounds (or is finishing).
    pub fn is_active(&self) -> bool {
        self.state != PipeState::Idle
    }

    /// A key holds the pipe.
    pub fn is_held(&self) -> bool {
        self.state == PipeState::Sounding { held: true }
    }

    /// The pipe is ramping to silence to make room for another.
    pub fn is_stolen(&self) -> bool {
        self.gain.target == 0.0
    }

    /// Starts the pipe's note: sounding, held.
    pub fn start(&mut self) {
        self.state = PipeState::Sounding { held: true };
    }

    /// The note is released: the key no longer holds the pipe.
    pub fn release(&mut self) {
        if let PipeState::Sounding { held } = &mut self.state {
            *held = false;
        }
    }

    /// Fades the pipe to silence over `frames` samples, to make room.
    pub fn steal(&mut self, frames: u32) {
        self.gain.set_frames(0.0, frames as f32);
    }

    /// Brings the pipe back up over `frames` samples.
    pub fn unsteal(&mut self, frames: u32) {
        self.gain.set_frames(1.0, frames as f32);
    }

    /// Retires the pipe: idle, gain back to 1 at once, synth reset.
    pub fn retire(&mut self) {
        self.state = PipeState::Idle;
        self.gain.set_frames(1.0, 0.0);
        self.synth.reset();
    }

    fn is_silent(&self) -> bool {
        self.gain.target == 0.0 && self.gain.value == 0.0
    }

    /// One block of the pipe into `output` (the trial's
    /// `PipeGenerator::renderBlock`). `wind` is the block's wind for the
    /// pipe's division and stop.
    pub fn render_block(&mut self, wind: &[f32]) {
        let PipeState::Sounding { held } = self.state else {
            self.output.zero();
            return;
        };
        if self.is_stolen() && self.is_silent() {
            // A stolen pipe that reached silence is retired, unless a key holds it.
            self.output.zero();
            if !held {
                self.retire();
            }
        } else {
            self.synth.set_wind(wind);
            self.synth.render(&self.tremulant, self.tremulant_on);
            self.synth.output(&mut self.output);
            if let Some(swell) = &mut self.swell {
                swell.process(&mut self.output);
            }
            if self.gain.count != 0 {
                apply_ramp(&mut self.output, &mut self.gain);
            }
            if self.synth.is_finished() {
                assert!(!held || self.synth.is_dead(), "a held pipe (key {}) finished without dying", self.key);
                self.retire();
            }
        }
    }

    /// The expression pedal of box `swell_box` moved to `value`
    /// (the trial's `SwellFilter::setValue` through the generator).
    pub fn set_swell(&mut self, swell_box: u64, value: f32) {
        let active = self.is_active();
        if let Some(swell) = &mut self.swell
            && swell.swell_box == swell_box
        {
            swell.set_value(value, active);
        }
    }
}
