//! Piecewise-linear curves: knots `x₀ ≤ x₁ ≤ … ≤ xₙ₋₁` and, at each knot,
//! one value per component. A curve without knots is a constant (its one
//! row). Values are stored knot-major: `values[k·c + i]` is component `i`
//! at knot `k`.
use serde::{Deserialize, Serialize};

/// What a curve gives outside its knots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boundary {
    /// 0 outside `[x₀, xₙ₋₁]`.
    ZeroOutside,
    /// The end segments continue.
    Extrapolate,
    /// The end values hold.
    Clamp,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CurveError {
    /// The values are not a whole number of rows.
    #[error("the values are not a whole number of rows")]
    InvalidShape,
    /// A knot, value or query is not finite.
    #[error("a knot, value or query is not finite")]
    NonFinite,
    #[error("the knots are not sorted")]
    UnsortedKnots,
    /// A scalar was asked of a curve with several components.
    #[error("a scalar asked of a curve with several components")]
    NotScalar,
    #[error("the curve has no values")]
    EmptyValues,
    /// A per-partial table whose last knot is past any partial count.
    #[error("a per-partial table reaches past partial {max}", max = crate::tables::MAX_PARTIALS)]
    TooManyPartials,
}

/// Where a lookup falls: settled by the boundary, or on the segment from
/// knot `k` to `k + 1`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Segment {
    /// The value the boundary or a short curve gives.
    Value(f32),
    /// The left knot of the segment that holds `x`.
    From(usize),
}

/// A curve read from a file is checked as [`Curve::new`] checks it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(try_from = "Stored")]
pub struct Curve {
    pub knots: Vec<f32>,
    pub values: Vec<f32>,
}

/// A curve as a file holds it, before its checks.
#[derive(Deserialize)]
#[serde(rename = "Curve")]
struct Stored {
    knots: Vec<f32>,
    values: Vec<f32>,
}

impl TryFrom<Stored> for Curve {
    type Error = CurveError;

    fn try_from(stored: Stored) -> Result<Self, CurveError> {
        Curve::new(stored.knots, stored.values)
    }
}

impl Curve {
    /// A checked curve: finite knots and values, knots sorted, the values a
    /// whole number of rows.
    ///
    /// # Errors
    ///
    /// [`CurveError::NonFinite`] for a NaN or infinite knot or value,
    /// [`CurveError::InvalidShape`] when the values are not a whole number of
    /// rows (one row per knot), and [`CurveError::UnsortedKnots`] when a knot
    /// is lower than the one before it.
    pub fn new(knots: Vec<f32>, values: Vec<f32>) -> Result<Self, CurveError> {
        if knots.iter().chain(&values).any(|v| !v.is_finite()) {
            return Err(CurveError::NonFinite);
        }
        let rows = knots.len().max(1);
        if !values.len().is_multiple_of(rows) {
            return Err(CurveError::InvalidShape);
        }
        if knots.windows(2).any(|pair| pair[1] < pair[0]) {
            return Err(CurveError::UnsortedKnots);
        }
        Ok(Self { knots, values })
    }

    /// A constant.
    pub fn constant(value: f32) -> Self {
        Self { knots: Vec::new(), values: vec![value] }
    }

    /// Values per knot.
    pub fn components(&self) -> usize {
        self.values.len() / self.knots.len().max(1)
    }

    /// The single-component curve at `x`: `(1 − t)·v[k] + t·v[k + 1]` on the
    /// segment holding `x` (fused; a segment no longer than 1e-30 gives t = 1),
    /// outside the knots as `boundary` says.
    ///
    /// # Errors
    ///
    /// [`CurveError::NonFinite`] for an `x` that is NaN or infinite,
    /// [`CurveError::NotScalar`] for a curve with more than one value per
    /// knot, and [`CurveError::EmptyValues`] for a curve that holds no values.
    pub fn at(&self, x: f32, boundary: Boundary) -> Result<f32, CurveError> {
        if !x.is_finite() {
            return Err(CurveError::NonFinite);
        }
        if self.components() != 1 {
            return Err(CurveError::NotScalar);
        }
        if self.values.is_empty() {
            return Err(CurveError::EmptyValues);
        }
        Ok(self.at_divided(x, boundary))
    }

    /// [`Self::at`] unchecked, by [`interpolate`]; for curves the engine builds or has checked.
    /// A curve without values is 0.
    pub fn at_divided(&self, x: f32, boundary: Boundary) -> f32 {
        interpolate(&self.knots, &self.values, x, boundary)
    }

    /// Values present and all equal.
    pub fn is_constant(&self) -> bool {
        !self.values.is_empty() && self.values.iter().all(|&v| v == self.values[0])
    }

    /// Where `x` falls for a single-component lookup, by [`segment`].
    pub fn segment(&self, x: f32, boundary: Boundary) -> Segment {
        segment(&self.knots, &self.values, x, boundary)
    }

    /// Every component at `x`, the end rows holding outside the knots; the
    /// segment advances while `knot ≤ x`.
    ///
    /// # Errors
    ///
    /// [`CurveError::NonFinite`] for an `x` that is NaN or infinite, and
    /// [`CurveError::EmptyValues`] for a curve that holds no values.
    pub fn row_at(&self, x: f32) -> Result<Vec<f32>, CurveError> {
        if !x.is_finite() {
            return Err(CurveError::NonFinite);
        }
        let c = self.components();
        let count = self.knots.len();
        let row = |i: usize| self.values[i * c..(i + 1) * c].to_vec();
        if self.values.is_empty() {
            return Err(CurveError::EmptyValues);
        }
        if count == 0 {
            return Ok(self.values.clone());
        }
        if count < 2 || x <= self.knots[0] {
            return Ok(row(0));
        }
        if self.knots[count - 1] <= x {
            return Ok(row(count - 1));
        }
        let mut left = 0;
        while self.knots[left + 1] <= x {
            left += 1;
        }
        let lower = self.knots[left];
        let span = self.knots[left + 1] - lower;
        let t = if (span as f64) <= 1.0e-30 { 1.0 } else { (x - lower) / span };
        Ok((0..c).map(|i| (1.0 - t).mul_add(self.values[left * c + i], t * self.values[(left + 1) * c + i])).collect())
    }
}

/// Where `x` falls on a single-component curve through (`knots`, `values`): a value the boundary
/// or a short curve settles, or the left knot of the segment `[x[k], x[k + 1])` holding `x` (the
/// last segment at and beyond the last knot). A curve without knots is its first value (0 when
/// `values` is empty); one with a single knot is that value from the knot up, and below it as
/// `boundary` says.
pub fn segment(knots: &[f32], values: &[f32], x: f32, boundary: Boundary) -> Segment {
    let first_value = values.first().copied().unwrap_or(0.0);
    let count = knots.len().min(values.len());
    if count == 0 {
        return Segment::Value(if boundary == Boundary::ZeroOutside { 0.0 } else { first_value });
    }
    let (first, last) = (knots[0], knots[count - 1]);
    if boundary == Boundary::ZeroOutside && (x < first || (count > 1 && last < x)) {
        return Segment::Value(0.0);
    }
    if boundary == Boundary::Clamp && x <= first {
        return Segment::Value(first_value);
    }
    if boundary == Boundary::Clamp && last <= x {
        return Segment::Value(values[count - 1]);
    }
    if count == 1 {
        return Segment::Value(first_value);
    }
    if x <= first {
        return Segment::From(0);
    }
    if last <= x {
        return Segment::From(count - 2);
    }
    // The first segment whose right knot is beyond `x`, as the original walks them.
    Segment::From((0..count - 2).find(|&left| x < knots[left + 1]).unwrap_or(count - 2))
}

/// A single-component curve through (`knots`, `values`) at `x`: `(1 − t)·v[k] + t·v[k + 1]`
/// (fused) on the [`segment`] holding `x`, with `t = (x − x[k]) / span`, or 1 for a span of at
/// most 1e-30; outside the knots as `boundary` says.
pub fn interpolate(knots: &[f32], values: &[f32], x: f32, boundary: Boundary) -> f32 {
    let left = match segment(knots, values, x, boundary) {
        Segment::Value(value) => return value,
        Segment::From(left) => left,
    };
    let lower = knots[left];
    let span = knots[left + 1] - lower;
    let t = if (span as f64) <= 1.0e-30 { 1.0 } else { (x - lower) / span };
    (1.0 - t).mul_add(values[left], t * values[left + 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve(knots: &[f32], values: &[f32]) -> Curve {
        Curve::new(knots.to_vec(), values.to_vec()).unwrap()
    }

    #[test]
    fn rows_and_interpolation() {
        let c = curve(&[21.0, 36.0, 108.0], &[0.0, 1.0, 2.0, 3.0, 4.0, 8.0]);
        assert_eq!(c.components(), 2);
        assert_eq!(c.row_at(10.0), Ok(vec![0.0, 1.0]));
        assert_eq!(c.row_at(72.0), Ok(vec![3.0, 5.5]));
        assert_eq!(c.row_at(200.0), Ok(vec![4.0, 8.0]));
        assert_eq!(curve(&[], &[0.0, 0.5, 1.0]).row_at(60.0), Ok(vec![0.0, 0.5, 1.0]));
        assert_eq!(curve(&[], &[3.0, 5.0]).at(69.0, Boundary::Clamp), Err(CurveError::NotScalar));
    }

    #[test]
    fn boundaries() {
        let c = curve(&[0.0, 2.0], &[2.0, 6.0]);
        assert_eq!(c.at(1.0, Boundary::Clamp), Ok(4.0));
        assert_eq!(c.at(-1.0, Boundary::ZeroOutside), Ok(0.0));
        assert_eq!(c.at(2.0, Boundary::ZeroOutside), Ok(6.0));
        assert_eq!(c.at(3.0, Boundary::Clamp), Ok(6.0));
        assert_eq!(c.at(3.0, Boundary::Extrapolate), Ok(8.0));
        let constant = Curve::constant(1.1);
        assert_eq!(constant.at(69.0, Boundary::Clamp), Ok(1.1));
        assert_eq!(constant.at(69.0, Boundary::ZeroOutside), Ok(0.0));
        let repeated = curve(&[2.0, 2.0], &[5.0, 9.0]);
        assert_eq!(repeated.at(2.0, Boundary::Extrapolate), Ok(9.0));
        assert_eq!(repeated.at(2.0, Boundary::Clamp), Ok(5.0));
    }

    #[test]
    fn malformed_curves_are_refused() {
        assert_eq!(Curve::new(vec![0.0, 1.0], vec![2.0, 3.0, 4.0]), Err(CurveError::InvalidShape));
        assert_eq!(Curve::new(vec![1.0, 0.0], vec![2.0, 3.0]), Err(CurveError::UnsortedKnots));
        assert_eq!(Curve::new(vec![0.0], vec![f32::NAN]), Err(CurveError::NonFinite));
    }

    #[test]
    fn ron_round_trip_is_exact() {
        let c = curve(&[21.0, 60.5, 108.0], &[0.1, 1.0e-7, std::f32::consts::PI]);
        let text = ron::to_string(&c).unwrap();
        assert_eq!(ron::from_str::<Curve>(&text).unwrap(), c);
    }
}
