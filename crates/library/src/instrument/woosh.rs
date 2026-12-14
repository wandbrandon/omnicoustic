//! The pedal woosh: the noise of the dampers moving with the sustain pedal,
//! from recorded samples or synthesised.
use super::SampleRecipes;
use crate::{Curve, EqBand};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Woosh {
    /// The woosh is synthesised (the damper-woosh synth) instead of played
    /// from the pedal samples.
    pub synthesized: bool,
    /// Level of the pedal going down and up (linear gain at 0 dB Pedal
    /// Noise).
    pub levels: [f32; 2],
    /// The pedal smoother's half window, s; the woosh's window is three
    /// times it.
    pub smoother_window: f32,
    /// The pedal smoother's 90 dB fall time, s, over the mean damping time
    /// (s).
    pub smoother_decay: Curve,
    /// Under the reversed celeste a woosh starts at 10^(2x·G/20) times its
    /// level, G this in dB and x the celeste factor.
    pub celeste_depth_db: f32,
    /// The synthesised noise's equaliser.
    pub equalizer: Vec<EqBand>,
    /// Weight of each damped key in the synthesised woosh.
    pub key_weight: Curve,
    /// The synth envelope's base.
    pub base: f32,
    /// The synth envelope's gain scale.
    pub gain_scale: f32,
    /// The pedal's knock against its stop at the end of its travel, pressed
    /// down and let up, made at load from noise recipes; it plays with the
    /// synthesised woosh.
    #[serde(default)]
    pub thumps: [SampleRecipes; 2],
    /// The thumps' gains, pressed and let up: into the string network's
    /// input (on the woosh's level), where they set the strings ringing, and
    /// into its output, the knock heard directly.
    #[serde(default)]
    pub thump_gains: [[f32; 2]; 2],
}
