//! The voice's mode bank: every mode is a two-pole resonator,
//!
//! ```text
//! x[n+1] = b·x[n] + a·x[n−1] + ea·u[n] + eb·u[n−1]
//! ```
//!
//! where `u` is the drive (zero for a free bank, which only rings out its
//! initial state). The bank's output at sample `n` is the sum over its
//! modes of the older state `x[n−1]`.
//!
//! Modes come in groups of four, one SIMD vector each, aligned on mode
//! index 4k; lanes outside the rendered range count as zero and are never
//! written. Groups run `CHAIN` at a time so their recurrences overlap.
//!
//! Two habits of the trial's kernel shape the sound and are kept: the
//! state always advances in whole steps of four samples (two for a driven
//! bank's last groups), past the end of a block that is not a multiple;
//! and before a free render the last group's state is flushed to zero
//! below [`STATE_FLOOR`].
use dsp::simd::level;
use fearless_simd::{dispatch, f32x4, prelude::*};
use fearless_simd_macros::simd;
use std::ops::Range;

/// Four modes' worth of one quantity, as stored between renders.
pub type Lanes = [f32; LANES];
const LANES: usize = 4;
/// Groups processed together.
const CHAIN: usize = 4;
/// States at or below this magnitude are flushed to zero.
pub const STATE_FLOOR: f32 = 1.0e-18;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BankError {
    /// `old` and `current` differ in length.
    #[error("old and current state differ in length")]
    StateLengths,
    /// The coefficients do not cover the rendered modes.
    #[error("the coefficients do not cover the rendered modes")]
    CoefficientLengths,
    /// The mode range is reversed or past the state.
    #[error("the mode range is reversed or past the state")]
    InvalidRange,
    /// The coefficient layout shift is out of range.
    #[error("the coefficient layout shift is out of range")]
    InvalidShift,
    /// The drive and the output differ in length.
    #[error("the drive and the output differ in length")]
    InputLength,
}

/// A voice's bank, borrowed for one render. The coefficients are stored
/// in pairs: for blocks of `2^layout_shift` modes, all their `a` values,
/// then all their `b` values (the same for `ea`, `eb` in `excitation`).
#[derive(Debug)]
pub struct ModeBank<'a> {
    pub feedback: &'a [f32],
    pub excitation: &'a [f32],
    pub old: &'a mut [f32],
    pub current: &'a mut [f32],
    pub layout_shift: u32,
}

/// One group of four modes, in vectors at SIMD level `S`.
#[derive(Clone, Copy)]
struct Group<S: Simd> {
    a: f32x4<S>,
    b: f32x4<S>,
    ea: f32x4<S>,
    eb: f32x4<S>,
    old: f32x4<S>,
    cur: f32x4<S>,
}

impl<S: Simd> Group<S> {
    #[inline(always)]
    fn zero(simd: S) -> Self {
        let z = f32x4::splat(simd, 0.0);
        Group { a: z, b: z, ea: z, eb: z, old: z, cur: z }
    }
}

impl ModeBank<'_> {
    /// Where mode `m`'s pair of coefficients sits.
    fn pair_index(&self, m: usize) -> (usize, usize) {
        let width = 2usize.pow(self.layout_shift);
        let first = (m / width) * 2 * width + m % width;
        (first, first + width)
    }

    fn validate(&self, modes: &Range<usize>, driven: bool) -> Result<(), BankError> {
        if self.old.len() != self.current.len() {
            return Err(BankError::StateLengths);
        }
        if modes.start > modes.end || modes.end > self.old.len() {
            return Err(BankError::InvalidRange);
        }
        if self.layout_shift > 30 {
            return Err(BankError::InvalidShift);
        }
        if let Some(last) = modes.clone().last() {
            // The pair index grows with the mode, so the last one bounds them.
            let (_, second) = self.pair_index(last);
            if second >= self.feedback.len() || (driven && second >= self.excitation.len()) {
                return Err(BankError::CoefficientLengths);
            }
        }
        Ok(())
    }

    /// The groups holding `modes`.
    fn groups(modes: &Range<usize>) -> Range<usize> {
        if modes.is_empty() {
            return 0..0;
        }
        modes.start / LANES..modes.end.div_ceil(LANES)
    }

    /// Group `g`'s coefficients and state; lanes outside `modes` are zero.
    fn load<S: Simd>(&self, simd: S, g: usize, modes: &Range<usize>, driven: bool) -> Group<S> {
        let [mut a, mut b, mut ea, mut eb, mut old, mut cur] = [[0.0; LANES]; 6];
        for l in 0..LANES {
            let m = g * LANES + l;
            if !modes.contains(&m) {
                continue;
            }
            let (first, second) = self.pair_index(m);
            a[l] = self.feedback[first];
            b[l] = self.feedback[second];
            if driven {
                ea[l] = self.excitation[first];
                eb[l] = self.excitation[second];
            }
            old[l] = self.old[m];
            cur[l] = self.current[m];
        }
        let v = |lanes| f32x4::load_array(simd, lanes);
        Group { a: v(a), b: v(b), ea: v(ea), eb: v(eb), old: v(old), cur: v(cur) }
    }

    fn store<S: Simd>(&mut self, g: usize, modes: &Range<usize>, group: &Group<S>) {
        let (old, cur) = (group.old.to_array(), group.cur.to_array());
        for l in 0..LANES {
            let m = g * LANES + l;
            if modes.contains(&m) {
                self.old[m] = old[l];
                self.current[m] = cur[l];
            }
        }
    }

    /// Rings out the modes in `modes` with no drive into `output`.
    ///
    /// # Errors
    ///
    /// [`BankError::StateLengths`] when the old and current state differ in length.
    /// [`BankError::InvalidRange`] for a mode range that is reversed or past the state.
    /// [`BankError::InvalidShift`] for a layout shift above 30.
    /// [`BankError::CoefficientLengths`] when the feedback coefficients do not reach the last
    /// mode.
    pub fn render_free(&mut self, modes: Range<usize>, output: &mut [f32]) -> Result<(), BankError> {
        self.validate(&modes, false)?;
        dispatch!(level(), simd => {
            self.flush_last_group(simd, &modes);
            self.render(simd, modes, None, output, &mut Vec::new());
        });
        Ok(())
    }

    /// Zeroes the last group's states at or below [`STATE_FLOOR`].
    #[simd]
    fn flush_last_group<S: Simd>(&mut self, simd: S, modes: &Range<usize>) {
        if let Some(last) = Self::groups(modes).last() {
            let mut g = self.load(simd, last, modes, false);
            let (floor, zero) = (f32x4::splat(simd, STATE_FLOOR), f32x4::splat(simd, 0.0));
            let flush = |v: f32x4<S>| v.abs().simd_gt(floor).select(v, zero);
            g.old = flush(g.old);
            g.cur = flush(g.cur);
            self.store(last, modes, &g);
        }
    }

    /// Drives the modes in `modes` with `input` (`previous_input` the
    /// sample before it) into `output`; returns the last input, for the
    /// next block. Allocates its sums; see [`Self::render_driven_with`].
    ///
    /// # Errors
    ///
    /// As [`Self::render_driven_with`].
    pub fn render_driven(
        &mut self,
        modes: Range<usize>,
        input: &[f32],
        previous_input: f32,
        output: &mut [f32],
    ) -> Result<f32, BankError> {
        self.render_driven_with(modes, input, previous_input, output, &mut Vec::new())
    }

    /// [`Self::render_driven`] with the per-sample sums in `sums`, which
    /// grows to the block once and is reused (no allocation on the audio
    /// thread).
    ///
    /// # Errors
    ///
    /// [`BankError::InputLength`] when the drive and the output differ in length; otherwise as
    /// [`Self::render_free`], with the excitation coefficients also having to reach the last
    /// mode.
    pub fn render_driven_with(
        &mut self,
        modes: Range<usize>,
        input: &[f32],
        previous_input: f32,
        output: &mut [f32],
        sums: &mut Vec<Lanes>,
    ) -> Result<f32, BankError> {
        if input.len() != output.len() {
            return Err(BankError::InputLength);
        }
        self.validate(&modes, true)?;
        dispatch!(level(), simd => self.render(simd, modes, Some((input, previous_input)), output, sums));
        Ok(input.last().copied().unwrap_or(previous_input))
    }

    /// Every group advances `output.len()` samples; `output` gets the
    /// per-sample sums.
    #[simd]
    fn render<S: Simd>(
        &mut self,
        simd: S,
        modes: Range<usize>,
        drive: Option<(&[f32], f32)>,
        output: &mut [f32],
        sums: &mut Vec<Lanes>,
    ) {
        let driven = drive.is_some();
        sums.clear();
        sums.resize(output.len(), [0.0; LANES]);
        let groups = Self::groups(&modes);
        let mut g0 = groups.start;
        while g0 < groups.end {
            let count = (groups.end - g0).min(CHAIN);
            let mut chain = [Group::zero(simd); CHAIN];
            for (k, g) in chain[..count].iter_mut().enumerate() {
                *g = self.load(simd, g0 + k, &modes, driven);
            }
            let (input, previous) = drive.unwrap_or((&[], 0.0));
            // A fixed chain length keeps the groups in registers.
            match (count, driven) {
                (4, true) => run::<4, true, _>(simd, &mut chain, input, previous, sums),
                (4, false) => run::<4, false, _>(simd, &mut chain, input, previous, sums),
                (3, true) => run::<3, true, _>(simd, head(&mut chain), input, previous, sums),
                (3, false) => run::<3, false, _>(simd, head(&mut chain), input, previous, sums),
                (2, true) => run::<2, true, _>(simd, head(&mut chain), input, previous, sums),
                (2, false) => run::<2, false, _>(simd, head(&mut chain), input, previous, sums),
                (_, true) => run::<1, true, _>(simd, head(&mut chain), input, previous, sums),
                (_, false) => run::<1, false, _>(simd, head(&mut chain), input, previous, sums),
            }
            for (k, g) in chain[..count].iter().enumerate() {
                self.store(g0 + k, &modes, g);
            }
            g0 += count;
        }
        // Each sample's four lanes are added in lane order, 0 to 3.
        for (o, s) in output.iter_mut().zip(sums.iter()) {
            *o = s.iter().sum();
        }
        if groups.is_empty() {
            output.fill(0.0);
        }
    }
}

/// The chain's first `N` groups, `N` at most [`CHAIN`].
#[inline(always)]
fn head<const N: usize, S: Simd>(chain: &mut [Group<S>; CHAIN]) -> &mut [Group<S>; N] {
    const { assert!(N <= CHAIN) };
    chain.first_chunk_mut().expect("N <= CHAIN, checked at compile time")
}

/// Advances `N` groups over `sums.len()` samples, adding each sample's
/// output (the older states) into `sums`. A free bank (`DRIVEN` false)
/// skips the drive terms.
#[inline(always)]
fn run<const N: usize, const DRIVEN: bool, S: Simd>(
    simd: S,
    chain: &mut [Group<S>; N],
    input: &[f32],
    mut previous: f32,
    sums: &mut [Lanes],
) {
    let zero = f32x4::splat(simd, 0.0);
    // A local copy: through the reference, the groups stayed in memory
    // and were reloaded every sample (half the speed).
    let mut local = *chain;
    for (n, sum) in sums.iter_mut().enumerate() {
        let x = if DRIVEN { input.get(n).copied().unwrap_or(0.0) } else { 0.0 };
        let (u, u_prev) = (f32x4::splat(simd, x), f32x4::splat(simd, previous));
        let mut out = zero;
        for g in &mut local {
            out += g.old;
            let drive = if DRIVEN { g.ea.mul_add_precise(u, g.eb * u_prev) } else { zero };
            let next = g.a.mul_add_precise(g.old, g.b.mul_add_precise(g.cur, drive));
            g.old = g.cur;
            g.cur = next;
        }
        *sum = (f32x4::load_array(simd, *sum) + out).to_array();
        previous = x;
    }
    *chain = local;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_free_mode_outputs_its_older_state() {
        let mut old = [1.0];
        let mut current = [0.0];
        let mut bank =
            ModeBank { feedback: &[0.5, 0.25], excitation: &[], old: &mut old, current: &mut current, layout_shift: 0 };
        let mut output = [0.0; 5];
        bank.render_free(0..1, &mut output).unwrap();
        assert_eq!(output, [1.0, 0.0, 0.5, 0.125, 0.28125]);
    }

    /// The bank advances exactly the samples it renders: pieces of any
    /// length give what one long render gives.
    #[test]
    fn pieces_of_any_length_match_one_render() {
        let feedback: Vec<f32> = (0..24)
            .flat_map(|m| {
                let (r, w) = (0.9995f32, 0.01 + 0.013 * m as f32);
                [-(r * r), 2.0 * r * w.cos()]
            })
            .collect();
        let render = |lengths: &[usize]| {
            let (mut old, mut current) = (vec![0f32; 24], (0..24).map(|m| 0.01 * (m as f32 + 1.0)).collect::<Vec<_>>());
            let mut out = vec![0f32; 4096];
            let (mut at, mut i) = (0, 0);
            while at < out.len() {
                let n = lengths[i % lengths.len()].min(out.len() - at);
                let mut bank = ModeBank {
                    feedback: &feedback,
                    excitation: &[],
                    old: &mut old,
                    current: &mut current,
                    layout_shift: 0,
                };
                bank.render_free(0..24, &mut out[at..at + n]).unwrap();
                at += n;
                i += 1;
            }
            out
        };
        assert_eq!(render(&[4096]), render(&[1, 13, 37, 64, 3, 100, 2, 511, 5, 63]));
    }

    #[test]
    fn invalid_coefficients_fail_before_state_changes() {
        let mut old = [3.0];
        let mut current = [4.0];
        let mut bank =
            ModeBank { feedback: &[], excitation: &[], old: &mut old, current: &mut current, layout_shift: 0 };
        assert_eq!(bank.render_free(0..1, &mut [0.0]), Err(BankError::CoefficientLengths));
        assert_eq!(bank.old, &[3.0]);
        assert_eq!(bank.current, &[4.0]);
    }
}
