//! First-order IIR sections.
//!
//! The update is `y[n] = b_x x[n] + b_x1 x[n−1] − a1 y[n−1]`, with the
//! multiply-adds fused.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OnePole {
    pub b_x1: f32,
    pub b_x: f32,
    pub a1: f32,
    pub y1: f32,
    pub x1: f32,
}

impl OnePole {
    /// Bilinear one-pole low-pass. `normalized` is the cutoff over Nyquist,
    /// clamped to 0..=0.95. With t = tan(x·π/2) and a = (t − 1)/(t + 1) (in
    /// double precision), both numerator coefficients are (a + 1)/2. The
    /// state starts cleared.
    pub fn lowpass(normalized: f64) -> Self {
        let x = if normalized <= 0.95 { normalized } else { 0.95 };
        let x = if x < 0.0 { 0.0 } else { x };
        let t = (x * std::f64::consts::FRAC_PI_2).tan();
        let a = (t - 1.0) / (t + 1.0);
        let b1 = (a + 1.0) * 0.5;
        let b0 = (a + 1.0) * 0.5;
        Self { b_x: b1 as f32, b_x1: b0 as f32, a1: a as f32, ..Default::default() }
    }

    /// First-order Butterworth high-pass: prewarp t = tan(f·π/2),
    /// b = ±1/(1 + t), a1 = (t − 1)/(t + 1), unity gain at Nyquist. The
    /// state is left as it is.
    pub fn highpass(normalized: f64) -> Self {
        let t = (normalized * std::f64::consts::PI * 0.5).tan();
        let a1 = (t - 1.0) / (t + 1.0);
        let g = 1.0 / (1.0 + t);
        Self { b_x: g as f32, b_x1: (-g) as f32, a1: a1 as f32, ..Default::default() }
    }

    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        let x1 = self.x1;
        self.x1 = x;
        let y = (-self.a1).mul_add(self.y1, x.mul_add(self.b_x, x1 * self.b_x1));
        self.y1 = y;
        y
    }

    pub fn clear(&mut self) {
        self.y1 = 0.0;
        self.x1 = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowpass_has_unity_dc_gain() {
        let mut f = OnePole::lowpass(0.1);
        let mut y = 0.0;
        for _ in 0..2000 {
            y = f.tick(1.0);
        }
        assert!((y - 1.0).abs() < 1e-4, "{y}");
    }

    #[test]
    fn highpass_blocks_dc() {
        let mut f = OnePole::highpass(2.0 * 50.0 / 48000.0);
        let mut y = 1.0;
        for _ in 0..48000 {
            y = f.tick(1.0);
        }
        assert!(y.abs() < 1e-3, "{y}");
    }
}
