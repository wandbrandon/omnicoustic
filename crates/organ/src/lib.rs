//! The organ engine: the 2.1.2 trial's modelled pipes, ported from the
//! original machine code. The per-sample and per-block signal code is
//! checked against the original bit for bit; the set-up numerics (the
//! autotunes' linear algebra, the bore's eigen solve and Bessel functions)
//! run on faer, complex-bessel, realfft and num-complex and are checked
//! within stated tolerances and by the refactor gate's audibility score
//! (research/organ/notes/flue-port.md lists each function and its proof).
//!
//! * [`reed`]: the reed pipe: the tongue, the bore and the closure grains.
//! * [`flue`]: the flue pipe voice: per sample the jet, the modes and the
//!   output; per block the wind, the excitation and the output stage.
//! * [`generator`]: one sounding pipe as the engine drives it, with
//!   [`swell`] (the swell box's filter) and [`delay_line`] (the division
//!   lines the pipes are summed into).
//! * [`filter_bank`], [`decimator`], [`audio`]: the block filters, the
//!   oversampling decimators and the block buffers.
//! * [`ramp`]: the S-curve output gains; [`table`]: the table-driven jet's
//!   piecewise-linear tables.
//! * [`solve`]: the set-up solvers' dense linear algebra and DFT tables.
//! * [`engine`]: the engine around the pipes, from MIDI to audio out.

#![forbid(unsafe_code)]

/// The crate's interface: the engine, its actions and its setup.
pub mod engine;

// The parts under the engine. They are public for the oracle tests
// (`tests/oracle_*`), which compare them with the original one function at
// a time; nothing outside this crate uses them.
#[doc(hidden)]
pub mod audio;
#[doc(hidden)]
pub mod decimator;
#[doc(hidden)]
pub mod delay_line;
#[doc(hidden)]
pub mod filter_bank;
#[doc(hidden)]
pub mod flue;
#[doc(hidden)]
pub mod generator;
#[doc(hidden)]
pub mod libc_rand;
#[doc(hidden)]
pub mod ramp;
#[doc(hidden)]
pub mod reed;
pub(crate) mod shared;
#[doc(hidden)]
pub mod solve;
#[doc(hidden)]
pub mod swell;
#[doc(hidden)]
pub mod table;
