//! `num-complex`'s [`Complex64`], and the one form of the trial's
//! `std::complex<double>` that rounds differently from its operators:
//! the scaled complex division, which the one-string modes divide by.

pub use num_complex::Complex64;

/// Complex division in the C99 Annex G form (the trial's `__divdc3`): the divisor scaled by 2^-logb(max(|c|, |d|)),
/// the quotient scaled back, fused as the binary fuses, and C99 Annex G's
/// recovery of infinities when both parts come out NaN.
pub fn quotient(x: Complex64, divisor: Complex64) -> Complex64 {
    let (a, b) = (x.re, x.im);
    let (mut c, mut d) = (divisor.re, divisor.im);
    let logbw = logb(c.abs().max(d.abs()));
    let mut ilogbw = 0;
    if logbw.is_finite() {
        ilogbw = logbw as i32;
        c = scalbn(c, -ilogbw);
        d = scalbn(d, -ilogbw);
    }
    let denom = c.mul_add(c, d * d);
    let re = scalbn(a.mul_add(c, b * d) / denom, -ilogbw);
    let im = scalbn(b.mul_add(c, -(d * a)) / denom, -ilogbw);
    if re.is_nan() && im.is_nan() {
        if denom == 0.0 && (!a.is_nan() || !b.is_nan()) {
            let inf = f64::INFINITY.copysign(c);
            return Complex64 { re: inf * a, im: inf * b };
        }
        if (a.is_infinite() || b.is_infinite()) && c.is_finite() && d.is_finite() {
            let a = (if a.is_infinite() { 1.0f64 } else { 0.0 }).copysign(a);
            let b = (if b.is_infinite() { 1.0f64 } else { 0.0 }).copysign(b);
            return Complex64 { re: f64::INFINITY * a.mul_add(c, b * d), im: f64::INFINITY * b.mul_add(c, a * -d) };
        }
        if logbw == f64::INFINITY && a.is_finite() && b.is_finite() {
            let c = (if c.is_infinite() { 1.0f64 } else { 0.0 }).copysign(c);
            let d = (if d.is_infinite() { 1.0f64 } else { 0.0 }).copysign(d);
            return Complex64 { re: 0.0 * a.mul_add(c, b * d), im: 0.0 * b.mul_add(c, -(d * a)) };
        }
    }
    Complex64 { re, im }
}

/// The unbiased binary exponent of `x` as a float (subnormals counted by their
/// true magnitude), −∞ for zero, and `x` itself when it is not finite.
fn logb(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    if x == 0.0 {
        return f64::NEG_INFINITY;
    }
    f64::from(libm::ilogb(x))
}

/// x · 2ⁿ, rounded once.
fn scalbn(x: f64, n: i32) -> f64 {
    libm::scalbn(x, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn division_uses_both_magnitude_branches_and_pure_real_case() {
        let result = quotient(Complex64 { re: 1.0, im: 1.0 }, Complex64 { re: 1.0, im: -1.0 });
        assert_eq!(result, Complex64 { re: 0.0, im: 1.0 });
        let result = quotient(Complex64 { re: 3.0, im: 4.0 }, Complex64 { re: 2.0, im: 1.0 });
        assert_eq!(result, Complex64 { re: 2.0, im: 1.0 });
        assert_eq!(
            quotient(Complex64 { re: 4.0, im: -2.0 }, Complex64 { re: 2.0, im: 0.0 }),
            Complex64 { re: 2.0, im: -1.0 }
        );
    }
}
