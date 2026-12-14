//! The engine's resampling of whole signals: a quality-10
//! [`Resampler`], with long signals kept in the disk cache.

use dsp::resample::polyphase::Resampler;

/// `x` (one channel) from rate `from` to rate `to` through a quality-10
/// [`Resampler`], as every engine caller does it (ratio `to / from` in f32).
/// Long signals go through the disk cache (`crate::cache`).
pub fn resample(x: &[f32], from: f32, to: f32) -> Vec<f32> {
    resample_interleaved(x, 1, from, to)
}

/// [`resample`] on `channels` interleaved channels.
pub fn resample_interleaved(x: &[f32], channels: usize, from: f32, to: f32) -> Vec<f32> {
    let run = || Resampler::new(to / from, 10).process(x, channels);
    if x.len() < 4096 {
        return run();
    }
    let mut key = crate::cache::Hasher::new();
    // The rates enter the key by exact bit pattern: any change is a new key.
    key.floats(x)
        .bytes(&from.to_bits().to_le_bytes())
        .bytes(&to.to_bits().to_le_bytes())
        .bytes(&channels.to_le_bytes());
    crate::cache::signal("pqresample", &key, run)
}
