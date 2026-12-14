//! Butterworth sections by the bilinear transform, as coefficients in double: `b` the numerator
//! b₀ b₁ b₂ and `a` the denominator a₁ a₂ over a₀ = 1. With `k = tan(f·π/2)` for a corner `f`
//! over Nyquist (at most 0.95) and `a = k√2`, the Butterworth denominator is `k² + a + 1`.
use crate::math::db_to_gain_f64;
use std::f64::consts::{FRAC_PI_2, SQRT_2};

/// A section's numerator and denominator.
type Coefficients = ([f64; 3], [f64; 2]);

/// The low-pass at `f` over Nyquist: unity at DC, a second-order roll-off above.
pub fn lowpass(f: f64) -> Coefficients {
    let k = (f.min(0.95) * FRAC_PI_2).tan();
    let k2 = k * k;
    let d = k2 + (k * SQRT_2 + 1.0);
    ([k2 / d, (k + k) * k / d, k2 / d], [(k2 - 1.0) * 2.0 / d, (k2 + (1.0 - k * SQRT_2)) / d])
}

/// The high shelf of `gain_db` (clamped to [−400, 40]) at `f` over Nyquist: unity at DC and the
/// gain 10^(gain_db/20) above the corner, with a Butterworth slope between.
pub fn high_shelf(gain_db: f64, f: f64) -> Coefficients {
    let k = (f.min(0.95) * FRAC_PI_2).tan();
    let gain_db = gain_db.clamp(-400.0, 40.0);
    let a = k * SQRT_2;
    let k2 = k * k;
    let g = db_to_gain_f64(gain_db * 0.5);
    let g2 = g * g;
    if gain_db < 0.0 {
        let d = 1.0 / (k2 + (a + 1.0));
        (
            [(k2 + (g2 + a * g)) * d, (k2 - g2) * 2.0 * d, (k2 + (g2 - a * g)) * d],
            [(k2 - 1.0) * 2.0 * d, (k2 + (1.0 - a)) * d],
        )
    } else {
        let d = 1.0 / (k2 * g2 + a * g + 1.0);
        (
            [g2 * (k2 + (a + 1.0)) * d, g2 * ((k2 - 1.0) * 2.0) * d, g2 * (k2 + (1.0 - a)) * d],
            [(k2 * g2 - 1.0) * 2.0 * d, (1.0 - a * g + k2 * g2) * d],
        )
    }
}

/// The low shelf of −`gain_db`: the high shelf of `gain_db` with its numerator scaled by
/// 10^(−gain_db/20) (rounded to `f32`), so the gain is unity above the corner.
pub fn low_shelf(gain_db: f64, f: f64) -> Coefficients {
    let (b, a) = high_shelf(gain_db, f);
    let scale = db_to_gain_f64(-gain_db) as f32 as f64;
    (b.map(|v| v * scale), a)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// |H| at `w` radians per sample.
    fn magnitude((b, a): Coefficients, w: f64) -> f64 {
        let z = |n: f64| num_complex::Complex64::from_polar(1.0, -w * n);
        let num = z(0.0) * b[0] + z(1.0) * b[1] + z(2.0) * b[2];
        let den = z(0.0) + z(1.0) * a[0] + z(2.0) * a[1];
        (num / den).norm()
    }

    #[test]
    fn the_low_pass_is_half_a_power_at_its_corner() {
        let h = magnitude(lowpass(0.25), 0.25 * std::f64::consts::PI);
        assert!((h * h - 0.5).abs() < 1e-9, "{h}");
    }

    #[test]
    fn the_high_shelf_runs_from_unity_to_its_gain() {
        let shelf = high_shelf(-12.0, 0.3);
        assert!((magnitude(shelf, 1e-6) - 1.0).abs() < 1e-6);
        assert!((magnitude(shelf, std::f64::consts::PI) - 10f64.powf(-12.0 / 20.0)).abs() < 1e-6);
        let boost = high_shelf(12.0, 0.3);
        assert!((magnitude(boost, std::f64::consts::PI) - 10f64.powf(12.0 / 20.0)).abs() < 1e-6);
    }

    #[test]
    fn the_low_shelf_is_unity_above_its_corner() {
        let shelf = low_shelf(6.0, 0.3);
        assert!((magnitude(shelf, std::f64::consts::PI) - 1.0).abs() < 1e-6);
    }
}
