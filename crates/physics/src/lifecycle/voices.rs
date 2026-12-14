//! Voice management: stealing, restrikes, silence detection and retirement.
use super::*;
use dsp::math::db_to_gain;

/// What the manager needs to know about a voice for stealing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceSummary {
    /// Samples rendered since the strike.
    pub age: u32,
    /// Already fading out.
    pub fading: bool,
    /// RMS of the output, updated every 16 blocks.
    pub level: f32,
    /// The voice's key's divisor of `level`.
    pub key_divisor: u32,
}

/// 0.1 s (f64, times the config's float sample rate): a voice must have
/// sounded that long before soft stealing or the per-string cap may pick
/// it.
pub const STEAL_MIN_AGE_SECONDS: f64 = 0.1;

/// Fade time given to a soft-stolen voice, in seconds.
pub const STEAL_FADE_SECONDS: f32 = 0.02;

pub(crate) fn stealable(v: &VoiceSummary, sample_rate: f32) -> bool {
    !v.fading && !(sample_rate as f64 * STEAL_MIN_AGE_SECONDS > v.age as f64)
}

pub(crate) fn ratio(v: &VoiceSummary) -> f32 {
    v.level / v.key_divisor as f32
}

/// The per-string cap: of `current` and `candidate`, the one to give up,
/// the lower `level / key_divisor` (ties and NaN keep `current`). A
/// candidate that is fading or younger than 0.1 s is skipped.
pub fn quieter(current: Option<usize>, candidate: usize, voices: &[VoiceSummary], sample_rate: f32) -> Option<usize> {
    let c = &voices[candidate];
    if !stealable(c, sample_rate) {
        return current;
    }
    match current {
        Some(i) if ratio(&voices[i]) <= ratio(c) => Some(i),
        _ => Some(candidate),
    }
}

/// When the active count exceeds the polyphony (and stealing is not
/// disabled), the stealable voice with the lowest
/// `level / key_divisor` (strict `<`, first wins) fades out over 0.02 s.
/// `voices` is in key order, newest first within a key.
pub fn soft_steal(voices: &[VoiceSummary], sample_rate: f32) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, v) in voices.iter().enumerate() {
        if !stealable(v, sample_rate) {
            continue;
        }
        match best {
            Some(b) if !(ratio(v) < ratio(&voices[b])) => {}
            _ => best = Some(i),
        }
    }
    best
}

/// A re-strike never adds to the old voice. A new voice is started and
/// every older voice on the same string (channel/string ids match) is told
/// the key was released; one quieter than the new strike and not
/// super-sostenuto-held is damped by the hammer with strength
/// `(1 - max(0, old_gain - new_gain))²` (see
/// [`restrike_damping_per_sample`]). Once the string has `per_string_cap`
/// voices, the quietest stealable one ([`quieter`]) is faded out.
pub fn restrike_strength(old_gain: f32, new_gain: f32) -> f32 {
    let d = old_gain - new_gain;
    let d = if d < 0.0 { 0.0 } else { d };
    (1.0 - d) * (1.0 - d)
}

/// Per-sample gain of the re-strike damping on the old voice:
/// `expf(-(db · s') / samples · ln10/20)` with
/// `s' = s < 1e-6 ? 1e-6 : s` (NaN passes), `db` the damping in dB over
/// `samples` samples. Only the first re-strike arms it.
pub fn restrike_damping_per_sample(db: f32, samples: u32, strength: f32) -> f32 {
    let s = if strength < 1e-6 { 1e-6 } else { strength };
    let x = (-db * s) / samples as f32;
    db_to_gain(x)
}

/// Carry-over when the new voice continues a recent one on the same
/// string: `window` = the old voice's window (seconds), `elapsed` = old
/// age / sample rate, `old_gain` = the old voice's gain, `strike` = the
/// new strike value, `old_damped` = how damped the old voice is (0 free, 1 fully damped).
/// Result `w² · (min(1, 2·old / fmaxnm(old + strike, 1e-4)) · L)` clamped
/// to [0, 1] (NaN passes), `w = (window − elapsed)/window`, `L = 0` when
/// `old_damped` = 1, else `expf(old_damped · (−90) · ln10/20)`.
pub fn restrike_carry(window: f32, elapsed: f32, old_gain: f32, strike: f32, old_damped: f32) -> f32 {
    let s = (strike + old_gain).max(1e-4);
    let r = old_gain / s;
    let w = (window - elapsed) / window;
    let w2 = w * w;
    let r = minss(1.0, r + r);
    let l = if old_damped == 1.0 {
        0.0
    } else {
        let x = old_damped * -90.0;
        db_to_gain(x)
    };
    clamp01(w2 * (r * l))
}

/// −110 dB: the silence threshold set at note-on.
pub const SILENCE_DB: f32 = -110.0;

/// The silence detector: a voice is silent once every output sample (of its
/// planes and of its second source)
/// stays strictly below the threshold for at least
/// `max(64, round(sample_rate / 50))` samples.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SilenceDetector {
    pub(crate) window: u32,
    pub(crate) threshold: f32,
    pub run: u32,
}

impl SilenceDetector {
    /// Only [`SILENCE_DB`] is supported (its threshold is a literal).
    pub fn new(db: f32, sample_rate: f32) -> Option<Self> {
        if db != SILENCE_DB {
            return None;
        }
        let n = (sample_rate / 50.0).round() as u32;
        Some(Self { window: if n > 64 { n } else { 64 }, threshold: 3.1622778e-6_f32, run: 0 })
    }

    /// Over one block (all channels): every |x| below the
    /// threshold (a NaN sample is loud).
    pub fn block_silent(&self, samples: &[f32]) -> bool {
        samples.iter().all(|s| s.abs() < self.threshold)
    }

    /// Whether a block whose largest |x| is `peak` is silent.
    pub fn quiet(&self, peak: f32) -> bool {
        peak < self.threshold
    }

    /// Counts silent samples, resets on any loud block; true once the
    /// run reaches the window.
    pub fn update(&mut self, samples: &[f32], block: u32) -> bool {
        self.count(self.block_silent(samples), block)
    }

    /// [`Self::update`] for a block already judged `silent` or loud.
    pub fn count(&mut self, silent: bool, block: u32) -> bool {
        if silent {
            self.run += block;
        } else {
            self.run = 0;
        }
        self.window <= self.run
    }
}

/// The age (samples) after which the voice is faded out:
/// (sample rate · `max_seconds` seconds) · 3, truncated.
pub fn max_age(max_seconds: f32, sample_rate: f32) -> u64 {
    ((sample_rate * max_seconds) * 3.0) as u32 as u64
}

/// Maximum voice duration in seconds: linear in pitch from `max_seconds_key_21`
/// at MIDI key 21 to `max_seconds_key_108` at key 108.
pub fn record_max_seconds(pitch: f32, max_seconds_key_21: f32, max_seconds_key_108: f32) -> f32 {
    ((pitch + -21.0) / 87.0).mul_add(max_seconds_key_108 - max_seconds_key_21, max_seconds_key_21)
}
