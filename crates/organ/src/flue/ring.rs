//! The jet's delay lines: rings of past mouth velocities, read a
//! fractional number of samples back.

/// A ring of samples; `newest` is the index of the last one written.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Ring {
    pub samples: Vec<f32>,
    pub newest: u64,
}

impl Ring {
    /// Writes one sample after the newest, wrapping at the end.
    #[inline]
    pub fn push(&mut self, value: f32) {
        let mut i = self.newest + 1;
        if i == self.samples.len() as u64 {
            i = 0;
        }
        self.newest = i;
        self.samples[i as usize] = value;
    }

    /// The value `delay` samples before the newest, linear between the two
    /// samples around it: fma(f, older, (1 − f)·newer), with ⌊delay⌋ taken
    /// by rounding down (the original's `fcvtmu`).
    #[inline]
    pub fn read(&self, delay: f32) -> f32 {
        let len = self.samples.len() as u64;
        let whole = delay.floor() as u32;
        let frac = delay - whole as f32;
        let back = |k: u64| {
            let i = self.newest;
            let at = if i < k { i.wrapping_sub(k).wrapping_add(len) } else { i - k };
            self.samples[at as usize]
        };
        let older = back(whole as u64 + 1);
        let newer = back(whole as u64);
        frac.mul_add(older, (1.0 - frac) * newer)
    }
}
