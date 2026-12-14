//! The pipes' block buffers (the trial's `AudioBuf`): channels of `frames`
//! samples, one after the other in one vector padded to a multiple of 4.

/// The largest magnitude in `samples`, NaN when any sample is NaN: the block
/// peak is how a blown-up voice is noticed, so a NaN must not be skipped as
/// `f32::max` would.
fn magnitude_peak(samples: &[f32]) -> f32 {
    if samples.iter().any(|x| x.is_nan()) {
        return f32::NAN;
    }
    samples.iter().fold(0.0, |peak, x| peak.max(x.abs()))
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioBuf {
    pub channels: u32,
    pub frames: u32,
    /// `channels·frames` samples, padded with zeros to a multiple of 4.
    pub data: Vec<f32>,
}

impl AudioBuf {
    /// A zeroed buffer of `channels` × `frames`, its storage padded to a
    /// multiple of four.
    pub fn new(channels: u32, frames: u32) -> Self {
        Self { channels, frames, data: vec![0.0; (channels as usize * frames as usize).div_ceil(4) * 4] }
    }

    /// Channel `c`'s samples.
    pub fn channel(&self, c: usize) -> &[f32] {
        let at = c * self.frames as usize;
        &self.data[at..at + self.frames as usize]
    }

    pub fn channel_mut(&mut self, c: usize) -> &mut [f32] {
        let at = c * self.frames as usize;
        &mut self.data[at..at + self.frames as usize]
    }

    /// Zeroes every sample, padding included.
    pub fn zero(&mut self) {
        self.data.fill(0.0);
    }

    /// Copies `from`, which has the same channel and frame counts.
    pub fn copy_from(&mut self, from: &AudioBuf) {
        debug_assert!(self.channels == from.channels && self.frames == from.frames);
        self.data.copy_from_slice(&from.data);
    }

    /// The largest magnitude (NaN when any sample is NaN).
    pub fn peak(&self) -> f32 {
        magnitude_peak(&self.data)
    }
}
