//! The effect rack: three slots, each an effect with its settings. Mixes
//! are the effect's share of the output, 0..1; switches are on when true.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectSlot {
    pub effect: Effect,
    pub on: bool,
    /// The effect's rate follows the tempo: one `tempo_division` note value.
    pub tempo_sync: bool,
    /// The note value of the synced rate (1..=30).
    pub tempo_division: u32,
}

/// The effects a slot can hold, each with its settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Effect {
    /// An empty slot.
    None,
    Tremolo(Tremolo),
    Wah(Wah),
    Chorus(Chorus),
    Flanger(Flanger),
    Fuzz(Fuzz),
    Delay(Delay),
    Amp(Amp),
    Compressor(Compressor),
    Equalizer(Equalizer),
    Phaser(Phaser),
    Compressor2(Compressor2),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Tremolo {
    pub rate_hz: f32,
    pub depth_db: f32,
    /// Both sides swell together (else half a period apart).
    pub mono: bool,
    /// The LFO's shape, 0..2 (below 1 flattened towards a square).
    pub shape: f32,
    /// The LFO's skew, −1..1.
    pub skew: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Wah {
    /// The pedal's position, 0..1, when the wah is not automatic.
    pub pedal: f32,
    pub mix: f32,
    /// The automatic wah's rate, Hz.
    pub rate_hz: f32,
    /// Depth, 0..1.
    pub depth: f32,
    /// The level the automatic wah follows, dB; 0 leaves it to the pedal.
    pub threshold_db: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Chorus {
    pub mix: f32,
    pub rate_hz: f32,
    /// Depth, 0..1.
    pub depth: f32,
    /// Stereo spread, 0..1.
    pub stereo: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Flanger {
    pub mix: f32,
    pub rate_hz: f32,
    /// Depth, a share of the delay, 0..1.
    pub depth: f32,
    /// Stereo spread, 0..1.
    pub stereo: f32,
    pub delay_ms: f32,
    /// Feedback, 0..1.
    pub feedback: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Fuzz {
    pub mix: f32,
    pub level_db: f32,
    /// Distortion, 0..11.
    pub drive: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Delay {
    pub mix: f32,
    pub time_ms: f32,
    /// Feedback, 0..1.
    pub feedback: f32,
    /// Tone, −1 (dark) to 1 (bright).
    pub tone: f32,
    /// The echoes come back with their polarity inverted.
    pub polarity_inverted: bool,
    /// The echoes alternate between the sides.
    pub ping_pong: bool,
}

/// The combo amp.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Amp {
    pub mix: f32,
    pub drive_db: f32,
    /// Tone controls, −1..1.
    pub bass: f32,
    pub middle: f32,
    pub treble: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Compressor {
    pub mix: f32,
    /// Ratio, 1..10.
    pub ratio: f32,
    pub threshold_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub makeup_db: f32,
    pub knee_db: f32,
}

/// The second compressor (no knee).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Compressor2 {
    pub mix: f32,
    /// Ratio, 1..10.
    pub ratio: f32,
    pub threshold_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub makeup_db: f32,
}

/// The five-band parametric equalizer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Equalizer {
    pub bands: [EqualizerBand; 5],
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct EqualizerBand {
    pub frequency_hz: f32,
    pub gain_db: f32,
    pub q: f32,
    /// The filter's type: 1 peak, 2 low shelf, 3 high shelf, 4 low-pass,
    /// 5 high-pass, 6 band-pass, 7 notch, …; another code passes the band by.
    pub filter: i32,
    pub on: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Phaser {
    /// The centre's position, 0..1.
    pub pedal: f32,
    pub mix: f32,
    pub rate_hz: f32,
    /// Intensity, 0..1.
    pub intensity: f32,
    /// Spread, 0..1.
    pub spread: f32,
    /// All-pass stages (2..=40 are played).
    pub stages: u32,
    /// Feedback, 0..1.
    pub feedback: f32,
}
