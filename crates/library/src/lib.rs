//! Omnicoustic's instruments and presets, as the engine reads them and as
//! they are stored ([`files`]): one `instrument.ron` per instrument (its
//! physical model) with its recorded samples as WAV files, and one RON file
//! per preset (the settings that configure it). Instruments are of one of
//! two models ([`ModelKind`]): the keyed instruments ([`Instrument`],
//! [`Preset`]) and pipe organs ([`Organ`], [`OrganPreset`], in
//! [`instrument::organ`] and [`preset::organ`]).
//!
//! The types say what the values are, in the physics' own terms: a hammer's
//! hardness over the keyboard is a [`Curve`] of the pitch named
//! `hammer.hardness`, not a field number. Values are final: whatever the
//! source data's version stored is resolved when the library is made, so
//! nothing here depends on where the data came from.
//!
//! Conventions:
//! - A value the engine needs is a plain field; a value an instrument may
//!   lack is an `Option` (absent from the RON file when `None`).
//! - Curves over the keyboard are evaluated at the key's pitch; the field's
//!   doc says when the axis is something else (velocity, partial index, ln f).
//! - Units are in the doc of each field (dB, s, Hz, linear gain).
//!
//! [`parameters`] addresses a preset's settings by the identifiers the app,
//! the plugin and hosts use, with the parameter table's ranges and text.
#![forbid(unsafe_code)]
pub mod curve;
mod error;
pub mod files;
pub mod finite;
pub mod instrument;
pub mod parameters;
pub mod preset;
pub mod room;
pub mod sample;
pub mod tables;
pub mod wav;

pub use curve::{Boundary, Curve, CurveError, Segment, interpolate, segment};
pub use error::{Error, Mismatch, ParameterError, WavError};
pub use files::{Library, ModelKind};
pub use finite::NotFinite;
pub use instrument::organ::Organ;
pub use instrument::{Instrument, InstrumentKind};
pub use preset::Preset;
pub use preset::organ::OrganPreset;
pub use room::{Room, RoomRef};
pub use sample::{Audio, Sample, SampleKind};
pub use tables::{CurveFamily, EqBand, KeyedCurve, KeyedTable};
