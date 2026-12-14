//! The dense linear algebra and harmonic tables the pipes' set-up solvers
//! share (the flue's and the reed's autotune).
//!
//! * [`dense`]: the solution of a square linear system (faer's).
//! * [`harmonic`]: the analysis and synthesis tables over one period of
//!   128 samples, for 1 to 30 harmonics.

pub mod dense;
pub mod harmonic;

pub use dense::solve_linear;
pub use harmonic::{HarmonicDft, PERIOD_SAMPLES, harmonic_dft};
