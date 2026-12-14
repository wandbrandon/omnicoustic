//! MATLAB-style least-squares linear-phase FIR, with a one-response
//! wrapper and the Hamming-windowed low-pass. Shared by the oversampler
//! kernel, the reverb synthesis, the harp reverb, the cabinet and the
//! resampler.
//!
//! An odd order with a nonzero response at Nyquist is bumped by one. The
//! design solves `G·a = b` with gmm's dense LU, except for contiguous bands of equal
//! weight, where `a = 4·w·b` (the first term halved for an even order).
//! Every sum the build fuses is fused here.

use super::window::hamming;
use std::f64::consts::PI;

/// `x == 0 ? 1 : sin(πx)/(πx)`.
fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else {
        let px = x * PI;
        px.sin() / px
    }
}

/// gmm's `lu_factor` on a column-major `n`×`n` matrix (partial pivoting,
/// fused rank-one updates). Returns the pivots.
fn lu_factor(a: &mut [f64], n: usize) -> Vec<usize> {
    let at = |i: usize, j: usize| i + j * n;
    let mut ipvt = vec![0; n];
    let mut c = vec![0.0; n];
    for j in 0..n {
        let mut jp = j;
        let mut max = a[at(j, j)].abs();
        for i in j + 1..n {
            if a[at(i, j)].abs() > max {
                jp = i;
                max = a[at(i, j)].abs();
            }
        }
        ipvt[j] = jp;
        assert!(max != 0.0, "gmmatrdnselu.h: singular system");
        if jp != j {
            for k in 0..n {
                a.swap(at(jp, k), at(j, k));
            }
        }
        let p = a[at(j, j)];
        for i in j + 1..n {
            a[at(i, j)] /= p;
            c[i] = -a[at(i, j)];
        }
        for k in j + 1..n {
            let r = a[at(j, k)];
            for i in j + 1..n {
                a[at(i, k)] = c[i].mul_add(r, a[at(i, k)]);
            }
        }
    }
    ipvt
}

/// gmm's `lu_solve`: the pivots applied, then the unit lower and the upper
/// triangular solves, column by column (fused).
fn lu_solve(a: &[f64], n: usize, ipvt: &[usize], b: &[f64]) -> Vec<f64> {
    let at = |i: usize, j: usize| i + j * n;
    let mut x = b.to_vec();
    for i in 0..n {
        if ipvt[i] != i {
            x.swap(i, ipvt[i]);
        }
    }
    for j in 0..n {
        let xj = x[j];
        for i in j + 1..n {
            x[i] = (-a[at(i, j)]).mul_add(xj, x[i]);
        }
    }
    for j in (0..n).rev() {
        x[j] /= a[at(j, j)];
        let xj = x[j];
        for i in 0..j {
            x[i] = (-a[at(i, j)]).mul_add(xj, x[i]);
        }
    }
    x
}

/// `order` is the filter order; `edges` are normalised to
/// Nyquist = 1, two per band; each desired set has two values per band.
/// Returns one impulse response (`order + 1` taps, after any bump) per set.
pub fn firls(order: usize, edges: &[f64], desired: &[Vec<f64>], weights: &[f64]) -> Vec<Vec<f64>> {
    let mut ord = order;
    if desired.first().and_then(|d| d.last()).is_some_and(|&v| v != 0.0) {
        let tol = 1.0e-6f32 as f64;
        if (edges[edges.len() - 1] + -1.0).abs() < tol {
            ord += ord & 1;
        }
    }
    let l = ord / 2;
    let n = l + 1;
    let even = ord & 1 == 0;
    let half = if even { 0.0 } else { 0.5 };
    let m: Vec<f64> = (0..n).map(|i| half + i as f64).collect();
    // Contiguous bands (|e[k] − e[k+1]| ≤ 1e-5 at every inner edge) and
    // equal weights take the closed form.
    let mut fullband = true;
    let mut k = 1;
    while edges.len() >= 3 && k < edges.len() - 1 {
        fullband &= (edges[k] - edges[k + 1]).abs() <= 1.0e-5_f64;
        k += 2;
    }
    let constant = weights.iter().all(|&w| w == weights[0]);
    let closed = fullband && constant;

    let mut b = vec![vec![0.0; n]; desired.len()];
    let (mut p, mut q) = (vec![0.0; n], vec![0.0; n]);
    let tau = std::f64::consts::TAU;
    for s in (0..edges.len()).step_by(2) {
        let f0 = edges[s] * 0.5;
        let f1 = edges[s | 1] * 0.5;
        let w = weights[s / 2];
        let (f0sq, f1sq) = (f0 * f0, f1 * f1);
        for i in 0..n {
            if even && i == 0 {
                p[0] = (f1 * f1 - f0 * f0) * 0.5;
                q[0] = f1 - f0;
                continue;
            }
            let c = m[i] * tau;
            let two = m[i] + m[i];
            let (cos0, s0) = ((f0 * c).cos(), sinc(f0 * two));
            let (cos1, s1) = ((f1 * c).cos(), sinc(f1 * two));
            p[i] = (-f0sq).mul_add(s0, f1sq.mul_add(s1, (cos1 - cos0) / (c * c)));
            q[i] = f1.mul_add(s1, -(f0 * s0));
        }
        let inv = 1.0 / (f1 - f0);
        for (d, bb) in desired.iter().zip(b.iter_mut()) {
            let slope = inv * (d[s | 1] - d[s]);
            let b1 = (-f0).mul_add(slope, d[s]);
            for i in 0..n {
                bb[i] = w.mul_add(p[i].mul_add(slope, q[i] * b1), bb[i]);
            }
        }
    }

    let lu = (!closed).then(|| {
        let mut g = vec![0.0; n * n];
        for s in (0..edges.len()).step_by(2) {
            let f0 = edges[s] * 0.5;
            let f1 = edges[s | 1] * 0.5;
            let w = weights[s / 2];
            let (h0, h1) = (f0 * 0.5, f1 * 0.5);
            for j in 0..n {
                for i in 0..n {
                    // The index sums and differences pass through float.
                    let sum = (m[i] + m[j]) as f32;
                    let a = (sum + sum) as f64;
                    let dif = (m[i] - m[j]) as f32;
                    let d = (dif + dif) as f64;
                    let ones = sinc(f1 * a) + sinc(f1 * d);
                    let zeros = sinc(f0 * a) + sinc(f0 * d);
                    let g_ij = &mut g[i + j * n];
                    *g_ij = w.mul_add(h1.mul_add(ones, -(h0 * zeros)), *g_ij);
                }
            }
        }
        let ipvt = lu_factor(&mut g, n);
        (g, ipvt)
    });

    b.iter()
        .map(|bb| {
            let a = match &lu {
                Some((g, ipvt)) => lu_solve(g, n, ipvt, bb),
                None => {
                    let mut a: Vec<f64> = bb.iter().map(|v| weights[0] * 4.0 * v).collect();
                    if even {
                        a[0] *= 0.5;
                    }
                    a
                }
            };
            let mut h = vec![0.0; ord + 1];
            for j in 0..=l {
                let v = a[l - j] * 0.5;
                h[j] += v;
                h[ord - j] += v;
            }
            h
        })
        .collect()
}

/// [`firls`] for one desired set.
pub fn firls1(order: usize, edges: &[f64], desired: &[f64], weights: &[f64]) -> Vec<f64> {
    firls(order, edges, &[desired.to_vec()], weights).remove(0)
}

/// The order-`order` least-squares low-pass at `fc` (1 =
/// Nyquist; bands [0, fc] → 1 and [fc, 1] → 0, weights 1), times the
/// Hamming window, divided by its sum (added in order) for unit DC gain.
/// Shared by the reverb synthesis and the harp reverb.
pub fn low_pass_fir(order: usize, fc: f64) -> Vec<f64> {
    let h = firls(order, &[0.0, fc, fc, 1.0], &[vec![1.0, 1.0, 0.0, 0.0]], &[1.0, 1.0]);
    let w = hamming(h[0].len());
    let h: Vec<f64> = h[0].iter().zip(&w).map(|(a, b)| a * b).collect();
    let sum: f64 = h.iter().sum();
    h.iter().map(|v| v / sum).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firls_matches_reference_lowpass() {
        // MATLAB/scipy firls(4, [0 .5 .5 1], [1 1 0 0]) (order 4, 5 taps).
        let h = firls(4, &[0.0, 0.5, 0.5, 1.0], &[vec![1.0, 1.0, 0.0, 0.0]], &[1.0, 1.0]);
        let expect = [0.0, std::f64::consts::FRAC_1_PI, 0.5, std::f64::consts::FRAC_1_PI, 0.0];
        assert_eq!(h[0].len(), 5);
        for (a, b) in h[0].iter().zip(expect) {
            assert!((a - b).abs() < 1e-9, "{a} vs {b}");
        }
    }

    #[test]
    fn firls_bumps_odd_order_with_gain_at_nyquist() {
        let h = firls(3, &[0.0, 1.0], &[vec![1.0, 1.0]], &[1.0]);
        assert_eq!(h[0].len(), 5);
        assert!((h[0][2] - 1.0).abs() < 1e-9);
    }
}
