//! The harp stage's pedal smoother: the pedal floor, set as a target once
//! per 64-frame block, through a Gaussian FIR over the last targets and a
//! peak hold that decays per sample. The reverb's pedal measure reads the
//! first output sample of the block as its floor, so the reverb's gains
//! follow the pedal over about 45 blocks instead of at once.
//!
//! * Kernel ([`Kernel::new`]): length L = ((rate · half-width) as u32 · 2 +
//!   14) rounded down to 16 (2880 at 48 kHz), frames F = 64, decay =
//!   10^(−90 / (20 · rate · T)), T the mean damping time looked up on a
//!   model curve, at least 1e-4 s.
//! * Step ([`Smoother::step`]): at the start of each block, before the
//!   voices, with the block's target.
//! * Reset ([`Smoother::reset`]): the player's stop.
use dsp::math::db_to_gain;

/// The kernel length for `rate` and the window half-width (seconds).
pub fn length(rate: f32, half_width: f32) -> usize {
    (((rate * half_width) as u32).wrapping_mul(2).wrapping_add(14) & !15) as usize
}

/// The peak hold's decay per sample, for `rate` and `seconds` (the time
/// the hold takes to fall by 90 dB).
pub fn decay(rate: f32, seconds: f32) -> f32 {
    let x = -90.0 / (rate * seconds);
    db_to_gain(x)
}

/// The smoother's kernel.
#[derive(Debug, Clone, PartialEq)]
pub struct Kernel {
    /// count · frames taps; tap k·F + j weighs the target k blocks
    /// back at sample j of the block.
    pub(crate) taps: Vec<f32>,
    /// History length L / F + 2.
    pub(crate) count: usize,
    /// Frames per step.
    pub(crate) frames: usize,
    /// min(decay, 0.999999).
    pub(crate) decay: f32,
}

impl Kernel {
    /// The window is exp(ln(0.001)·((i − c)/c)²), c = (L −
    /// 1)/2, over i < L, normalised to sum 1 (summed in order, scaled by
    /// 1/sum); tap j sums the window over [max(j − F, 0), min(j, L)).
    /// `length` must be a multiple of 4.
    pub fn new(decay: f32, length: usize, frames: usize) -> Kernel {
        let decay = if decay <= 0.999999 { decay } else { 0.999999 };
        let count = if frames != 0 { length / frames + 2 } else { 2 };
        let c = (length as f32 - 1.0) * 0.5;
        let k = -6.907_755_4 / (c * c);
        let mut window: Vec<f32> = (0..length)
            .map(|i| {
                let d = i as f32 - c;
                (d * d * k).exp()
            })
            .collect();
        let sum = window.iter().fold(0f32, |a, v| a + v);
        let scale = 1.0 / sum;
        if scale != 1.0 {
            for v in &mut window {
                *v *= scale;
            }
        }
        let taps = (0..count * frames)
            .map(|j| {
                let end = j.min(length);
                let start = j.saturating_sub(frames).min(end);
                window[start..end].iter().fold(0f32, |a, v| a + v)
            })
            .collect();
        Kernel { taps, count, frames, decay }
    }
}

/// The smoother with its kernel's history and output buffers.
#[derive(Debug, Clone)]
pub struct Smoother {
    kernel: Kernel,
    /// The last `count` targets, newest first.
    history: Vec<f32>,
    /// The block's output.
    out: Vec<f32>,
    target: f32,
    /// The peak hold after the last sample.
    held: f32,
    phase: Phase,
}

/// What the next step has to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The history may differ from the target: the FIR runs.
    Moving,
    /// The history holds only the target: the output is filled with it.
    Settled,
    /// The output holds the steady value: only the peak hold runs.
    Steady,
    /// The player's stop: everything goes back to 0 at the next step, which
    /// drops its own target.
    Stopping,
}

impl Smoother {
    pub fn new(kernel: Kernel) -> Smoother {
        Smoother {
            history: vec![0.0; kernel.count],
            out: vec![0.0; kernel.frames],
            kernel,
            target: 0.0,
            held: 0.0,
            phase: Phase::Moving,
        }
    }

    /// The player's stop: everything back to 0 at the next step.
    pub fn reset(&mut self) {
        self.phase = Phase::Stopping;
    }

    /// The first output sample of the last step (the pedal measure's floor).
    pub fn value(&self) -> f32 {
        self.out.first().copied().unwrap_or(0.0)
    }

    /// One block of the kernel's frames toward `target`; a new target
    /// unsettles the history.
    pub fn step(&mut self, target: f32) {
        if self.phase == Phase::Stopping {
            self.phase = Phase::Moving;
            self.target = 0.0;
            self.history.fill(0.0);
            self.held = 0.0;
        } else if target != self.target {
            self.phase = Phase::Moving;
            self.target = target;
        }
        if self.phase == Phase::Moving {
            if self.history.iter().all(|h| *h == self.target) {
                self.phase = Phase::Settled;
            } else {
                self.history.rotate_right(1);
                self.history[0] = self.target;
                self.out.fill(0.0);
                let f = self.kernel.frames;
                for (k, h) in self.history.iter().enumerate() {
                    for (o, t) in self.out.iter_mut().zip(&self.kernel.taps[k * f..(k + 1) * f]) {
                        *o = t.mul_add(*h, *o);
                    }
                }
            }
        }
        if self.phase == Phase::Settled {
            self.out.fill(self.target);
            self.phase = Phase::Steady;
        }
        let mut v = if 1e-5 <= self.held { self.held } else { 0.0 };
        for o in &mut self.out {
            v *= self.kernel.decay;
            if v <= *o {
                v = *o;
            }
            *o = v;
        }
        if v != self.held && self.phase == Phase::Steady {
            self.phase = Phase::Settled;
        }
        self.held = v;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(v: f32) -> u32 {
        v.to_bits()
    }

    /// Reference kernel and decay at 48 kHz (the same on all instruments checked).
    #[test]
    fn kernel_matches_the_trial() {
        assert_eq!(length(48000.0, 0.03), 2880);
        let k = Kernel::new(0.9997639_f32, 2880, 64);
        assert_eq!((k.count, k.taps.len(), bits(k.decay)), (47, 3008, 0x3f7ff087));
        for (i, b) in [(0, 0), (1, 0x358a4941), (64, 0x38bd14d0), (1500, 0x3d868a52), (2943, 0x358a4941), (3006, 0)] {
            assert_eq!(bits(k.taps[i]), b, "tap {i}");
        }
    }

    /// The pedal measure's floor with the pedal down over blocks
    /// 150..2175 (sustain 1, then 0), against reference values.
    #[test]
    fn steps_match_the_trial() {
        let mut s = Smoother::new(Kernel::new(0.9997639_f32, 2880, 64));
        let want = [
            (151, 0x38bd14d0),
            (152, 0x3984306e),
            (173, 0x3f086e40),
            (200, 0x3f800000),
            (2177, 0x3f7fef6f),
            (2200, 0x3f49a92b),
            (2300, 0x3e31fc5d),
            (2403, 0x3d162098),
        ];
        let mut got = Vec::new();
        for b in 0..2405 {
            if b == 2404 {
                s.reset();
            }
            s.step(if (150..2175).contains(&b) { 1.0 } else { 0.0 });
            if let Some(w) = want.iter().find(|w| w.0 == b) {
                got.push((b, bits(s.value()), w.1));
            }
            if b == 2404 {
                assert_eq!(s.value(), 0.0);
            }
        }
        for (b, g, w) in got {
            assert_eq!(g, w, "block {b}");
        }
    }
}
