//! The polyphase resampler on a running signal: samples go in one at a
//! time and come out at the other rate as they are due.
//!
//! With the ratio L/M and the table of [`Resampler`] (phase p holds taps
//! p, p + L, …), output j sits at step t = j·M of the input interpolated
//! by L: it is `Σₖ h[p + k·L] · x[i − k]` with `i = ⌊t/L⌋` and
//! `p = t − i·L`. Each input sample moves the steps on by L, and every
//! step t that falls inside it gives one output. The output lags the
//! input by half the filter, `q` input samples at quality `q` when the
//! rate goes up.
use super::polyphase::Resampler;

/// One channel's running resampler.
#[derive(Clone, Debug)]
pub struct Stream {
    design: Resampler,
    /// Taps per phase.
    per: usize,
    /// The last `per` inputs, kept twice over so they lie in one stretch.
    history: Vec<f32>,
    /// Where the next input goes in the first half.
    at: usize,
    /// The step of the next output, counted from the newest input.
    step: usize,
}

impl Stream {
    /// A resampler from `from` Hz to `to` Hz at `quality` (the filter
    /// spans `quality` periods of the lower rate either side).
    #[must_use]
    pub fn new(from: u32, to: u32, quality: usize) -> Self {
        let design = Resampler::new(to as f32 / from as f32, quality);
        let (up, _) = design.ratio();
        let per = (design.table().len() / up).max(1);
        Stream { design, per, history: vec![0.0; 2 * per], at: 0, step: 0 }
    }

    /// Takes `x` and gives each output that is due to `out`: none, one or
    /// several, L/M of them on average.
    #[inline]
    pub fn push(&mut self, x: f32, mut out: impl FnMut(f32)) {
        let (up, down) = self.design.ratio();
        if up == down {
            out(x);
            return;
        }
        self.history[self.at] = x;
        self.history[self.at + self.per] = x;
        self.at = (self.at + 1) % self.per;
        // Oldest first, the newest last.
        let recent = &self.history[self.at..self.at + self.per];
        while self.step < up {
            let taps = &self.design.table()[self.step * self.per..][..self.per];
            out(taps.iter().zip(recent.iter().rev()).map(|(h, x)| h * x).sum());
            self.step += down;
        }
        self.step -= up;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn run(from: u32, to: u32, input: &[f32]) -> Vec<f32> {
        let mut stream = Stream::new(from, to, 10);
        let mut out = Vec::new();
        for &x in input {
            stream.push(x, |y| out.push(y));
        }
        out
    }

    #[test]
    fn the_same_rate_passes_through() {
        let input: Vec<f32> = (0..64).map(|n| n as f32).collect();
        assert_eq!(run(44_100, 44_100, &input), input);
    }

    #[test]
    fn a_sine_keeps_its_pitch_and_level_at_the_other_rate() {
        for (from, to) in [(44_100, 48_000), (44_100, 96_000), (44_100, 88_200), (48_000, 44_100)] {
            let input: Vec<f32> = (0..from).map(|n| (TAU * 1000.0 * n as f32 / from as f32).sin()).collect();
            let out = run(from, to, &input);
            assert!((out.len() as i64 - i64::from(to)).abs() <= 1, "{from} to {to}: {} samples", out.len());
            // Past the filter's start, against a sine of the same pitch at
            // the new rate, shifted by the filter's delay.
            let settled = &out[to as usize / 2..];
            let power: f32 = settled.iter().map(|y| y * y).sum::<f32>() / settled.len() as f32;
            assert!((power - 0.5).abs() < 0.005, "{from} to {to}: power {power}");
            let crossings = settled.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
            assert!((crossings as i32 - 500).abs() <= 1, "{from} to {to}: {crossings} cycles in half a second");
        }
    }
}
