//! The engine's two parameter ramps, each a `{value, target, step, count}`
//! record of four words. Every user (effects, NFX, plane delay, string
//! events) shares these.
//!
//! * [`Linear`]: a constant increment per sample.
//! * [`Exp`]: a constant factor per sample, stepped by [`Exp::next`] or,
//!   in the plane delay, [`Exp::advance`].

/// Linear ramp toward a target in whole steps.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Linear {
    pub value: f32,
    pub target: f32,
    pub step: f32,
    pub count: u32,
}

impl Linear {
    pub const fn new(value: f32) -> Self {
        Self { value, target: value, step: 0.0, count: 0 }
    }

    /// `steps` is truncated to an integer; fewer than one step is at once.
    pub fn set(&mut self, target: f32, steps: f32) {
        self.target = target;
        let n = (steps as i32).max(0) as u32;
        self.count = n;
        if n != 0 && (target - self.value).abs() >= 1e-6 {
            self.step = (target - self.value) / n as f32;
        } else {
            self.value = target;
            self.step = 0.0;
            self.count = 0;
        }
    }

    /// The trial's `set`: `frames` is converted unsigned (negative and NaN
    /// give 0, large values saturate), and the value is already at the
    /// target when within 1e-6 compared in double, which a NaN distance is
    /// not.
    pub fn set_frames(&mut self, target: f32, frames: f32) {
        self.target = target;
        let n = frames as u32;
        self.count = n;
        if n != 0 && !((((target - self.value).abs()) as f64) < 1e-6) {
            self.step = (target - self.value) / n as f32;
        } else {
            self.value = target;
            self.step = 0.0;
            self.count = 0;
        }
    }

    /// One step; returns the value before it. A ramp that ends
    /// 0.01 or more from its target restarts over 64 steps.
    #[inline]
    pub fn next(&mut self) -> f32 {
        let old = self.value;
        if self.count == 0 {
            return old;
        }
        let v = old + self.step;
        self.value = v;
        self.count -= 1;
        if self.count == 0 {
            if (((v - self.target).abs()) as f64) < 0.01 {
                self.value = self.target;
                return old;
            }
            self.count = 64;
            if (((self.target - v).abs()) as f64) < 1e-6 {
                self.value = self.target;
                self.step = 0.0;
                self.count = 0;
                return old;
            }
            self.step = (self.target - v) * 0.015625;
        }
        old
    }

    /// Jumps to the target (the reset paths write value = target, count = 0).
    pub fn snap(&mut self) {
        self.value = self.target;
        self.count = 0;
    }

    pub fn is_ramping(&self) -> bool {
        self.count != 0
    }
}

/// Exponential ramp: the value moves by a constant factor `step` per sample.
/// `default()` is the zeroed record; [`Exp::new`] an idle ramp at a value.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Exp {
    pub value: f32,
    pub target: f32,
    pub step: f32,
    pub count: u32,
}

impl Exp {
    pub const fn new(value: f32) -> Self {
        Self { value, target: value, step: 1.0, count: 0 }
    }

    /// Towards `target` over `samples` by a constant factor
    /// (ln of the ratio over the length, clamped to ±20, through expf);
    /// at once when the length is under one sample or the value is within 1e-6. A target
    /// across zero from the value is reached at once too. Non-finite
    /// values and |target| ≥ 1e20 fail the trial's assertion; here they
    /// leave the ramp unchanged.
    pub fn set(&mut self, target: f32, samples: f32) {
        let cur = self.value;
        let samples = if !(target * cur < 0.0) || samples == 0.0 { samples } else { 0.0 };
        if !(target.is_finite() && cur.is_finite() && target.abs() < 1e20) {
            return;
        }
        self.target = target;
        self.count = samples as u32;
        if self.count == 0 || (((target - cur).abs()) as f64) < 1e-6 {
            self.value = target;
            self.step = 1.0;
            self.count = 0;
            return;
        }
        let (from, to) = if 0.0 < target || (target == 0.0 && 0.0 <= cur) {
            (if 1e-6 <= cur { cur } else { 1e-6 }, if 1e-6 <= target { target } else { 1e-6 })
        } else {
            (if cur <= -1e-6 { cur } else { -1e-6 }, if target <= -1e-6 { target } else { -1e-6 })
        };
        let rate = (to / from).ln() / samples;
        let rate = if rate <= 20.0 { rate } else { 20.0 };
        let rate = if -20.0 <= rate { rate } else { -20.0 };
        self.step = rate.exp();
    }

    /// One step; returns the value before it. On the last
    /// step the value snaps to the target when within 0.01 % of it either
    /// way (compared in double), else the ramp restarts over four samples.
    #[inline]
    pub fn next(&mut self) -> f32 {
        let old = self.value;
        if self.count == 0 {
            return old;
        }
        let v = if old == 0.0 { if 0.0 < self.target { 1e-6 } else { -1e-6 } } else { old };
        let v = v * self.step;
        self.value = v;
        self.count -= 1;
        if self.count == 0 {
            let (v, t) = (v as f64, self.target as f64);
            let k = 0.9999_f64;
            if v * k <= t && t * k <= v {
                self.value = self.target;
            } else {
                let t = self.target;
                self.set(t, 4.0);
            }
        }
        old
    }

    /// The plane delay's step: as [`Exp::next`] without the
    /// return value, a zero value leaving towards +1e-6 unless the target
    /// is ≤ 0. The band test is the same; a NaN in the second comparison
    /// snaps.
    pub fn advance(&mut self) {
        if self.count == 0 {
            return;
        }
        let v = if self.value == 0.0 { if self.target <= 0.0 { -1e-6 } else { 1e-6 } } else { self.value };
        let v = self.step * v;
        self.value = v;
        self.count -= 1;
        if self.count == 0 {
            let (v, t) = (v as f64, self.target as f64);
            let k = 0.9999_f64;
            if v * k <= t && !(t * k > v) {
                self.value = self.target;
            } else {
                self.set(self.target, 4.0);
            }
        }
    }

    pub fn snap(&mut self) {
        self.value = self.target;
        self.count = 0;
    }

    pub fn is_ramping(&self) -> bool {
        self.count != 0
    }
}

#[cfg(test)]
mod tests {}
