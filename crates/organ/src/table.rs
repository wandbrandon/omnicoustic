//! A piecewise-linear table over one input: the table-driven jet (model 3)
//! looks its delay and its flow gains up by the envelope value.

/// Values and slopes at whole positions; position = scale·x + offset.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LinearTable {
    pub scale: f32,
    pub offset: f32,
    pub values: Vec<f32>,
    /// The slope from each value to the next.
    pub slopes: Vec<f32>,
}

impl LinearTable {
    /// The value at x: the position fma(scale, x, offset) is clamped to
    /// [0, len − 1] (a NaN position passes both clamps, reads entry 0 and
    /// gives NaN), then `value[i] + frac·slope[i]`.
    pub fn eval(&self, x: f32) -> f32 {
        let last = (self.values.len() as u64).wrapping_sub(1) as f32;
        let mut position = self.scale.mul_add(x, self.offset);
        if position < 0.0 {
            position = 0.0;
        }
        if position > last {
            position = last;
        }
        let index = position as u32;
        let frac = position - index as f32;
        let i = index as usize;
        frac.mul_add(self.slopes[i], self.values[i])
    }

    /// Multiplies every value by `factor` and recomputes the slopes (the
    /// last slope is 0). An empty table is left alone; a factor that is not
    /// finite leaves the table alone and returns false (the original
    /// asserts there).
    pub fn scale_values(&mut self, factor: f32) -> bool {
        if self.values.is_empty() {
            return true;
        }
        if !factor.is_finite() {
            return false;
        }
        for v in &mut self.values {
            *v *= factor;
        }
        let n = self.values.len();
        self.slopes.resize(n, 0.0);
        for i in 0..n - 1 {
            self.slopes[i] = self.values[i + 1] - self.values[i];
        }
        self.slopes[n - 1] = 0.0;
        true
    }
}
