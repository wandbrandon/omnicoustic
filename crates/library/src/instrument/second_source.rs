//! The voice's second source: the channel its percussion and part of its
//! sound reach the buses through, beside the folded generator plane.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecondSource {
    /// Pan c over the key: the voice's pan is e / (e + mic distance), with
    /// e = 10^(4c − 2).
    pub pan: Curve,
    /// Send b over the key: the folded plane's bus weight is 2(1 − b).
    pub send: Curve,
    /// The second source fades 90 dB over the damper time divided by this;
    /// 0 for no fade.
    pub fade: f32,
}
