//! Second-order sections of the RBJ audio-EQ cookbook, designed in double:
//! `b` the numerator b₀ b₁ b₂ and `a` the denominator a₁ a₂ over a₀ = 1, as
//! [`super::butterworth`] gives them.
//!
//! Every shape is an analog prototype `H(s)`, with `s` normalised so the
//! corner is at 1, through the bilinear transform that maps `s = j` to `ω`
//! radians per sample. With `α = sin(ω)/(2Q)` and, for the shapes with a
//! gain, `A = 10^(gain/40)`.
//!
//! [`super::eq::design`] works the same equations in single precision, as
//! the piano's stored equaliser bands need them; this is the form for new
//! code.
use crate::math::db_to_gain_f64;
use num_complex::Complex64;

/// A section's numerator and denominator.
pub type Coefficients = ([f64; 3], [f64; 2]);

/// What a section does to the spectrum.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// `H(s) = 1 / (s² + s/Q + 1)`.
    LowPass,
    /// `H(s) = s² / (s² + s/Q + 1)`.
    HighPass,
    /// `H(s) = (s/Q) / (s² + s/Q + 1)`: unity at the centre.
    BandPass,
    /// `H(s) = (s² + s·A/Q + 1) / (s² + s/(A·Q) + 1)`: the gain at the
    /// centre, unity far from it.
    Peak { gain_db: f64 },
    /// The gain below the corner, unity above.
    LowShelf { gain_db: f64 },
    /// The gain above the corner, unity below.
    HighShelf { gain_db: f64 },
}

/// The section of `shape` at `w` radians per sample with quality `q`.
#[must_use]
pub fn design(shape: Shape, w: f64, q: f64) -> Coefficients {
    let (sin, cos) = w.sin_cos();
    let alpha = sin / (2.0 * q);
    let resonator = [1.0 + alpha, -2.0 * cos, 1.0 - alpha];
    let (b, a) = match shape {
        Shape::LowPass => ([0.5 * (1.0 - cos), 1.0 - cos, 0.5 * (1.0 - cos)], resonator),
        Shape::HighPass => ([0.5 * (1.0 + cos), -(1.0 + cos), 0.5 * (1.0 + cos)], resonator),
        Shape::BandPass => ([alpha, 0.0, -alpha], resonator),
        Shape::Peak { gain_db } => {
            let g = db_to_gain_f64(0.5 * gain_db);
            ([1.0 + alpha * g, -2.0 * cos, 1.0 - alpha * g], [1.0 + alpha / g, -2.0 * cos, 1.0 - alpha / g])
        }
        Shape::LowShelf { gain_db } => shelf(db_to_gain_f64(0.5 * gain_db), alpha, cos),
        // The high shelf is the low shelf mirrored about a quarter of the
        // rate: z → −z, which is cos → −cos and a sign on the odd terms.
        Shape::HighShelf { gain_db } => {
            let (b, a) = shelf(db_to_gain_f64(0.5 * gain_db), alpha, -cos);
            ([b[0], -b[1], b[2]], [a[0], -a[1], a[2]])
        }
    };
    (b.map(|v| v / a[0]), [a[1] / a[0], a[2] / a[0]])
}

/// The low shelf before normalisation, with `β = 2√A·α`:
/// `H(s) = A·(s² + (√A/Q)·s + A) / (A·s² + (√A/Q)·s + 1)`.
fn shelf(g: f64, alpha: f64, cos: f64) -> ([f64; 3], [f64; 3]) {
    let beta = 2.0 * g.sqrt() * alpha;
    let (up, down) = (g + 1.0, g - 1.0);
    (
        [g * (up - down * cos + beta), 2.0 * g * (down - up * cos), g * (up - down * cos - beta)],
        [up + down * cos + beta, -2.0 * (down + up * cos), up + down * cos - beta],
    )
}

/// `H(e^{jw})` of a section at `w` radians per sample.
#[must_use]
pub fn response((b, a): Coefficients, w: f64) -> Complex64 {
    let z = |n: f64| Complex64::from_polar(1.0, -w * n);
    (z(0.0) * b[0] + z(1.0) * b[1] + z(2.0) * b[2]) / (z(0.0) + z(1.0) * a[0] + z(2.0) * a[1])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn db(section: Coefficients, w: f64) -> f64 {
        20.0 * response(section, w).norm().log10()
    }

    #[test]
    fn the_passes_are_q_at_their_corner() {
        for shape in [Shape::LowPass, Shape::HighPass] {
            let h = response(design(shape, 0.3, 1.7), 0.3).norm();
            assert!((h - 1.7).abs() < 1e-9, "{shape:?}: {h}");
        }
        assert!((response(design(Shape::LowPass, 0.3, 1.7), 0.0).norm() - 1.0).abs() < 1e-12);
        assert!((response(design(Shape::HighPass, 0.3, 1.7), PI).norm() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn the_band_pass_is_unity_at_its_centre() {
        let section = design(Shape::BandPass, 0.01, 3.0);
        assert!((response(section, 0.01).norm() - 1.0).abs() < 1e-9);
        assert!(response(section, 0.0).norm() < 1e-9);
    }

    #[test]
    fn the_peak_has_its_gain_at_the_centre_only() {
        let section = design(Shape::Peak { gain_db: -3.5 }, 0.2, 0.72);
        assert!((db(section, 0.2) + 3.5).abs() < 1e-9);
        assert!(db(section, 0.0).abs() < 1e-9);
        assert!(db(section, PI).abs() < 1e-9);
    }

    #[test]
    fn the_shelves_run_between_unity_and_their_gain() {
        let low = design(Shape::LowShelf { gain_db: -3.2 }, 0.1, 0.8);
        assert!((db(low, 0.0) + 3.2).abs() < 1e-9);
        assert!(db(low, PI).abs() < 1e-9);
        let high = design(Shape::HighShelf { gain_db: 6.0 }, 0.5, 0.76);
        assert!(db(high, 0.0).abs() < 1e-9);
        assert!((db(high, PI) - 6.0).abs() < 1e-9);
        // Half the gain, in dB, at the corner.
        assert!((db(high, 0.5) - 3.0).abs() < 1e-9);
    }
}
