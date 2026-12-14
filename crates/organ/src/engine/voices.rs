//! The pipes and the voices sounding (the trial's `PipeGeneratorsManager`):
//! one generator per pipe, built before the first block; the active list
//! in the order pipes started, which sets the order they are summed in;
//! note on and off; voice stealing under the polyphony limit.

use dsp::signal::ramp::{Exp, Linear};

use super::pipes::{PipeOutput, PipeVoice};
use super::setup::PipeKind;
use crate::audio::AudioBuf;
use crate::generator::{PipeGenerator, PipeState, trial_muted};

/// The Max Polyphony (`max-polyphony`, AudioSettings+4) the trial renders
/// with: 160, what a fresh prefs file saves (AudioSettings' own initial
/// value is 512, clamped to 1..512). A chord of the 50-stop experimental
/// presets passes it, so the steal fades are audible in the dry mix.
pub const DEFAULT_POLYPHONY: usize = 160;

/// A pipe as the engine holds it.
pub struct Pipe {
    /// Boxed, so that a block's work can take it to another thread and
    /// bring it back ([`Generator`]).
    pub generator: Generator,
    pub division: usize,
    pub slot: usize,
    pub kind: PipeKind,
    pub tremulant: Option<usize>,
    pub swell_box: Option<usize>,
    pub gain_db: f32,
    /// `outputs[c][k]`, as built, with their gains as ramps.
    pub delays: Vec<Vec<u32>>,
    pub dry: Vec<Vec<Exp>>,
    pub send: Vec<Vec<Exp>>,
    /// Samples of a steal or retrigger fade (50 ms).
    pub fade: u32,
    /// The trial keeps this pipe's key silent ([`trial_muted`]): a note on it
    /// never starts. Off in the product, where those keys sound.
    muted: bool,
}

impl std::fmt::Debug for Pipe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pipe").finish_non_exhaustive()
    }
}

/// A pipe's generator, where it can change hands.
pub type Generator = Box<PipeGenerator<Box<dyn PipeVoice>>>;

/// A generator of no pipe: what stands in a pipe's place while its own is
/// away, and never renders.
pub fn idle_generator() -> Generator {
    Pipe::new(Box::new(super::pipes::SilentPipe), 0, 0, &[], 0, 0).generator
}

impl Pipe {
    pub fn new(
        voice: Box<dyn PipeVoice>,
        key: u32,
        channels: usize,
        outputs: &[Vec<PipeOutput>],
        frames: usize,
        fade: u32,
    ) -> Self {
        let generator = Box::new(PipeGenerator {
            key: key as i32,
            synth: voice,
            state: PipeState::Idle,
            gain: Linear::new(1.0),
            swell: None,
            output: AudioBuf::new(channels as u32, frames as u32),
            tremulant: AudioBuf::new(1, frames as u32),
            tremulant_on: false,
        });
        Pipe {
            generator,
            division: 0,
            slot: 0,
            kind: PipeKind::Flue,
            tremulant: None,
            swell_box: None,
            gain_db: 0.0,
            delays: outputs.iter().map(|c| c.iter().map(|o| o.delay).collect()).collect(),
            dry: outputs.iter().map(|c| c.iter().map(|o| Exp::new(o.dry)).collect()).collect(),
            send: outputs.iter().map(|c| c.iter().map(|o| Exp::new(o.send)).collect()).collect(),
            fade,
            muted: false,
        }
    }

    /// Keeps the demo's muted keys silent, as the trial does, or lets them
    /// sound.
    pub fn set_trial_mute(&mut self, on: bool) {
        self.muted = on && trial_muted(self.generator.key);
    }

    /// Starts the note at `offset` with `velocity`.
    fn note_on(&mut self, offset: u32, velocity: f32) {
        if self.muted {
            return;
        }
        let g = &mut self.generator;
        match g.state {
            PipeState::Sounding { held: true } => debug_assert!(false, "a note-on on a held pipe"),
            PipeState::Sounding { held: false } => {
                g.unsteal(self.fade);
                g.synth.note_on(offset, velocity, true);
                g.start();
            }
            PipeState::Idle => {
                g.synth.note_on(offset, velocity, false);
                g.start();
            }
        }
    }

    /// Releases the note at `offset`.
    fn note_off(&mut self, offset: u32) {
        let g = &mut self.generator;
        let sounding = g.synth.note_off(offset);
        g.release();
        if !sounding {
            g.retire();
        }
    }

    /// Takes the voice: the generator ramps to silence.
    fn steal(&mut self) {
        self.generator.steal(self.fade);
    }

    fn unsteal(&mut self) {
        self.generator.unsteal(self.fade);
    }

    /// The steal priority: the lower, the sooner it is stolen. Low, quiet,
    /// released flue pipes of the manuals go first. The score is
    /// ((113 − key)·50)/127, plus (0.1 − age)·10·100 when the pipe is at
    /// most 0.1 s old (or the age is NaN), plus gain_dB·0.05·10, plus 50 on
    /// the pedal, plus 60 for a reed, minus 1000 once released. In the
    /// original's operation order (fmul, fmadd).
    pub fn steal_priority(&self) -> f32 {
        let g = &self.generator;
        let age = g.synth.age();
        let quiet = if age > 0.1 { 0.0 } else { (0.1 - age) * 10.0 };
        let mut p = ((113.0 - g.key as u32 as f32) * 50.0) * 0.007874016;
        p = quiet.mul_add(100.0, p);
        p = (self.gain_db * 0.05).mul_add(10.0, p);
        p += if self.division == 0 { 50.0 } else { 0.0 };
        p += if self.kind == PipeKind::Reed { 60.0 } else { 0.0 };
        p - if g.is_held() { 0.0 } else { 1000.0 }
    }
}

/// Every pipe and the voices sounding.
#[derive(Debug)]
pub struct Voices {
    pub pipes: Vec<Pipe>,
    /// Per rank, the index of its first pipe; a rank's pipes follow its
    /// keys.
    pub rank_start: Vec<usize>,
    /// Indices into `pipes`, in the order they started.
    pub active: Vec<usize>,
    pub polyphony: usize,
    /// Per swell box, the pipes that stand in it.
    boxes: Vec<Vec<usize>>,
}

impl Voices {
    /// The voices of `pipes`, rank after rank from `rank_start`, none
    /// sounding.
    pub fn new(pipes: Vec<Pipe>, rank_start: Vec<usize>) -> Self {
        let mut boxes: Vec<Vec<usize>> = Vec::new();
        for (i, pipe) in pipes.iter().enumerate() {
            if let Some(b) = pipe.swell_box {
                if boxes.len() <= b {
                    boxes.resize_with(b + 1, Vec::new);
                }
                boxes[b].push(i);
            }
        }
        Voices { pipes, rank_start, active: Vec::new(), polyphony: DEFAULT_POLYPHONY, boxes }
    }

    fn unstolen(&self) -> usize {
        self.active.iter().filter(|&&i| !self.pipes[i].generator.is_stolen()).count()
    }

    /// Starts a pipe sounding, stealing a voice when over the polyphony limit.
    pub fn pipe_on(&mut self, pipe: usize, offset: u32, velocity: f32) {
        if !self.active.contains(&pipe) {
            self.active.push(pipe);
        }
        self.pipes[pipe].note_on(offset, velocity);
        if self.unstolen() > self.polyphony {
            self.steal_one();
        }
    }

    /// Releases a pipe.
    pub fn pipe_off(&mut self, pipe: usize, offset: u32) {
        if !self.pipes[pipe].generator.is_active() {
            return;
        }
        if self.polyphony < self.active.len() {
            self.pipes[pipe].steal();
        }
        self.pipes[pipe].note_off(offset);
    }

    /// Steals the unstolen pipe of lowest priority,
    /// the earliest of equals.
    fn steal_one(&mut self) {
        let mut best: Option<(usize, f32)> = None;
        for &i in &self.active {
            if self.pipes[i].generator.is_stolen() {
                continue;
            }
            let p = self.pipes[i].steal_priority();
            best = match best {
                Some((b, bp)) if bp <= p => Some((b, bp)),
                _ => Some((i, p)),
            };
        }
        if let Some((i, _)) = best {
            self.pipes[i].steal();
        }
    }

    /// Start of a block: stolen pipes come back, the highest
    /// priority first, while there is room.
    pub fn begin_block(&mut self) {
        while self.unstolen() < self.polyphony {
            let mut best: Option<(usize, f32)> = None;
            for &i in &self.active {
                if !self.pipes[i].generator.is_stolen() {
                    continue;
                }
                let p = self.pipes[i].steal_priority();
                best = match best {
                    Some((b, bp)) if bp >= p => Some((b, bp)),
                    _ => Some((i, p)),
                };
            }
            let Some((i, _)) = best else { break };
            self.pipes[i].unsteal();
        }
    }

    /// End of a block: retired pipes leave the active list,
    /// which keeps its order.
    pub fn end_block(&mut self) {
        let pipes = &self.pipes;
        self.active.retain(|&i| pipes[i].generator.is_active());
    }

    /// The pedal of `swell_box` moved to `value`, for every pipe in it.
    pub fn set_expression(&mut self, swell_box: usize, value: f32) {
        for &i in self.boxes.get(swell_box).map_or(&[][..], Vec::as_slice) {
            self.pipes[i].generator.set_swell(swell_box as u64, value);
        }
    }
}
