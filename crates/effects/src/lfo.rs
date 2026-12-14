//! A cycle shaped from square (shape 0) through sine (1) to
//! triangle (2), skewed, between `lo` and `hi`. Shared by the tremolo
//! effect and the voice NFX (`engine::nfx`).

/// Parameters `[flat, round, skew, lo, hi, phase]`.
pub type Params = [f32; 6];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lfo {
    pub(crate) p: Params,
    /// Applied at the next wrap of the cycle, or at the first value.
    pub(crate) pending: Params,
    pub(crate) c0: f32,
    pub(crate) d: f32,
    pub(crate) inv: f32,
    pub(crate) k: f32,
    pub(crate) lo: f32,
    pub(crate) hi: f32,
    pub(crate) pivot: f32,
    pub(crate) left: f32,
    pub(crate) right: f32,
    pub(crate) offset: f32,
    pub(crate) cycles: u32,
    pub(crate) last: f32,
    /// Set until the first value.
    pub(crate) force: bool,
}

/// Both parameter sets `[0, 0, 0, 0, 1, 0]`, the rest zero, forced.
impl Default for Lfo {
    fn default() -> Self {
        const P: Params = [0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        Self {
            p: P,
            pending: P,
            c0: 0.0,
            d: 0.0,
            inv: 0.0,
            k: 0.0,
            lo: 0.0,
            hi: 0.0,
            pivot: 0.0,
            left: 0.0,
            right: 0.0,
            offset: 0.0,
            cycles: 0,
            last: 0.0,
            force: true,
        }
    }
}

impl Lfo {
    /// An LFO set up for `q` with its range applied at once.
    pub fn new(q: Params) -> Self {
        let mut l = Self { pending: q, ..Self::default() };
        l.configure(q);
        l.lo = l.p[3];
        l.hi = l.p[4];
        l
    }

    /// The parameters for the next cycle: at once before the first value,
    /// else at the next wrap.
    pub fn retarget(&mut self, q: Params) {
        if self.force {
            *self = Self::new(q);
        } else {
            self.pending = q;
        }
    }

    /// The derived shape from `q`, then `p = q`. `d` and `k` are computed in
    /// double, the phase wraps by floor.
    pub fn configure(&mut self, q: Params) {
        const HALF_PI: f64 = std::f64::consts::FRAC_PI_2;
        if q[0] != self.p[0] || q[1] != self.p[1] || self.force {
            let mut a = q[0].min(1.0);
            if a <= 0.0 {
                a = 0.0;
            }
            let mut b = q[1];
            let lim = (1.0 - a) + -1e-6;
            if lim <= b {
                b = lim;
            }
            if b <= 0.0 {
                b = 0.0;
            }
            let rest = (1.0 - a) - b;
            self.c0 = a * 0.25;
            let mut k = 0.0;
            if rest <= 1e-6 {
                self.d = 0.0;
                self.inv = 0.0;
            } else {
                let d = ((b / rest) as f64 * HALF_PI) as f32;
                self.d = d;
                self.inv = 1.0 / (d + 1.0);
                let mut s = 0.25 - a * 0.25;
                if s <= 1e-6 {
                    s = 1e-6;
                }
                k = ((d as f64 + HALF_PI) / s as f64) as f32;
            }
            self.k = k;
        }
        if q[2] != self.p[2] || q[5] != self.p[5] || self.force {
            let x = q[5] - self.c0;
            let x = x - x.floor();
            let pivot = q[2].mul_add(0.5, 0.5);
            self.pivot = pivot;
            self.left = 0.5 / pivot;
            self.right = 0.5 / (1.0 - pivot);
            let w = if x <= 0.5 {
                let t = pivot * x;
                t + t
            } else {
                let t = (1.0 - pivot) * (x + -0.5);
                pivot + (t + t)
            };
            self.offset = self.c0 + w;
        }
        self.p = q;
    }

    /// The value at phase `x` (cycles). The pending parameters take effect
    /// when the cycle wraps, `hi` with them and `lo` on the next rise
    /// through 0.5; the first value applies all of them at once.
    pub fn value(&mut self, x: f32) -> f32 {
        let y = (x + self.offset) - self.c0;
        let y = y - y.floor();
        let y = if self.pivot <= y { (y - self.pivot).mul_add(self.right, 0.5) } else { y * self.left };
        let mut y = self.c0 + y;
        if 1.0 <= y {
            y += -1.0;
        }
        let prev = self.last;
        self.last = y;
        let wrapped = 0.5 <= prev && y < 0.5;
        let rose = prev <= 0.5 && y > 0.5;
        if self.force || wrapped {
            self.cycles = self.cycles.wrapping_add(1);
            self.configure(self.pending);
            self.hi = self.p[4];
        }
        if self.force || rose {
            self.lo = self.p[3];
        }
        self.force = false;
        let w = if y <= 0.5 { y } else { 1.0 - y };
        if self.c0 < w {
            if 0.5 - self.c0 as f64 <= w as f64 {
                return self.hi;
            }
            let mut t = ((w as f64 + -0.25) * self.k as f64) as f32;
            let d = self.d;
            if d < t {
                t = d + (t - d).sin();
            } else if t < -d {
                t = (d + t).sin() - d;
            }
            return (self.inv.mul_add(t, 1.0) * 0.5).mul_add(self.hi - self.lo, self.lo);
        }
        self.lo
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_between_lo_and_hi() {
        let mut l = Lfo::new([0.3, 0.2, 0.0, 0.1, 0.9, 0.0]);
        for i in 0..1000 {
            let v = l.value(i as f32 / 97.0);
            assert!((0.1 - 1e-6..=0.9 + 1e-6).contains(&v), "{v}");
        }
    }
}
