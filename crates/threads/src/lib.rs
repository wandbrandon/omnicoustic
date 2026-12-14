//! Helper threads for an audio thread, with no knowledge of any
//! instrument: the [`pool`] an engine shares its parallel work with (a
//! keyed engine's voices, an organ's pipes) and the [`priority`] those
//! helpers, and the convolver's, run at.
#![forbid(unsafe_code)]

pub mod pool;
pub mod priority;
