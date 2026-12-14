//! A circular buffer: the most recent values of a signal, addressed by how
//! many samples back they lie, `x[n − d]`.
//!
//! Its size is a power of two, so positions modulo the size are a mask;
//! this is the one place that happens.

#[derive(Debug, Clone)]
pub struct Ring<T> {
    data: Vec<T>,
    /// Size − 1.
    mask: usize,
    /// The position of the current sample, `x[n]`.
    now: usize,
}

impl<T: Copy + Default> Ring<T> {
    /// A ring able to look back at least `longest` samples.
    pub fn new(longest: usize) -> Self {
        let size = (longest + 1).next_power_of_two();
        Ring { data: vec![T::default(); size], mask: size - 1, now: 0 }
    }

    /// The furthest back it can look.
    pub fn longest(&self) -> usize {
        self.mask
    }

    /// Fills the history with zeros.
    pub fn clear(&mut self) {
        self.data.fill(T::default());
    }

    fn index(&self, back: usize) -> usize {
        debug_assert!(back <= self.mask, "ring: {back} samples back is past its {} slots", self.mask + 1);
        self.now.wrapping_sub(back) & self.mask
    }

    /// `x[n − back]`.
    #[inline]
    pub fn past(&self, back: usize) -> T {
        self.data[self.index(back)]
    }

    /// `x[n − back]`, to change in place.
    #[inline]
    pub fn past_mut(&mut self, back: usize) -> &mut T {
        let i = self.index(back);
        &mut self.data[i]
    }

    /// Sets the current sample `x[n]`.
    #[inline]
    pub fn set(&mut self, x: T) {
        let i = self.now;
        self.data[i] = x;
    }

    /// Moves on one sample: the current sample becomes `x[n − 1]`.
    #[inline]
    pub fn advance(&mut self) {
        self.now = (self.now + 1) & self.mask;
    }

    /// Moves on one sample and sets the new current sample: `x` becomes
    /// `x[n]`, the previous one `x[n − 1]`.
    #[inline]
    pub fn push(&mut self, x: T) {
        self.advance();
        self.set(x);
    }

    /// Moves on `n` samples.
    pub fn advance_by(&mut self, n: usize) {
        self.now = (self.now + n) & self.mask;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_back_by_samples() {
        let mut r = Ring::<f32>::new(5);
        for x in 1..=20 {
            r.set(x as f32);
            r.advance();
        }
        // The last written is 20, one sample back from now.
        assert_eq!(r.past(1), 20.0);
        assert_eq!(r.past(5), 16.0);
        *r.past_mut(2) = -1.0;
        assert_eq!(r.past(2), -1.0);
    }
}
