//! The C library's `rand()` as the original calls it: the minimal standard
//! generator x ← 16807·x mod (2³¹ − 1), from seed 1, never reseeded
//! (research/organ/notes/runtime.md: every one of the 9454 draws of a
//! trial run matches it at its call index).
//!
//! The trial configures the organ twice before the first block and draws
//! the whole sequence on each pass; the second pass is the one that plays.
//! A pass draws, in this order: 4 for the tremulants, the pipes' draws in
//! configure order, 2 for the noise manager and one per noise voice.

/// 2³¹ − 1.
const MODULUS: u64 = 0x7fff_ffff;
const MULTIPLIER: u64 = 16807;

/// The `rand()` sequence, by position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CRand {
    state: u32,
}

impl Default for CRand {
    fn default() -> Self {
        CRand { state: 1 }
    }
}

impl CRand {
    /// The sequence after `draws` calls from the start.
    pub fn after(draws: u64) -> Self {
        // 16807^draws mod (2³¹ − 1), by squaring.
        let (mut factor, mut base, mut n) = (1u64, MULTIPLIER, draws);
        while n != 0 {
            if n & 1 != 0 {
                factor = factor * base % MODULUS;
            }
            base = base * base % MODULUS;
            n >>= 1;
        }
        CRand { state: factor as u32 }
    }

    /// The generator's state: the last value drawn (1 at the start).
    pub fn state(&self) -> u32 {
        self.state
    }

    /// The next value, 1 ..= 2³¹ − 2.
    pub fn draw(&mut self) -> u32 {
        self.state = (u64::from(self.state) * MULTIPLIER % MODULUS) as u32;
        self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_draws_the_trial_recorded() {
        // runtime.md: draws #6364 and #6365 (0-based) of a run.
        let mut r = CRand::after(6364);
        assert_eq!(r.draw(), 2_093_942_757);
        assert_eq!(r.draw(), 2_081_393_510);
        let mut first = CRand::default();
        assert_eq!(first.draw(), 16807);
        assert_eq!(first.draw(), 282_475_249);
    }
}
