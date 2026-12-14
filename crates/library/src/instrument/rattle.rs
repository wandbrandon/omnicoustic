//! The rattle pedal: a buzzing contact on the strings.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rattle {
    /// Gain, dB.
    pub gain_db: Curve,
    /// Step of the contact.
    pub step: Curve,
    /// Damping of the contact.
    pub damping: Curve,
    /// Coupling to the string.
    pub coupling: Curve,
}
