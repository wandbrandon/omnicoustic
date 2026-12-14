//! A second-order direct-form section.
//!
//! The update is `y[n] = b₀ x[n] + b₁ x[n−1] + b₂ x[n−2] − a₁ y[n−1] − a₂ y[n−2]`, with the
//! multiply-adds fused.
use crate::design::eq::Section;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Biquad {
    pub b: [f32; 3],
    pub a: [f32; 2],
    /// x[n−1], x[n−2], y[n−1], y[n−2].
    pub state: [f32; 4],
}

impl Biquad {
    /// The section that passes its input unchanged.
    pub const PASS: Self = Self { b: [1.0, 0.0, 0.0], a: [0.0, 0.0], state: [0.0; 4] };

    /// A section from coefficients designed in double (`a` is a₁, a₂), with its state cleared.
    pub fn new(b: [f64; 3], a: [f64; 2]) -> Self {
        Self { b: b.map(|v| v as f32), a: a.map(|v| v as f32), state: [0.0; 4] }
    }

    /// A designed equalizer band, with its state cleared.
    pub fn from_section(s: Section) -> Self {
        let g = s.gain;
        Self { b: [g, g * s.b1, g * s.b2], a: [s.a1, s.a2], state: [0.0; 4] }
    }

    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        let [b0, b1, b2] = self.b;
        let [a1, a2] = self.a;
        let [x1, x2, y1, y2] = self.state;
        let y = (-a2).mul_add(y2, (-a1).mul_add(y1, b2.mul_add(x2, b1.mul_add(x1, b0 * x))));
        self.state = [x, x1, y, y1];
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pass_returns_its_input() {
        let mut f = Biquad::PASS;
        for x in [0.5, -1.0, 0.25, 0.0] {
            assert_eq!(f.tick(x), x);
        }
    }

    #[test]
    fn a_low_pass_has_unity_dc_gain() {
        let (b, a) = crate::design::butterworth::lowpass(0.1);
        let mut f = Biquad::new(b, a);
        let mut y = 0.0;
        for _ in 0..2000 {
            y = f.tick(1.0);
        }
        assert!((y - 1.0).abs() < 1e-4, "{y}");
    }
}
