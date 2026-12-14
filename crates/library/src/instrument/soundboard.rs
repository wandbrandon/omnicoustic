//! The soundboard and lid: the string groups' geometry and plates, which
//! the soundboard impulses are synthesised from and the mic delays traced
//! through.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Soundboard {
    /// The instrument forces the lid on (with the preset's Lid).
    pub lid_switch: bool,
    /// An upright: the preset's Wall Distance moves the mics and the plate
    /// of a turned frame.
    pub upright: bool,
    /// The harp output's gain into the groups counts each note's first
    /// group only.
    pub harp_first_group_only: bool,
    /// The string groups; each feeds one generator plane where its gain is
    /// non-zero. Group 0's frame flags hold for every group.
    pub string_groups: Vec<StringGroup>,
}

/// One group of strings over its part of the soundboard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StringGroup {
    /// Gain over the key.
    pub gain: Curve,
    /// Soundboard length, width and height, m.
    pub length: f32,
    pub width: f32,
    pub height: f32,
    /// Depth of the keys' source points, m.
    pub depth: f32,
    /// Lid angle, degrees.
    pub lid_angle: f32,
    /// The key whose delay the mic delay compensation takes off.
    pub compensation_key: f32,
    /// Centre of the soundboard, m.
    pub centre: [f32; 3],
    /// The keys the source points are given at, ascending (the source of
    /// key k lies at width·(k − 21)/87 across).
    pub key_anchors: Vec<f32>,
    /// The frame is turned: mic positions become (x, z, −y), plus the wall
    /// distance on an upright.
    pub turned_frame: bool,
    /// The floor's image source is on.
    pub floor_image: bool,
    /// Direct, lid and floor image gains over the lid mix (3 components).
    pub image_gains: Curve,
    /// Gain over the lid position, for a group with the built-in plate
    /// (none for a stored one, whose gain is 1).
    pub lid_gain: Option<Curve>,
    pub plate: Plate,
    /// The pickups' reverb in place of the plate.
    pub pickup_reverb: PickupReverb,
}

/// The plate the soundboard impulses are simulated on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plate {
    pub lid_hinge: f32,
    /// The bridge's line (4 values).
    pub bridge: [f32; 4],
    pub excite_row: f32,
    pub stiffness: f32,
    /// Density, kg/m³.
    pub density: f32,
    pub cut_a: f32,
    pub cut_b: f32,
    /// Thickness, m.
    pub thickness: f32,
    pub rib: f32,
    pub rigidity_ratio: f32,
    /// Damping σ₀ and σ₁.
    pub sigma_0: f32,
    pub sigma_1: f32,
    /// Cutoff of the mics' pressure gradient, Hz.
    pub gradient_cutoff: f32,
    /// Simulation rate, Hz.
    pub sim_rate: f32,
    /// Courant number of the simulation.
    pub cfl: f32,
    /// Modes vector: 2 first for a dipole; the mic gain is the second value
    /// when the first is 1, else the third.
    pub modes: Vec<f32>,
    /// Width of the excitation pulse, s.
    pub pulse_width: f32,
    /// Equaliser over the frequency (Hz), dB: one curve, or two mixed by
    /// the mic pattern (components); flat without knots.
    pub equalizer: Curve,
    /// Impulse length, s.
    pub duration: f32,
    pub whiten: f32,
    pub compress: f32,
    /// Smoothing of the equaliser, Hz.
    pub eq_smooth: f32,
    /// Band of the whitening, Hz.
    pub whiten_band: f32,
    /// Level of the impulse.
    pub level: f32,
}

/// The pickups' (models 10001 and 10002) reverb: combs then all-passes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PickupReverb {
    /// Comb delays of pickup 1 and pickup 2, s.
    pub comb_delays: [Vec<f32>; 2],
    pub comb_feedback: Vec<f32>,
    /// Comb output gains (the even ones are negated).
    pub comb_output: Vec<f32>,
    /// All-pass gains and delays (s) over the lid mix.
    pub allpass_gain: Curve,
    pub allpass_delay: Curve,
}
