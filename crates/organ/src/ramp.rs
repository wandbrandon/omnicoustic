//! The S-curve ramp: a gain that moves from `start` to `target` along
//! (1 + tanh(4πu − 2π))/2 as u runs over [0, 1). The pipe's two output
//! gains use it. The linear ramp is `dsp::signal::ramp::Linear`, with
//! the trial's [`Linear::set_frames`](dsp::signal::ramp::Linear::set_frames).

/// One S-curve gain. Its first four words have the linear ramp's layout
/// (value, target, increment, remaining); `increment` is only ever cleared.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SCurveRamp {
    pub value: f32,
    pub target: f32,
    pub increment: f32,
    /// Samples left on the current curve.
    pub remaining: u32,
    pub start: f32,
    /// The last curve value σ(u).
    pub shape: f32,
    /// The curve's length in samples.
    pub length: u32,
}

impl SCurveRamp {
    /// One sample. σ = (1 + tanh(fma(u, 4π, −2π)))/2 in double, with
    /// u = 1 − remaining/length in float; value = fma(target − start, σ,
    /// start). A curve that ends 0.01 or more from its target restarts
    /// from where it is over 64 samples, as the linear ramp does.
    pub fn step(&mut self) {
        let n = self.remaining;
        if n == 0 {
            return;
        }
        let u = 1.0 - n as f32 / self.length as f32;
        let curve = ((u as f64).mul_add(4.0 * std::f64::consts::PI, -2.0 * std::f64::consts::PI)).tanh();
        let shape = ((curve + 1.0) * 0.5) as f32;
        self.shape = shape;
        let value = (self.target - self.start).mul_add(shape, self.start);
        self.value = value;
        self.remaining = n - 1;
        if n - 1 != 0 {
            return;
        }
        if (((value - self.target).abs()) as f64) < 0.01 {
            self.value = self.target;
            return;
        }
        self.remaining = 64;
        self.start = value;
        self.length = 64;
        if (((self.target - value).abs()) as f64) < 1e-6 {
            self.value = self.target;
            self.increment = 0.0;
            self.remaining = 0;
        }
    }
}

/// The pipe's two output gains (channel 0 and channel 1) and the samples
/// left before both settle.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct OutputGains {
    pub gains: [SCurveRamp; 2],
    pub samples_left: i32,
}

impl OutputGains {
    pub fn step(&mut self) {
        let left = self.samples_left.wrapping_sub(1);
        if left < 0 {
            return;
        }
        self.gains[0].step();
        self.gains[1].step();
        self.samples_left = left;
    }
}
