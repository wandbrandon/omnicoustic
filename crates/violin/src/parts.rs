//! The small parts the instrument is built from: one-pole filters with a
//! pole at `e^(−2πf/fs)`, second-order sections worked in double, a rate
//! limiter and an interpolated delay.

use dsp::design::cookbook::{self, Shape};
use dsp::rng::Xorshift128;
use dsp::signal::one_pole::OnePole;
use dsp::signal::ring::Ring;
use std::f64::consts::TAU;

/// The pole `c = e^(−2πf/fs)` of a one-pole filter with corner `f`, the
/// corner held inside `[0.1 Hz, 0.499·fs]`.
#[must_use]
pub fn pole(f: f64, rate: f64) -> f32 {
    let f = f.clamp(0.1, 0.499 * rate);
    (-TAU * f / rate).exp() as f32
}

/// Low-pass `y[n] = (1 − c)·x[n] + c·y[n − 1]`.
#[must_use]
pub fn lowpass(f: f64, rate: f64) -> OnePole {
    let c = pole(f, rate);
    OnePole { b_x: 1.0 - c, b_x1: 0.0, a1: -c, ..OnePole::default() }
}

/// High-pass `y[n] = x[n] − x[n − 1] + c·y[n − 1]`.
#[must_use]
pub fn highpass(f: f64, rate: f64) -> OnePole {
    let c = pole(f, rate);
    OnePole { b_x: 1.0, b_x1: -1.0, a1: -c, ..OnePole::default() }
}

/// Moves a low-pass's corner, keeping its state.
pub fn retune_lowpass(filter: &mut OnePole, f: f64, rate: f64) {
    let c = pole(f, rate);
    filter.b_x = 1.0 - c;
    filter.a1 = -c;
}

/// Moves a high-pass's corner, keeping its state.
pub fn retune_highpass(filter: &mut OnePole, f: f64, rate: f64) {
    filter.a1 = -pole(f, rate);
}

/// A value that follows its target at a limited speed: at most `rise` per
/// second upwards and `fall` per second downwards. `f64::INFINITY` leaves a
/// direction unlimited.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slew {
    pub value: f64,
    /// The largest step up and down in one sample.
    up: f64,
    down: f64,
    rate: f64,
}

impl Slew {
    /// A limiter at `value`, called `rate` times a second.
    #[must_use]
    pub fn new(value: f64, rise: f64, fall: f64, rate: f64) -> Self {
        Slew { value, up: rise / rate, down: fall / rate, rate }
    }

    /// Sets the fastest rise, per second.
    pub fn set_rise(&mut self, rise: f64) {
        self.up = rise / self.rate;
    }

    /// Sets the fastest fall, per second.
    pub fn set_fall(&mut self, fall: f64) {
        self.down = fall / self.rate;
    }

    /// One sample towards `target`.
    #[inline]
    pub fn next(&mut self, target: f64) -> f64 {
        self.value += (target - self.value).clamp(-self.down, self.up);
        self.value
    }
}

/// A second-order section worked in double, so corners far below the rate
/// (1.5 Hz at 7350 Hz) keep their poles, which sit closer to 1 than single
/// precision tells apart:
/// `y[n] = b₀x[n] + b₁x[n − 1] + b₂x[n − 2] − a₁y[n − 1] − a₂y[n − 2]`,
/// with the coefficients of [`dsp::design::cookbook`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}

impl Biquad {
    /// The section of `shape` at `f` Hz with quality `q`, at rest.
    #[must_use]
    pub fn new(shape: Shape, f: f64, q: f64, rate: f64) -> Self {
        let mut filter = Biquad { b: [0.0; 3], a: [0.0; 2], x: [0.0; 2], y: [0.0; 2] };
        filter.retune(shape, f, q, rate);
        filter
    }

    /// Redesigns the section, keeping its state. The corner is held inside
    /// `[0.1 Hz, 0.499999·rate]`.
    pub fn retune(&mut self, shape: Shape, f: f64, q: f64, rate: f64) {
        let f = f.clamp(0.1, 0.499_999 * rate);
        (self.b, self.a) = cookbook::design(shape, TAU * f / rate, q);
    }

    /// Puts the filter at rest on the value `v`, as if its input had
    /// always been `v` and its output too.
    pub fn settle(&mut self, v: f64) {
        self.x = [v; 2];
        self.y = [v; 2];
    }

    /// One sample through the section.
    #[inline]
    pub fn tick(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }

    /// [`Self::tick`] on a single-precision signal.
    #[inline]
    pub fn pass(&mut self, x: f32) -> f32 {
        self.tick(f64::from(x)) as f32
    }
}

/// How a delay reads between its samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpolation {
    Linear,
    /// The Catmull-Rom cubic through the four nearest samples.
    Cubic,
}

/// A delay of a fractional number of samples: `y[n] = x[n − d]`.
#[derive(Clone, Debug)]
pub struct Delay {
    line: Ring<f32>,
    longest: f64,
    pub length: f64,
    interpolation: Interpolation,
}

impl Delay {
    /// A delay that can grow to `longest` samples.
    #[must_use]
    pub fn new(longest: usize, interpolation: Interpolation) -> Self {
        Delay { line: Ring::new(longest + 4), longest: longest as f64, length: 3.0, interpolation }
    }

    /// Sets how the delay reads between its samples.
    pub fn set_interpolation(&mut self, interpolation: Interpolation) {
        self.interpolation = interpolation;
    }

    /// Sets the delay, held inside `[2, longest]` samples.
    pub fn set_length(&mut self, samples: f64) {
        self.length = samples.clamp(2.0, self.longest);
    }

    /// Reads `x[n − d]`, then takes `x[n]` in.
    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        let y = self.read();
        self.write(x);
        y
    }

    /// `x[n − d]`, before `x[n]` is written.
    #[inline]
    #[must_use]
    pub fn read(&self) -> f32 {
        // The newest sample in the ring is x[n − 1].
        let back = self.length - 1.0;
        let whole = back.floor();
        let t = (back - whole) as f32;
        let i = whole as usize;
        match self.interpolation {
            Interpolation::Linear => {
                let (near, far) = (self.line.past(i), self.line.past(i + 1));
                near + (far - near) * t
            }
            Interpolation::Cubic => {
                let p0 = self.line.past(i.saturating_sub(1));
                let (p1, p2, p3) = (self.line.past(i), self.line.past(i + 1), self.line.past(i + 2));
                // Catmull-Rom: the cubic through p1 (t = 0) and p2 (t = 1)
                // with the slopes (p2 − p0)/2 and (p3 − p1)/2 there.
                let a = 0.5 * (3.0 * (p1 - p2) + p3 - p0);
                let b = p0 - 2.5 * p1 + 2.0 * p2 - 0.5 * p3;
                let c = 0.5 * (p2 - p0);
                ((a * t + b) * t + c) * t + p1
            }
        }
    }

    /// Takes `x[n]` in.
    #[inline]
    pub fn write(&mut self, x: f32) {
        self.line.push(x);
    }
}

/// Uniform noise in `[−1, 1]`.
#[inline]
pub fn noise(random: &mut Xorshift128) -> f32 {
    2.0 * random.centred()
}
