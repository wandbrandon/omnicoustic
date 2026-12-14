//! Rendered stereo [`Audio`] and its WAV file.
use crate::Result;
use std::path::Path;

/// Rendered stereo audio.
#[derive(Debug, Clone, PartialEq)]
pub struct Audio {
    pub sample_rate: u32,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    /// Strikes whose voice could not be prepared and played a velocity
    /// layer instead (`engine::AudioEngine::strike_fallbacks`).
    pub strike_fallbacks: u64,
}

impl Audio {
    pub fn seconds(&self) -> f64 {
        self.left.len() as f64 / self.sample_rate as f64
    }

    pub fn peak(&self) -> f32 {
        self.left.iter().chain(&self.right).fold(0f32, |m, v| m.max(v.abs()))
    }

    /// Writes a stereo 32-bit float WAV file, as the library stores
    /// samples ([`library::wav`]).
    ///
    /// # Errors
    ///
    /// [`Error::WriteFile`](crate::Error::WriteFile) when the file cannot
    /// be written, [`Error::Wav`](crate::Error::Wav) for audio too long
    /// for the format.
    pub fn write_wav(&self, path: impl AsRef<Path>) -> Result<()> {
        let frames = self.left.len().min(self.right.len());
        let audio = library::Audio {
            rate: self.sample_rate,
            channels: vec![self.left[..frames].to_vec(), self.right[..frames].to_vec()],
        };
        let path = path.as_ref();
        std::fs::write(path, library::wav::to_bytes(&audio)?)
            .map_err(|source| crate::Error::WriteFile { path: path.display().to_string(), source })
    }
}
