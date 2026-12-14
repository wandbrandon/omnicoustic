//! What the flue and the reed pipes share: the set-up's conversions and
//! constants, the render side's block helpers, and the one-pole low-pass of
//! the wind. Each is written once here, so the two pipes cannot drift apart.

use crate::audio::AudioBuf;
use crate::filter_bank::FilterBank;
use dsp::math::lerp;
use dsp::rng::Xorshift128;
use dsp::signal::ramp::Linear;

/// 2⁻³²: a 32-bit draw as a fraction (the original's `ucvtf #32`).
pub(crate) const DRAW_SCALE: f32 = 1.0 / 4_294_967_296.0;

/// A draw of `rng` as a float fraction of 2³² (one rounding).
pub(crate) fn draw_fraction(rng: &mut Xorshift128) -> f32 {
    rng.draw() as f32 * DRAW_SCALE
}

/// A double as the float the voice stores.
pub(crate) fn f(x: f64) -> f32 {
    x as f32
}

/// A float as the double the set-up computes in.
pub(crate) fn d(x: f32) -> f64 {
    f64::from(x)
}

/// `v` padded with zeros to a multiple of four (the voice's 4-lane vectors).
pub(crate) fn lanes(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.len().div_ceil(4) * 4;
    v.resize(n, 0.0);
    v
}

/// Runs a filter bank over every channel of `buffer`, which must have the
/// bank's channel count and a multiple of 8 frames.
pub(crate) fn filter_channels(bank: &mut FilterBank, buffer: &mut AudioBuf) {
    debug_assert!(buffer.channels == bank.channel_count && buffer.frames.is_multiple_of(8));
    if buffer.channels != bank.channel_count || !buffer.frames.is_multiple_of(8) {
        return;
    }
    let stride = buffer.frames as usize;
    for c in 0..buffer.channels as usize {
        bank.process(c, buffer.channel_mut(c), (c * stride).is_multiple_of(4));
    }
}

/// Feeds one sample through a bank's channel 0 as the block [0, 0, 0, x].
pub(crate) fn warm(bank: &mut FilterBank, x: f32) {
    let mut block = [0.0, 0.0, 0.0, x];
    bank.process(0, &mut block, true);
}

/// A block interpolated up to the internal rate: `factor` samples per
/// input sample, each input `to` reached from the input before it (from
/// `history` for the first) in steps of `step` = 1/factor.
pub(crate) fn upsample_block(block: &[f32], history: f32, upsampled: &mut [f32], factor: u32, step: f32) {
    let mut at = 0;
    for (i, &to) in block.iter().enumerate() {
        let from = if i == 0 { history } else { block[i - 1] };
        let mut f = 0.0f32;
        for _ in 0..factor {
            upsampled[at] = lerp(from, to, f);
            at += 1;
            f += step;
        }
    }
}

/// The gained tremulant at the internal rate, from the previous block's
/// last sample: `factor` samples per host sample (`step` = 1/factor), the
/// gain ramping per host sample. `last` is that last gained sample, and
/// `upsampled` receives the result.
pub(crate) fn upsample_tremulant(
    tremulant: &AudioBuf,
    gain: &mut Linear,
    last: &mut f32,
    upsampled: &mut AudioBuf,
    host_frames: u32,
    factor: u32,
    step: f32,
) {
    let mut previous = *last;
    let mut current = 0.0;
    let mut at = 0;
    for i in 0..host_frames as usize {
        if i > 0 {
            previous = current;
        }
        current = gain.value * tremulant.data[i];
        let mut f = 0.0f32;
        for _ in 0..factor {
            upsampled.data[at] = lerp(previous, current, f);
            at += 1;
            f += step;
        }
        gain.next();
    }
    *last = current;
}
