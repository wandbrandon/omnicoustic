//! The string network: sympathetic strings and the soundboard's copies of
//! them, which every key feeds (the harp's resonance).
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StringNetwork {
    /// Overall instrument level the network is described at.
    pub instrument_level: f32,
    /// The rows each string uses.
    pub rows: Vec<u32>,
    pub band: f32,
    /// Normalisation; 0 also closes the sympathetic and duplex sends.
    pub norm: f32,
    pub spread: f32,
    pub spread_cap: f32,
    /// Low end of the soundboard copies' range.
    pub copy_low: f32,
    /// High end of the soundboard copies' range.
    pub copy_high: f32,
    pub copy_scale: f32,
    /// Level of the copies before normalisation.
    pub copy_level: f32,
    /// Random jitter.
    pub jitter: f32,
    /// Scale of the random phases.
    pub phase_scale: f32,
    /// Rate step (≥ 0).
    pub rate_step: f32,
    /// Rate of a damped string (2 components).
    pub rate_damped: Curve,
    /// Rate of a free string (2 components).
    pub rate_free: Curve,
    pub copy: Curve,
    pub level_group_0: Curve,
    pub level_group_1: Curve,
    pub level_copies: Curve,
    pub entries: Curve,
    pub weight: Curve,
    pub string_level: Curve,
    /// Lift factor over the damper position; also the pedal floor.
    pub damper: Curve,
    /// Reverb send over the key; its value at 127 is the network output's.
    pub reverb_send: Curve,
    /// The two woosh gains.
    pub woosh_sends: [f32; 2],
    /// Sympathetic send weight per grid key (one per `keys.grid` key).
    pub sympathetic_send: Vec<f32>,
    /// Duplex send weight per grid key.
    pub duplex_send: Vec<f32>,
    /// Second sympathetic send weight per grid key.
    pub second_sympathetic_send: Vec<f32>,
}
