//! Filter design: least-squares FIRs ([`firls`]), the Kaiser and Hamming
//! windows ([`window`]), the parametric equalizer's band kinds with their biquad design
//! ([`eq`]), and the Butterworth low-pass and shelf ([`butterworth`]).

pub mod butterworth;
pub mod cookbook;
pub mod eq;
pub mod firls;
pub mod window;
