//! The microphones: where they stand, what they are and where they send,
//! the mixer's buses and the binaural head.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Microphones {
    pub mode: OutputMode,
    pub mics: Vec<Microphone>,
    /// The mixer's buses, each mic sending to every one.
    pub buses: Vec<Bus>,
    /// Mic level and delay compensation (in Sound Recording mode).
    pub level_compensation: bool,
    pub delay_compensation: bool,
    /// The binaural head, where the Binaural pair's ears sit.
    pub head: BinauralHead,
    /// The speed of sound for the mics' delays and the soundboard impulses, m/s.
    pub sound_speed: f32,
    /// Stereo width: scales the mics' delays.
    pub stereo_width: f32,
}

/// The output mode. Only Sound Recording is known: the mic compensation
/// acts only there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputMode {
    SoundRecording,
    /// A mode not identified, by its number (1, 2 or 4).
    Other(u32),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Microphone {
    pub on: bool,
    /// x, y, z, m.
    pub position: [f32; 3],
    /// Azimuth and elevation, degrees.
    pub azimuth: f32,
    pub elevation: f32,
    /// The microphone model's id: below 1000 a microphone with a response
    /// table, 10001 and 10002 the instrument's pickups, 10010 and 10011 the
    /// Binaural pair's left and right ears.
    pub model: u32,
    /// The mic's Proximity switch.
    pub proximity: bool,
    /// One send per bus.
    pub sends: Vec<MicSend>,
}

/// A mic's send to a bus, as the final mixer routes it. The default is
/// 0 dB, centred, undelayed, with no flag set.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct MicSend {
    pub level_db: f32,
    pub pan: f32,
    /// Delays of the left and right side, s.
    pub delay_l: f32,
    pub delay_r: f32,
    pub invert_l: bool,
    pub invert_r: bool,
    pub solo: bool,
    pub mute: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bus {
    pub volume_db: f32,
    pub pan: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BinauralHead {
    /// Centre, m.
    pub position: [f32; 3],
    /// Ear spacing, cm.
    pub diameter_cm: f32,
    /// Turn about the vertical axis, degrees.
    pub angle_deg: f32,
}
