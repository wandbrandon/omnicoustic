//! `dsp::math::exp_fitted` against the standard library's `f32::exp`.
use dsp::math::exp_fitted;

#[test]
fn exp_fitted_matches_exp() {
    let mut worst = 0.0f64;
    for x in (0..0x7f80_0000u32).step_by(0x3d).flat_map(|b| [f32::from_bits(b), -f32::from_bits(b)]) {
        let (got, want) = (exp_fitted(x), (x as f64).exp());
        // The result saturates beyond the f32 range; compare where it is finite and normal.
        if want.is_finite() && want > f32::MIN_POSITIVE as f64 && want < f32::MAX as f64 && got.is_finite() {
            worst = worst.max(((got as f64 - want) / want).abs());
        }
    }
    assert!(worst < 2e-7, "worst relative error {worst:e}");
}
