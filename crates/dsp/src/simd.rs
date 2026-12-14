//! The SIMD level the kernels run at.
//!
//! Kernels are written once, generic over `fearless_simd`'s [`Simd`]
//! token, and entered through `fearless_simd::dispatch!` with [`level`].
//! Their state is stored as plain arrays (`[f32; 4]`, `[f32; 8]`), which a
//! kernel loads into vectors at its level and stores back.
//!
//! [`Simd`]: fearless_simd::Simd
use fearless_simd::Level;

/// The best level this CPU offers. It is detected on the first call and
/// cached (by `fearless_simd`, on x86); on other targets it is fixed at
/// compile time. Every kernel entry takes its level from
/// here.
#[inline]
pub fn level() -> Level {
    Level::new()
}
