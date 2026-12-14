//! Block buffers an effect keeps between calls, so its `process` allocates
//! nothing on the audio thread.

/// One buffer per channel, built for a block length and reused. It grows
/// only for a block longer or wider than it was built for.
#[derive(Debug, Default)]
pub(crate) struct Kept(pub(crate) Vec<Vec<f32>>);

impl Kept {
    pub(crate) fn new(channels: usize, frames: usize) -> Self {
        Kept(Vec::from_fn(channels, |_| Vec::with_capacity(frames)))
    }

    /// Holds a copy of `buf`.
    pub(crate) fn copy(&mut self, buf: &[Vec<f32>]) {
        self.0.resize_with(buf.len(), Vec::new);
        for (kept, channel) in self.0.iter_mut().zip(buf) {
            kept.clear();
            kept.extend_from_slice(channel);
        }
    }

    /// Holds `channels` buffers of `frames` zeros.
    pub(crate) fn zeros(&mut self, channels: usize, frames: usize) {
        self.0.resize_with(channels, Vec::new);
        for kept in &mut self.0 {
            kept.clear();
            kept.resize(frames, 0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_within_its_size_is_held_in_place() {
        let mut kept = Kept::new(2, 64);
        let at: Vec<*const f32> = kept.0.iter().map(std::vec::Vec::as_ptr).collect();
        kept.copy(&[vec![1.0; 64], vec![2.0; 64]]);
        kept.zeros(2, 48);
        kept.copy(&[vec![3.0; 32], vec![4.0; 32]]);
        assert_eq!(kept.0, vec![vec![3.0; 32], vec![4.0; 32]]);
        assert_eq!(
            kept.0.iter().map(std::vec::Vec::as_ptr).collect::<Vec<_>>(),
            at,
            "the buffers moved: something allocated"
        );
    }
}
