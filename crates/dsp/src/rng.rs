//! Marsaglia's xorshift128, the engine's one random generator, and its
//! seeding by the linear congruential generator s ↦ 0x41c64e6d·s + 0x3039
//! (mod 2³²).
//!
//! Each step on the state (x, y, z, w):
//!
//! ```text
//! t  = x ⊕ (x ≪ 11)
//! w′ = w ⊕ (w ≫ 19) ⊕ t ⊕ (t ≫ 8)
//! (x, y, z, w) ← (y, z, w, w′), and w′ is the draw.
//! ```
//!
//! Draws are 32-bit words. [`unit()`] turns a word into a fraction of 2³², and
//! [`Xorshift128::fraction`], [`Xorshift128::centred`] and
//! [`Xorshift128::centred_f64`] draw one in a single call; a caller that needs
//! something else uses the word itself.

/// The generator's state (x, y, z, w); the default is the all-zero state,
/// which a seed or a stored state must replace before drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Xorshift128(pub [u32; 4]);

impl Xorshift128 {
    /// The state seeded from one word: the seed and its next three images
    /// under the congruential generator.
    pub fn seeded(seed: u32) -> Self {
        Xorshift128(lcg_state(seed))
    }

    /// One step; returns the new w.
    #[inline]
    pub fn draw(&mut self) -> u32 {
        Self::step(&mut self.0)
    }

    /// One draw as a fraction of 2³²: [`unit()`] of the next word.
    #[inline]
    pub fn fraction(&mut self) -> f32 {
        unit(self.draw())
    }

    /// One draw as a fraction of 2³² minus ½, in [−½, ½] (single precision).
    #[inline]
    pub fn centred(&mut self) -> f32 {
        self.fraction() - 0.5
    }

    /// [`Xorshift128::fraction`] taken to double, minus ½ (the fraction itself is rounded in
    /// single precision first).
    #[inline]
    pub fn centred_f64(&mut self) -> f64 {
        self.fraction() as f64 - 0.5
    }

    /// One step on a bare state (x, y, z, w); returns the new w.
    #[inline]
    pub fn step(state: &mut [u32; 4]) -> u32 {
        let [x, y, z, w] = *state;
        let t = x ^ (x << 11);
        let next = w ^ (w >> 19) ^ t ^ (t >> 8);
        *state = [y, z, w, next];
        next
    }
}

/// A word as a fraction of 2³²: `word · 2⁻³²`, one rounding to single precision (a word within
/// 2⁻²⁵ of 2³² rounds up to exactly 1). Dividing by 2³² gives the same bits.
#[inline]
pub fn unit(word: u32) -> f32 {
    word as f32 * (1.0 / 4_294_967_296.0)
}

/// s ↦ 0x41c64e6d·s + 0x3039 (mod 2³²): 1103515245·s + 12345.
#[inline]
pub fn lcg(s: u32) -> u32 {
    s.wrapping_mul(0x41c6_4e6d).wrapping_add(0x3039)
}

/// (s, lcg(s), lcg²(s), lcg³(s)).
pub fn lcg_state(seed: u32) -> [u32; 4] {
    let s1 = lcg(seed);
    let s2 = lcg(s1);
    [seed, s1, s2, lcg(s2)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_recurrence() {
        let mut r = Xorshift128::seeded(1);
        let (x, y) = (1u32, 1103515245u32.wrapping_add(12345));
        let z = lcg(y);
        let w = lcg(z);
        assert_eq!(r.0, [x, y, z, w]);
        let t = x ^ (x << 11);
        assert_eq!(r.draw(), w ^ (w >> 19) ^ t ^ (t >> 8));
        assert_eq!(r.0, [y, z, w, w ^ (w >> 19) ^ t ^ (t >> 8)]);
    }

    #[test]
    fn unit_is_the_word_over_two_to_the_32() {
        for w in [0, 1, 0x8000_0000, 0xdead_beef, u32::MAX] {
            assert_eq!(unit(w).to_bits(), (w as f32 / 4_294_967_296.0).to_bits());
            assert_eq!(unit(w).to_bits(), (w as f32 * 2.328_306_4e-10).to_bits());
        }
        let mut r = Xorshift128::seeded(7);
        let mut copy = r;
        assert_eq!(r.centred(), unit(copy.draw()) - 0.5);
    }

    #[test]
    fn the_shifted_form_is_the_same_step() {
        // w ⊕ ((w ≫ 11 ⊕ t) ≫ 8) ⊕ t, as some sites write it.
        let mut s = lcg_state(0x2983);
        for _ in 0..1000 {
            let [x, _, _, w] = s;
            let t = (x << 11) ^ x;
            let other = w ^ (((w >> 11) ^ t) >> 8) ^ t;
            assert_eq!(Xorshift128::step(&mut s), other);
        }
    }
}
