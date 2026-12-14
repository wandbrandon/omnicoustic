//! A bank of slowly rotating phasors, summed with weights: the reed's
//! slow turbulence and the closure grains' gain drift.

use dsp::rng::Xorshift128;

/// Oscillator k is a phasor `real[k] + i·imaginary[k]` rotated each step by
/// `cos[k] + i·sin[k]`; the bank's value is Σ weights·imaginary.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OscillatorBank {
    /// The generator [`Self::draw_phases`] draws from.
    pub generator: Xorshift128,
    pub weights: Vec<f32>,
    pub cos: Vec<f32>,
    pub sin: Vec<f32>,
    pub real: Vec<f32>,
    pub imaginary: Vec<f32>,
}

impl OscillatorBank {
    /// Σ weights·imaginary, in order. The first 4·⌊n/4⌋ products are
    /// rounded before they are added (the original multiplies four lanes
    /// at once and adds them one by one); the rest are fused.
    pub fn weighted_sum(&self) -> f32 {
        let n = self.cos.len();
        let split = if n >= 4 { n - n % 4 } else { 0 };
        let mut sum = 0.0f32;
        for k in 0..split {
            sum += self.weights[k] * self.imaginary[k];
        }
        for k in split..n {
            sum = self.weights[k].mul_add(self.imaginary[k], sum);
        }
        sum
    }

    /// One rotation of every phasor, each from its old real and imaginary
    /// parts, fused.
    pub fn rotate(&mut self) {
        for k in 0..self.cos.len() {
            let (re, im) = (self.real[k], self.imaginary[k]);
            self.real[k] = self.cos[k].mul_add(re, -(self.sin[k] * im));
            self.imaginary[k] = self.cos[k].mul_add(im, re * self.sin[k]);
        }
    }

    /// New random phases: one draw per oscillator, φ = (w/2³²)·2π in
    /// double, rounded to float.
    pub fn draw_phases(&mut self) {
        let n = self.cos.len();
        self.real.resize(n, 0.0);
        self.imaginary.resize(n, 0.0);
        for k in 0..n {
            let draw = self.generator.draw();
            let phase = ((draw as f64 * (1.0 / 4_294_967_296.0)) * std::f64::consts::TAU) as f32;
            let (s, c) = phase.sin_cos();
            self.real[k] = c;
            self.imaginary[k] = s;
        }
    }
}
