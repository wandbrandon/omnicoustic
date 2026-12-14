//! General numerics with no instrument knowledge, shared by `physics`,
//! `effects` and the crates above them.
//!
//! * [`signal`]: the circular buffer, the parameter ramps, the one-pole
//!   section and the ramped block helpers.
//! * [`math`]: decibels and gains, lerps and smoothsteps, the NaN-aware selects, the ordered
//!   sum, continued fractions, and the calls whose rounding must not change.
//! * [`rng`]: the xorshift128 generator and its seeding.
//! * [`design`]: filter design: least squares FIRs, windows, the band
//!   design.
//! * [`resample`]: the polyphase resampler and the 4× oversampler.
//! * [`numeric`]: the tie-stable sort, complex numbers and polynomial roots.
//! * [`simd`]: the SIMD level the vector kernels run at.
#![forbid(unsafe_code)]

pub mod design;
pub mod math;
pub mod numeric;
pub mod resample;
pub mod rng;
pub mod signal;
pub mod simd;
