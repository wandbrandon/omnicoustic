//! A reverb room: how its impulse is made, and how much of it the mics
//! hear. A preset names the room and sets its size, duration and tone.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Room {
    pub name: String,
    /// The k of the mics' dry/wet law against the preset's mix.
    pub mix_scale: f32,
    pub source: RoomSource,
}

/// One entry of an organ's room list: a room the library already holds
/// (the keyed model's `rooms.ron`, named here) or one of its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RoomRef {
    /// The room of that name in `rooms.ron`.
    Shared(String),
    Own(Room),
}

/// Where a room's impulse comes from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RoomSource {
    /// Synthesised from time slices, reflections and noise.
    Synthesized(RoomSynthesis),
    /// The legacy reverb (not translated).
    Legacy,
    /// An impulse file (not translated).
    ImpulseFile,
}

/// A synthesised room. Curves over the frequency are in Hz.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoomSynthesis {
    /// The reflections' level, dB.
    pub gain_db: f32,
    /// The frequency map applied before the warp.
    pub frequency_map: Curve,
    /// The decay time's factor over the frequency.
    pub decay_factor: Curve,
    /// The duration ratio's weight over the frequency.
    pub duration_weight: Curve,
    /// Groups of time slices; mic channel c takes group c mod the count.
    pub slice_groups: Vec<Vec<RoomSlice>>,
    /// Reflection sets; mic channel c takes set c mod the count.
    pub reflections: Vec<Reflections>,
    /// The duration and room size the slices describe, s and m.
    pub reference_duration: f32,
    pub reference_size: f32,
    pub tilt: Tilt,
    /// The synthesis rate, Hz.
    pub rate: f32,
    /// The noise's seed and the noise generators summed per channel.
    pub seed: u32,
    pub noises: u32,
    /// Echo density (per second) over time, s.
    pub density: Curve,
    /// The kept noise samples' gain over time, s.
    pub density_gain: Curve,
    /// The silent gap, a share of the room size over 340 m/s.
    pub gap: f32,
}

/// One time slice: its spectrum, dB over the frequency.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoomSlice {
    /// s.
    pub time: f32,
    pub spectrum_db: Curve,
}

/// One set of reflections, an entry per reflection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reflections {
    /// Arrival time, s (scaled by the room-size ratio).
    pub time: Vec<f32>,
    pub gain: Vec<f32>,
    /// The sweep's exponent divisor.
    pub shape: Vec<f32>,
    /// The sweep's length, s; 0 makes an impulse.
    pub length: Vec<f32>,
    /// The sweep's top frequency, Hz.
    pub top_hz: Vec<f32>,
    /// Non-zero: added after the time-varying filter.
    pub late: Vec<f32>,
    /// An impulse reflection's response, dB over the frequency.
    pub filter_db: Vec<Curve>,
}

/// The spectral tilt over time the preset's tone drives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tilt {
    pub times: Vec<f32>,
    pub pivot_hz: Vec<f32>,
    pub db_per_octave: Vec<f32>,
    pub min: f32,
    pub max: f32,
    /// The tone's weight on the decay time over the frequency.
    pub tone_weight: Curve,
}
