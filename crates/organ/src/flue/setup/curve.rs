//! Curve evaluation as the organ's setup reads the library's curves
//! (the trial's `Curve::eval` scalar paths, linear and geometric), and the
//! per-mode tables blended across keys (`KeyedCurves::evalAdd`).
//!
//! The library stores a curve as knots and one value per knot; how it is
//! read is the reader's choice: what happens outside the knots
//! ([`Boundary`]) and whether values between knots are interpolated
//! linearly or geometrically ([`Interpolation`]).

use library::{Boundary, Curve, CurveError, KeyedTable, Segment};

/// How values between knots are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interpolation {
    /// (1 − t)·v₀ + t·v₁, fused; t = 1 on a segment of at most 1e-30.
    Linear,
    /// v₀·(v₁/v₀)^t, and 0 when either value is 0. Used for the pipe's
    /// dimensions, which scale by ratios from key to key.
    Geometric,
}

/// A curve the setup cannot read: one the original asserts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CurveReadError {
    #[error("a curve with several values per knot was read as a scalar")]
    NotScalar,
    #[error("a curve without knots has not exactly one value")]
    BadConstant,
    #[error("a geometric curve has a segment of zero length")]
    ZeroSegment,
    #[error("a per-mode table has a curve without values or reaching past any mode")]
    BadTable,
}

/// Reads `curve` at `x`. The segment that holds `x` is the library's; a
/// curve without knots is its one value (0 for [`Boundary::ZeroOutside`]).
pub fn eval(curve: &Curve, x: f32, boundary: Boundary, interpolation: Interpolation) -> Result<f32, CurveReadError> {
    let (knots, values) = (&curve.knots, &curve.values);
    if knots.is_empty() {
        return if values.len() == 1 { Ok(curve.at_divided(x, boundary)) } else { Err(CurveReadError::BadConstant) };
    }
    if values.len() != knots.len() {
        return Err(CurveReadError::NotScalar);
    }
    let left = match curve.segment(x, boundary) {
        Segment::Value(v) => return Ok(v),
        Segment::From(left) => left,
    };
    match interpolation {
        Interpolation::Linear => Ok(curve.at_divided(x, boundary)),
        Interpolation::Geometric => {
            let (k0, k1) = (knots[left], knots[left + 1]);
            let (v0, v1) = (values[left], values[left + 1]);
            if k0 == k1 {
                return Err(CurveReadError::ZeroSegment);
            }
            if v0 == 0.0 || v1 == 0.0 {
                return Ok(0.0);
            }
            let t = (x - k0) / (k1 - k0);
            Ok(v0 * (v1 / v0).powf(t))
        }
    }
}

/// A linear curve held at its ends: how most of the stop's curves are read.
pub fn held(curve: &Curve, x: f32) -> Result<f32, CurveReadError> {
    eval(curve, x, Boundary::Clamp, Interpolation::Linear)
}

/// A geometric curve extended geometrically past its ends: the pipe's
/// radius, cut-up and windway.
pub fn geometric(curve: &Curve, x: f32) -> Result<f32, CurveReadError> {
    eval(curve, x, Boundary::Extrapolate, Interpolation::Geometric)
}

/// One value per mode (or harmonic) at the evaluation pitch: the library's
/// [`KeyedTable::add_at`] into a zeroed vector.
pub fn keyed(table: &KeyedTable, pitch: f32) -> Result<Vec<f32>, CurveReadError> {
    let mut out = Vec::new();
    table.add_at(pitch, &mut out).map_err(|e| match e {
        CurveError::NotScalar => CurveReadError::NotScalar,
        _ => CurveReadError::BadTable,
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve(knots: &[f32], values: &[f32]) -> Curve {
        Curve::new(knots.to_vec(), values.to_vec()).unwrap()
    }

    #[test]
    fn modes_at_the_ends() {
        let c = curve(&[0.0, 2.0], &[2.0, 6.0]);
        assert_eq!(held(&c, -1.0), Ok(2.0));
        assert_eq!(held(&c, 1.0), Ok(4.0));
        assert_eq!(eval(&c, 3.0, Boundary::Extrapolate, Interpolation::Linear), Ok(8.0));
        assert_eq!(eval(&c, 3.0, Boundary::ZeroOutside, Interpolation::Linear), Ok(0.0));
        assert_eq!(eval(&c, 2.0, Boundary::ZeroOutside, Interpolation::Linear), Ok(6.0));
        // One knot: zero below it, its value from it up.
        let one = curve(&[5.0], &[3.0]);
        assert_eq!(eval(&one, 4.0, Boundary::ZeroOutside, Interpolation::Linear), Ok(0.0));
        assert_eq!(eval(&one, 5.0, Boundary::ZeroOutside, Interpolation::Linear), Ok(3.0));
        assert_eq!(eval(&one, 6.0, Boundary::ZeroOutside, Interpolation::Linear), Ok(3.0));
        let g = curve(&[0.0, 1.0], &[1.0, 4.0]);
        assert_eq!(geometric(&g, 0.5), Ok(2.0));
        assert_eq!(geometric(&g, 2.0), Ok(16.0));
    }
}
