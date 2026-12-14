//! An instrument's recorded samples: action noises, the K2's excitation,
//! the rattle grain and the binaural head's response, each with what it
//! is, the key it was recorded at and the gain it plays at.
use serde::{Deserialize, Serialize};

/// One recorded sample.
#[derive(Clone, PartialEq)]
pub struct Sample {
    pub kind: SampleKind,
    /// The MIDI key it was recorded at (hammer knocks).
    pub key: u32,
    /// The linear gain it plays at; the audio is stored without it.
    pub gain: f32,
    pub audio: Audio,
}

/// What a sample is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SampleKind {
    /// The hammer's knock, per key.
    HammerKnock,
    /// The key-release noise.
    KeyRelease,
    /// A plucked string's onset noise (the finger on the string), per key.
    Onset,
    /// The sustain pedal going down.
    PedalDown,
    /// The sustain pedal coming up.
    PedalUp,
    /// The sampled excitation (the K2).
    Excitation,
    /// The rattle pedal's grain.
    Rattle,
    /// The binaural head's response: six channels, three beams per ear.
    Head,
    /// The sustain pedal's knock against its stop, pressed down, where the
    /// model records it instead of giving recipes (SK-EX, YC5).
    PressThump,
    /// The same, let up.
    ReleaseThump,
}

/// Audio samples, one list per channel, at `rate` Hz.
#[derive(Clone, PartialEq)]
pub struct Audio {
    pub rate: u32,
    pub channels: Vec<Vec<f32>>,
}

impl Audio {
    /// Frames per channel.
    pub fn frames(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }
}

// Megabytes of samples are no use in a debug print.
impl std::fmt::Debug for Sample {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sample")
            .field("kind", &self.kind)
            .field("key", &self.key)
            .field("gain", &self.gain)
            .field("audio", &self.audio)
            .finish()
    }
}

impl std::fmt::Debug for Audio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Audio({} Hz, {} channels of {} frames)", self.rate, self.channels.len(), self.frames())
    }
}
