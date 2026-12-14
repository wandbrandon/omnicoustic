//! The bounce pool's generator: [`dsp::rng::Xorshift128`] from a fixed
//! state, its draws centred.
use dsp::rng::Xorshift128;

/// The bounce pool's state (x, y, z, w) at start.
pub(crate) const BOUNCE_SEED: Xorshift128 = Xorshift128([0x002c_ebcd, 0x3087_0c82, 0x7ddc_1f93, 0x670a_6bd0]);

/// The next draw as uint · 2^-32 (`ucvtf #32`), in double minus ½.
pub(crate) fn centred(rng: &mut Xorshift128) -> f64 {
    rng.centred_f64()
}
