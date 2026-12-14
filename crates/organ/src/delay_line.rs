//! A division's delay line: pipes add their blocks into it at a delay, and
//! the division reads one block a time at the write position (the trial's
//! `DelayLine`).
//!
//! The ring is split into chunks of four sub-blocks. Each sub-block has a
//! silent bit: reading a block marks it silent instead of clearing it, and
//! the next add into a silent sub-block clears it first, so a line nobody
//! writes to costs nothing.

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DelayLine {
    /// Frames per block (a multiple of 4), per chunk (4 blocks) and in all.
    pub block: u32,
    pub chunk_length: u32,
    pub size: u32,
    /// The read position, where a delay of 0 writes.
    pub position: u32,
    /// The ring, chunk after chunk.
    pub samples: Vec<f32>,
    /// Per chunk, bit k set: sub-block k is silent.
    pub silent: Vec<u16>,
}

/// Where a span of the ring lies: up to two pieces (the second at the start
/// of the next chunk), and the sub-blocks at its two ends.
struct Span {
    start: usize,
    length: usize,
    wrapped_length: usize,
    wrapped_start: usize,
    first: (usize, u32),
    last: (usize, u32),
}

impl DelayLine {
    fn chunks(&self) -> usize {
        self.silent.len()
    }

    /// The span of `length` frames from `delay` after the read position.
    fn span(&self, delay: u32, length: u32) -> Span {
        let size = self.size;
        let at = self.position.wrapping_add(delay);
        let at = at - if at < size { 0 } else { size };
        assert!(at < size && length <= self.chunk_length, "delay line span outside the ring");
        let block = if self.block != 0 { at / self.block } else { 0 };
        let chunk = block >> 2;
        let offset = at - chunk * self.chunk_length;
        assert!(offset < self.chunk_length, "delay line chunk geometry");
        let sub = block & 3;
        let length_here = if offset + length > self.chunk_length { self.chunk_length - offset } else { length };
        let rest = length - length_here;
        let base = chunk as usize * self.chunk_length as usize;
        let (last, wrapped_start) = if rest == 0 {
            let end_sub = sub + u32::from(offset != sub * self.block);
            ((chunk as usize, end_sub), 0)
        } else {
            assert!(sub == 3, "a span crosses a chunk from a sub-block other than the last");
            let next = if self.chunks() == chunk as usize + 1 { 0 } else { chunk as usize + 1 };
            ((next, (block + 1) & 3), next * self.chunk_length as usize)
        };
        Span {
            start: base + offset as usize,
            length: length_here as usize,
            wrapped_length: rest as usize,
            wrapped_start,
            first: (chunk as usize, sub),
            last,
        }
    }

    /// Clears a silent sub-block before it is written to.
    fn wake(&mut self, (chunk, sub): (usize, u32)) {
        if self.silent[chunk] >> sub & 1 != 0 {
            let at = chunk * self.chunk_length as usize + (sub * self.block) as usize;
            self.samples[at..at + self.block as usize].fill(0.0);
            self.silent[chunk] ^= 1 << sub;
        }
    }

    /// Adds gain·input (one block) at `delay` frames after the read
    /// position. As compiled: 16 at a time as a product then a sum, the
    /// rest of each piece fused.
    pub fn add(&mut self, gain: f32, input: &[f32], delay: u32) {
        if gain == 0.0 {
            return;
        }
        let span = self.span(delay, self.block);
        self.wake(span.first);
        self.wake(span.last);
        let mut input = input.iter();
        for (start, length) in [(span.start, span.length), (span.wrapped_start, span.wrapped_length)] {
            let piece = &mut self.samples[start..start + length];
            let vector = length - length % 16;
            for (y, x) in piece[..vector].iter_mut().zip(&mut input) {
                *y += *x * gain;
            }
            for (y, x) in piece[vector..].iter_mut().zip(&mut input) {
                *y = x.mul_add(gain, *y);
            }
        }
    }

    /// Reads the block at the read position into `out` (or adds it, with
    /// `accumulate`), marks it silent and moves on one block.
    pub fn read_block(&mut self, out: &mut [f32], accumulate: bool) {
        let block = self.block as usize;
        let span = self.span(0, self.block);
        assert!(span.wrapped_length == 0 && span.length == block, "a block read across chunks");
        let (chunk, sub) = span.first;
        let out = &mut out[..block];
        if self.silent[chunk] >> sub & 1 != 0 {
            if !accumulate {
                out.fill(0.0);
            }
        } else {
            let line = &self.samples[span.start..span.start + block];
            if accumulate {
                for (y, x) in out.iter_mut().zip(line) {
                    *y += *x;
                }
            } else {
                out.copy_from_slice(line);
            }
            self.silent[chunk] |= 1 << sub;
        }
        let next = self.position.wrapping_add(self.block);
        self.position = if next >= self.size { next - self.size } else { next };
    }
}
