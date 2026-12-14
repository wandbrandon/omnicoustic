//! Windows for FIR design: Kaiser (with the Bessel function I₀ it needs)
//! and Hamming. Each is computed over one half and mirrored.

use std::f64::consts::PI;

/// The modified Bessel function I0(x) = Σ (x²/4)^k / (k!)², summed
/// until a term's squared magnitude falls below 1e-20 or after 29 terms.
fn bessel_i0(x: f64) -> f64 {
    let z = x * (x * 0.25);
    // `power` is z^k (carried undivided), `term` z^k / (k!)^2.
    let (mut sum, mut power, mut fact) = (1.0f64, 1.0f64, 1.0f64);
    let mut k = 1u32;
    loop {
        power *= z;
        fact *= k as f64;
        let term = power / fact / fact;
        sum += term;
        if term.is_infinite() {
            if k > 28 {
                return sum.abs();
            }
        } else if term * term < 1e-20 || k > 28 {
            return sum.abs();
        }
        k += 1;
    }
}

/// Kaiser window of `n` points: I₀(β·√(1 − (2x/(n−1))²)) / I₀(β) with x the
/// distance from the middle, computed for the first half and mirrored. One
/// point is 1.
pub fn kaiser(beta: f64, n: usize) -> Vec<f64> {
    if n == 1 {
        return vec![1.0];
    }
    let mut w = vec![0.0; n];
    let norm = bessel_i0(beta);
    let span = (n as f64 - 1.0) * (n as f64 - 1.0);
    let middle = (n as f64 - 1.0) * 0.5;
    for i in 0..n.div_ceil(2) {
        let x = middle - i as f64;
        let v = (x * x * -4.0) / span + 1.0;
        w[i] = bessel_i0(beta * if v < 0.0 { 0.0 } else { v }.sqrt()) / norm;
        w[n - 1 - i] = w[i];
    }
    w
}

/// The Hamming window 0.54 − 0.46 cos(2πi/(n−1)), computed to the middle then mirrored. One point is 1.
pub fn hamming(n: usize) -> Vec<f64> {
    if n == 1 {
        return vec![1.0];
    }
    let mut w = vec![0.0; n];
    for i in 0..n {
        w[i] =
            if i > n / 2 { w[n - 1 - i] } else { (i as f64 * (2.0 * PI) / (n - 1) as f64).cos().mul_add(-0.46, 0.54) };
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kaiser_is_symmetric_and_peaks_at_one() {
        let w = kaiser(10.0, 9);
        assert_eq!(w[4], 1.0);
        for i in 0..9 {
            assert_eq!(w[i], w[8 - i]);
        }
    }
}
