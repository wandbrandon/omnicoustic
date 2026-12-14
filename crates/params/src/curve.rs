//! Normalized ⇄ value curves: each maps a control position `n ∈ [0, 1]` to a
//! parameter value and back, and checks itself when built.
//!
//! The arithmetic follows the original operation by operation: a fused
//! multiply-add is `mul_add` (one rounding), widening to `f64` is kept, and
//! comparisons keep its NaN behaviour (an unordered comparison can take
//! either branch).
//!
//! `logf`, `powf` and `pow` are the system libm's; on macOS Rust's
//! `f32::ln`, `f32::powf` and `f64::powf` lower to the same functions.

use dsp::math::{maxss, minss};

/// Curve as declared in the parameter table (constructor arguments).
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub enum CurveSpec {
    /// The power law with `mid = (min + max) / 2` and no linear part, which
    /// always reduces to exponent 1.
    Linear { min: f32, max: f32 },
    /// The power law: `f(n) = min + linear·n + (max − min − linear)·nᵖ`,
    /// with `p` chosen so that `f(½) = mid`.
    Pow { min: f32, mid: f32, max: f32, linear: f32 },
    /// The signed power law: `Pow(0, mid, max, linear)` mirrored about
    /// `n = ½`, so the range is `[−max, max]`.
    SignedPow { mid: f32, max: f32, linear: f32 },
    /// The log curve: `f(n) = min (max/min)ⁿ`.
    Log { min: f32, max: f32 },
    /// The discrete curve: `n` picks one of the listed values.
    Discrete(Vec<f32>),
    /// The piecewise linear curve through `(normalized, value)` knots.
    PiecewiseLinear(Vec<(f32, f32)>),
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CurveError {
    /// `param_interpolators.cc` assertion line that would fire.
    #[error("param_interpolators.cc assertion at line {0}")]
    Assertion(u32),
}

/// A constructed interpolator.
#[derive(Debug, Clone, PartialEq)]
pub enum Interpolator {
    Pow(PowCurve),
    SignedPow(PowCurve),
    Log(LogCurve),
    Discrete(DiscreteCurve),
    PiecewiseLinear(PiecewiseCurve),
}

impl CurveSpec {
    /// Builds the interpolator this spec describes, checking it as it goes.
    ///
    /// # Errors
    ///
    /// A curve whose arguments fail its checks: a power law whose exponent is not finite, a log
    /// curve whose `max` is not above `min`, a discrete curve with no values, a piecewise curve
    /// whose knots do not start at 0, end at 1, increase in position and run monotonically in
    /// value, or a curve that fails [`Interpolator::self_check`].
    pub fn build(&self) -> Result<Interpolator, CurveError> {
        let i = match *self {
            CurveSpec::Linear { min, max } => Interpolator::Pow(PowCurve::new(min, (min + max) * 0.5, max, 0.0)?),
            CurveSpec::Pow { min, mid, max, linear } => Interpolator::Pow(PowCurve::new(min, mid, max, linear)?),
            CurveSpec::SignedPow { mid, max, linear } => Interpolator::SignedPow(PowCurve::new(0.0, mid, max, linear)?),
            CurveSpec::Log { min, max } => Interpolator::Log(LogCurve::new(min, max)?),
            CurveSpec::Discrete(ref values) => Interpolator::Discrete(DiscreteCurve::new(values)?),
            CurveSpec::PiecewiseLinear(ref points) => Interpolator::PiecewiseLinear(PiecewiseCurve::new(points)?),
        };
        i.self_check()?;
        Ok(i)
    }
}

impl Interpolator {
    pub fn min(&self) -> f32 {
        match self {
            Interpolator::Pow(c) => c.min,
            Interpolator::SignedPow(c) => -c.max,
            Interpolator::Log(c) => c.min,
            Interpolator::Discrete(c) => c.min,
            Interpolator::PiecewiseLinear(c) => c.min,
        }
    }

    pub fn max(&self) -> f32 {
        match self {
            Interpolator::Pow(c) | Interpolator::SignedPow(c) => c.max,
            Interpolator::Log(c) => c.max,
            Interpolator::Discrete(c) => c.max,
            Interpolator::PiecewiseLinear(c) => c.max,
        }
    }

    /// Maps a parameter value to its control position in `[0, 1]`.
    ///
    /// # Errors
    ///
    /// A power law that cannot be inverted: a range that is not positive, a linear part with an
    /// exponent of 1 or less, a value that is not a number, or a Newton solve that does not land
    /// back on `value`.
    pub fn to_normalized(&self, value: f32) -> Result<f32, CurveError> {
        match self {
            Interpolator::Pow(c) => c.to_normalized(value),
            Interpolator::SignedPow(c) => {
                if value < 0.0 {
                    Ok((1.0 - c.to_normalized(-value)?) * 0.5)
                } else {
                    Ok((c.to_normalized(value)? + 1.0) * 0.5)
                }
            }
            Interpolator::Log(c) => Ok(c.to_normalized(value)),
            Interpolator::Discrete(c) => Ok(c.to_normalized(value)),
            Interpolator::PiecewiseLinear(c) => Ok(c.to_normalized(value)),
        }
    }

    /// Maps a control position in `[0, 1]` to the parameter value.
    ///
    /// # Errors
    ///
    /// A discrete curve whose rounded index falls outside its list of values, which only a
    /// `normalized` that is not a number can cause.
    pub fn from_normalized(&self, normalized: f32) -> Result<f32, CurveError> {
        Ok(match self {
            Interpolator::Pow(c) => c.from_normalized(normalized),
            Interpolator::SignedPow(c) => {
                let d = normalized as f64 - 0.5;
                let t = (d + d) as f32;
                if t < 0.0 { -c.from_normalized(-t) } else { c.from_normalized(t) }
            }
            Interpolator::Log(c) => c.from_normalized(normalized),
            Interpolator::Discrete(c) => c.from_normalized(normalized)?,
            Interpolator::PiecewiseLinear(c) => c.from_normalized(normalized),
        })
    }

    /// Run by every constructor.
    ///
    /// # Errors
    ///
    /// A power law with a linear part and an exponent below 1, which is not monotonic, or a
    /// discrete curve whose value does not survive a round trip through its control position.
    pub fn self_check(&self) -> Result<(), CurveError> {
        match self {
            Interpolator::Pow(c) => c.self_check(),
            Interpolator::SignedPow(c) => c.self_check(),
            Interpolator::Log(_) | Interpolator::PiecewiseLinear(_) => Ok(()),
            Interpolator::Discrete(c) => c.self_check(),
        }
    }
}

/// The power law `f(n) = min + linear·n + (max − min − linear)·nᵖ`, with
/// `p = log₂((max − min − linear) / (mid − min − linear/2))` so `f(½) = mid`.
#[derive(Debug, Clone, PartialEq)]
pub struct PowCurve {
    pub(crate) min: f32,
    pub(crate) mid: f32,
    pub(crate) max: f32,
    /// The exponent `p`; snapped to 1 within 1e-5.
    pub(crate) exponent: f32,
    /// Slope of the linear part, limited to 0.95 (mid − min).
    pub(crate) linear: f32,
}

impl PowCurve {
    /// Builds the power law through `min`, `mid` and `max`, with `linear` limited to 95% of
    /// `mid - min`.
    ///
    /// # Errors
    ///
    /// A `min`, `mid`, `max` and `linear` that give an exponent that is not finite, such as `mid`
    /// outside the range or a range of zero.
    pub fn new(min: f32, mid: f32, max: f32, linear: f32) -> Result<Self, CurveError> {
        let linear = minss((mid - min) * 0.95, linear);
        let ratio = ((max - min) - linear) / linear.mul_add(-0.5, mid - min);
        let mut exponent = ratio.ln() / std::f32::consts::LN_2;
        if (((exponent - 1.0f32).abs()) as f64) < 1e-5 {
            exponent = 1.0;
        }
        if !(exponent as f64).is_finite() {
            return Err(CurveError::Assertion(0x9b));
        }
        Ok(PowCurve { min, mid, max, exponent, linear })
    }

    pub fn from_normalized(&self, n: f32) -> f32 {
        if self.exponent == 1.0 {
            return n.mul_add(self.max - self.min, self.min);
        }
        if n < 0.0 {
            return n.mul_add(self.linear, self.min);
        }
        let curved = n.powf(self.exponent).mul_add((self.max - self.min) - self.linear, self.min);
        n.mul_add(self.linear, curved)
    }

    /// Inverse of `from_normalized`; with a linear part it is solved by
    /// Newton iteration.
    ///
    /// # Errors
    ///
    /// A range that is not positive, a linear part without an exponent above 1, a value that is
    /// not a number, or a Newton solve that diverges or does not land back on `v`.
    pub fn to_normalized(&self, v: f32) -> Result<f32, CurveError> {
        let range = self.max - self.min;
        if !((range as f64) > 1e-10) {
            return Err(CurveError::Assertion(0xba));
        }
        if self.exponent == 1.0 {
            return Ok((((v - self.min) / range) as f64) as f32);
        }
        if self.min > v {
            return Ok(0.0);
        }
        if v > self.max {
            return Ok(1.0);
        }
        if self.linear == 0.0 {
            return Ok(((v - self.min) / range).powf(1.0 / self.exponent));
        }
        if !(self.exponent > 1.0) {
            return Err(CurveError::Assertion(0xc5));
        }
        // Only an unordered `v` reaches this (`b.hi`).
        if !(v <= self.max) {
            return Err(CurveError::Assertion(0xc6));
        }
        if !(self.linear > 0.0) {
            return Err(CurveError::Assertion(0xc7));
        }
        let start = ((v - self.min) / range).powf(1.0 / self.exponent) + self.linear;
        let mut x = start as f64;
        let mut small = 0;
        let mut iterations = 0;
        loop {
            let e = self.linear;
            let p = self.exponent;
            let de = e as f64;
            let pw = x.powf(p as f64);
            let mut slope = de;
            if x > 0.0 {
                slope = ((((self.max - self.min) - e) * p) as f64) * pw / x + de;
            }
            let value = x.mul_add(de, pw.mul_add(((self.max - self.min) - e) as f64, self.min as f64));
            if !x.is_finite() {
                return Err(CurveError::Assertion(0xcf));
            }
            if !(slope > 0.0) {
                return Err(CurveError::Assertion(0xd0));
            }
            let step = (v as f64 - value) / slope;
            let magnitude = step.abs();
            // A NaN stays NaN, and the next pass refuses it.
            x = (step + x).clamp(0.0, 1.0);
            if 1e-7 > magnitude {
                small += 1;
            } else {
                small = 0;
            }
            if 1e-8 > magnitude || small > 3 {
                break;
            }
            iterations += 1;
            if iterations >= 100 {
                break;
            }
        }
        let back = self.from_normalized(x as f32);
        if !((self.max as f64) * 1e-6 > ((back - v).abs()) as f64) {
            return Err(CurveError::Assertion(0xda));
        }
        Ok(x as f32)
    }

    /// A linear part needs `exponent ≥ 1`, or the curve is not monotonic.
    fn self_check(&self) -> Result<(), CurveError> {
        if self.exponent < 1.0 && self.linear != 0.0 {
            return Err(CurveError::Assertion(0xa9));
        }
        Ok(())
    }
}

/// The log curve `f(n) = min (max/min)ⁿ`.
#[derive(Debug, Clone, PartialEq)]
pub struct LogCurve {
    pub(crate) min: f32,
    pub(crate) max: f32,
    /// `1 / ln(max / min)`.
    pub(crate) inverse_log_range: f32,
}

impl LogCurve {
    /// Builds the log curve from `min` to `max`.
    ///
    /// # Errors
    ///
    /// A `max` that is not above `min`.
    pub fn new(min: f32, max: f32) -> Result<Self, CurveError> {
        if !(((max - min) as f64) > 1e-10) {
            return Err(CurveError::Assertion(0x111));
        }
        Ok(LogCurve { min, max, inverse_log_range: 1.0 / (max / min).ln() })
    }

    /// `ln(v/min) / ln(max/min)`; zero is read as `min`.
    pub fn to_normalized(&self, mut v: f32) -> f32 {
        if v == 0.0 {
            v = self.min;
        }
        if v == self.min {
            return 0.0;
        }
        (v / self.min).ln() * self.inverse_log_range
    }

    /// `n` is clamped to `[0, ln(10³⁰) / ln(max/min)]` (the constant is
    /// ln 10³⁰ as an `f32`), not to 1.
    pub fn from_normalized(&self, n: f32) -> f32 {
        let ceiling = self.inverse_log_range * 69.07755_f32;
        let n = maxss(0.0, n);
        let n = minss(ceiling, n);
        (self.max / self.min).powf(n) * self.min
    }
}

/// The discrete curve: value `i` of `n` sits at `i / (n − 1)`.
#[derive(Debug, Clone, PartialEq)]
pub struct DiscreteCurve {
    pub(crate) values: Vec<f32>,
    pub(crate) min: f32,
    pub(crate) max: f32,
}

impl DiscreteCurve {
    /// Builds the discrete curve over `values`, in the order given.
    ///
    /// # Errors
    ///
    /// An empty list of values.
    pub fn new(values: &[f32]) -> Result<Self, CurveError> {
        let first = *values.first().ok_or(CurveError::Assertion(0x15f))?;
        let (mut min, mut max) = (first, first);
        for &v in values {
            min = minss(v, min);
            max = maxss(v, max);
        }
        Ok(DiscreteCurve { values: values.to_vec(), min, max })
    }

    /// Index of the nearest value (first wins ties) over `n − 1`.
    pub fn to_normalized(&self, v: f32) -> f32 {
        let n = self.values.len();
        let mut best = 0usize;
        for i in 1..n {
            // A later value wins only when strictly nearer.
            if (self.values[best] - v).abs() > (self.values[i] - v).abs() {
                best = i;
            }
        }
        if n > 1 { best as i32 as f32 / (n - 1) as f32 } else { 0.0 }
    }

    /// `(n − 1)·clamp(x)` rounded half away from zero.
    ///
    /// # Errors
    ///
    /// An index outside the list, which only an `x` that is not a number can cause.
    pub fn from_normalized(&self, x: f32) -> Result<f32, CurveError> {
        let x = if x < 0.0 { 0.0 } else { minss(1.0, x) };
        let n = self.values.len();
        let i = (x * (n - 1) as f32).round() as i32;
        if i < 0 || i as usize >= n {
            return Err(CurveError::Assertion(0x16a));
        }
        Ok(self.values[i as usize])
    }

    /// Every value must survive a round trip.
    fn self_check(&self) -> Result<(), CurveError> {
        for &v in &self.values {
            if self.from_normalized(self.to_normalized(v))? != v {
                return Err(CurveError::Assertion(0x17a));
            }
        }
        Ok(())
    }
}

/// The piecewise linear curve: the forward knots `(n, value)` and the
/// inverse knots `(value, n)`, both evaluated by `evaluate`.
#[derive(Debug, Clone, PartialEq)]
pub struct PiecewiseCurve {
    pub(crate) forward: Vec<(f32, f32)>,
    pub(crate) inverse: Vec<(f32, f32)>,
    /// Forward curve at 0, clamped.
    pub(crate) min: f32,
    /// Forward curve at 1, clamped.
    pub(crate) max: f32,
}

/// How `evaluate` treats `x` outside the knots.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Boundary {
    /// Extend the end segments.
    Extrapolate,
    /// Hold the end values.
    Clamp,
}

impl PiecewiseCurve {
    /// Builds the piecewise linear curve through `points`.
    ///
    /// # Errors
    ///
    /// Knots that [`PiecewiseCurve::from_points`] rejects.
    pub fn new(points: &[(f32, f32)]) -> Result<Self, CurveError> {
        Self::from_points(points.to_vec())
    }

    /// The knots must start at 0, end at 1, increase in `x` and be monotonic in value.
    ///
    /// # Errors
    ///
    /// No knots, a first knot that is not at 0, a last knot that is not at 1, knots whose
    /// positions do not increase, or values that are not strictly monotonic.
    pub fn from_points(points: Vec<(f32, f32)>) -> Result<Self, CurveError> {
        if points.is_empty() {
            return Err(CurveError::Assertion(300));
        }
        if points[0].0 != 0.0 {
            return Err(CurveError::Assertion(0x12d));
        }
        if points[points.len() - 1].0 != 1.0 {
            return Err(CurveError::Assertion(0x12e));
        }
        let min = evaluate(&points, 0.0, Boundary::Clamp);
        let max = evaluate(&points, 1.0, Boundary::Clamp);
        let mut inverse: Vec<(f32, f32)> = Vec::with_capacity(points.len());
        for (i, &(x, y)) in points.iter().enumerate() {
            // Sorted by value; equal keys keep insertion order.
            let at = inverse.iter().position(|&(k, _)| y < k).unwrap_or(inverse.len());
            inverse.insert(at, (y, x));
            if i != 0 {
                let (px, py) = points[i - 1];
                if !(x > px) {
                    return Err(CurveError::Assertion(0x134));
                }
                if !((y - py) * (max - min) > 0.0) {
                    return Err(CurveError::Assertion(0x135));
                }
            }
        }
        Ok(PiecewiseCurve { forward: points, inverse, min, max })
    }

    pub fn from_normalized(&self, n: f32) -> f32 {
        evaluate(&self.forward, n, Boundary::Extrapolate)
    }

    pub fn to_normalized(&self, v: f32) -> f32 {
        evaluate(&self.inverse, v, Boundary::Extrapolate)
    }
}

/// Linear interpolation through the knots. An unordered `x` lands in segment 0.
fn evaluate(knots: &[(f32, f32)], x: f32, mode: Boundary) -> f32 {
    let n = knots.len();
    let segment;
    if n > 1 && !(x <= knots[0].0) {
        if x >= knots[n - 1].0 {
            if mode == Boundary::Clamp {
                return knots[n - 1].1;
            }
            segment = n - 2;
        } else {
            let mut s = 0;
            while x >= knots[s + 1].0 {
                s += 1;
            }
            segment = s;
        }
    } else {
        if mode == Boundary::Clamp || n <= 1 {
            return knots[0].1;
        }
        segment = 0;
    }
    let (x0, y0) = knots[segment];
    let (x1, y1) = knots[segment + 1];
    let t = if !(((x1 - x0) as f64) > 1e-30) { 1.0 } else { (x - x0) / (x1 - x0) };
    (1.0 - t).mul_add(y0, t * y1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol * (1.0 + b.abs())
    }

    #[test]
    fn linear_wrapper_reduces_to_exponent_one() {
        let c = CurveSpec::Linear { min: -4800.0, max: 4800.0 }.build().unwrap();
        let Interpolator::Pow(p) = &c else { panic!() };
        assert_eq!(p.exponent, 1.0);
        assert_eq!(p.linear, 0.0);
        assert_eq!(c.from_normalized(0.5).unwrap(), 0.0);
        assert_eq!(c.to_normalized(2400.0).unwrap(), 0.75);
        assert_eq!((c.min(), c.max()), (-4800.0, 4800.0));
    }

    #[test]
    fn pow_newton_inverse_round_trips() {
        let c = CurveSpec::Pow { min: 0.001, mid: 1.0, max: 20.0, linear: 1.99 }.build().unwrap();
        for i in 0..=100 {
            let n = i as f32 / 100.0;
            let v = c.from_normalized(n).unwrap();
            let back = c.to_normalized(v).unwrap();
            assert!((back - n).abs() < 2e-4, "{n} -> {v} -> {back}");
        }
        assert_eq!(c.to_normalized(-1.0).unwrap(), 0.0);
        assert_eq!(c.to_normalized(25.0).unwrap(), 1.0);
    }

    #[test]
    fn pow_without_linear_part_uses_closed_form_inverse() {
        let p = PowCurve::new(0.0, 0.25, 1.0, 0.0).unwrap();
        assert!(close(p.exponent, 2.0, 1e-6));
        assert!(close(p.from_normalized(0.5), 0.25, 1e-6));
        assert!(close(p.to_normalized(0.25).unwrap(), 0.5, 1e-6));
    }

    #[test]
    fn signed_pow_is_odd_around_half() {
        let c = CurveSpec::SignedPow { mid: 10.0, max: 80.0, linear: 19.0 }.build().unwrap();
        assert_eq!((c.min(), c.max()), (-80.0, 80.0));
        assert_eq!(c.from_normalized(0.5).unwrap(), 0.0);
        assert!(close(c.from_normalized(1.0).unwrap(), 80.0, 1e-5));
        assert!(close(c.from_normalized(0.0).unwrap(), -80.0, 1e-5));
        for i in 0..=20 {
            let n = i as f32 / 20.0;
            let v = c.from_normalized(n).unwrap();
            let w = c.from_normalized(1.0 - n).unwrap();
            assert!(close(v, -w, 1e-5));
            assert!((c.to_normalized(v).unwrap() - n).abs() < 1e-3);
        }
    }

    #[test]
    fn log_curve_and_its_wide_upper_clamp() {
        let c = CurveSpec::Log { min: 40.0, max: 22050.0 }.build().unwrap();
        assert!(close(c.from_normalized(0.0).unwrap(), 40.0, 1e-6));
        assert!(close(c.from_normalized(1.0).unwrap(), 22050.0, 1e-5));
        assert_eq!(c.to_normalized(0.0).unwrap(), 0.0);
        assert!(close(c.to_normalized(22050.0).unwrap(), 1.0, 1e-6));
        // Normalized values above 1 extrapolate (clamp is logf(1e30) * k).
        assert!(c.from_normalized(1.5).unwrap() > 22050.0);
        assert!(close(c.from_normalized(-1.0).unwrap(), 40.0, 1e-6));
    }

    #[test]
    fn discrete_rounds_and_picks_first_nearest() {
        static V: [f32; 8] = [4.0, 5.0, 1.0, 2.0, 3.0, 6.0, 7.0, 16.0];
        let c = CurveSpec::Discrete(V.to_vec()).build().unwrap();
        assert_eq!((c.min(), c.max()), (1.0, 16.0));
        assert_eq!(c.from_normalized(0.0).unwrap(), 4.0);
        assert_eq!(c.from_normalized(1.0).unwrap(), 16.0);
        assert_eq!(c.from_normalized(3.0 / 7.0).unwrap(), 2.0);
        assert_eq!(c.from_normalized(2.0).unwrap(), 16.0);
        assert_eq!(c.to_normalized(10.0).unwrap(), 6.0 / 7.0);
        static T: [f32; 2] = [0.0, 1.0];
        let s = CurveSpec::Discrete(T.to_vec()).build().unwrap();
        assert_eq!(s.to_normalized(0.5).unwrap(), 0.0, "ties keep the first");
        assert_eq!(s.from_normalized(0.5).unwrap(), 1.0, "floor(0.5 + 0.5)");
    }

    #[test]
    fn piecewise_extrapolates_and_inverts() {
        static P: [(f32, f32); 4] = [(0.0, -96.0), (0.02, -60.0), (0.1, -27.6), (1.0, 12.0)];
        let c = CurveSpec::PiecewiseLinear(P.to_vec()).build().unwrap();
        assert_eq!((c.min(), c.max()), (-96.0, 12.0));
        assert_eq!(c.from_normalized(0.02).unwrap(), -60.0);
        assert!(close(c.from_normalized(0.01).unwrap(), -78.0, 1e-6));
        assert!(close(c.to_normalized(-78.0).unwrap(), 0.01, 1e-5));
        // Mode 2 extends the last segment beyond 1.
        assert!(c.from_normalized(1.1).unwrap() > 12.0);
        static D: [(f32, f32); 3] = [(0.0, -200.0), (0.5, -30.0), (1.0, 0.0)];
        let d = CurveSpec::PiecewiseLinear(D.to_vec()).build().unwrap();
        assert!(close(d.to_normalized(-30.0).unwrap(), 0.5, 1e-6));
    }

    #[test]
    fn piecewise_decreasing_values_and_bad_end() {
        static N: [(f32, f32); 2] = [(0.0, 1.0), (1.0, -1.0)];
        let n = CurveSpec::PiecewiseLinear(N.to_vec()).build().unwrap();
        assert_eq!((n.min(), n.max()), (1.0, -1.0));
        assert!(close(n.to_normalized(0.0).unwrap(), 0.5, 1e-6));
        static BAD: [(f32, f32); 2] = [(0.0, 1.0), (0.9, 2.0)];
        assert_eq!(CurveSpec::PiecewiseLinear(BAD.to_vec()).build(), Err(CurveError::Assertion(0x12e)));
    }

    #[test]
    fn pow_rejects_concave_curve_with_linear_part() {
        // mid above the midpoint gives exponent < 1, which is rejected when
        // a linear part is present.
        assert_eq!(
            CurveSpec::Pow { min: 0.0, mid: 0.9, max: 1.0, linear: 0.01 }.build(),
            Err(CurveError::Assertion(0xa9))
        );
    }
}
