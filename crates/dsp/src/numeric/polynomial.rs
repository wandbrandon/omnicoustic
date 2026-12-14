//! The roots of the coupled-mode polynomials as the trial finds them: the
//! eigenvalues of the companion matrix (first row −c_k/c_0, ones on the
//! subdiagonal) by GMM++'s implicit QR algorithm,
//!
//! ```text
//! Hessenberg reduction → repeat { Wilkinson double-shift step on the
//! active block; zero the negligible subdiagonal entries } → read the
//! eigenvalues off the quasi-triangular matrix (1×1 and 2×2 blocks)
//! ```
//!
//! at tolerance 3·2⁻⁵². The algorithm matters, not only the roots: where a
//! row of coupled strings has two modes of equal damping, the order the
//! callers sort them in hangs on the last bits the solver leaves, and
//! another solver (the Aberth–Ehrlich iteration, faer's eigenvalues) lists
//! some of those pairs the other way round, audibly (K2 Player Clean's
//! key 33, the C. Bechstein 1899's C2: one partial's two strings swapped).
use super::complex::{Complex64 as C, quotient};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Every coefficient is zero.
    #[error("every coefficient is zero")]
    AllTermsDiscarded,
    /// No convergence in 100·n QR steps.
    #[error("no convergence in 100·n QR steps")]
    IterationLimit,
}

/// The roots of the polynomial with complex coefficients (highest degree
/// first), leading and trailing zero coefficients dropped.
///
/// # Errors
///
/// [`Error::AllTermsDiscarded`] when every coefficient is zero,
/// [`Error::IterationLimit`] when the QR steps do not converge.
pub fn roots(coefficients: &[C]) -> Result<Vec<C>, Error> {
    let zero = |z: &C| z.norm_sqr() == 0.0;
    let (Some(first), Some(last)) =
        (coefficients.iter().position(|z| !zero(z)), coefficients.iter().rposition(|z| !zero(z)))
    else {
        return Err(Error::AllTermsDiscarded);
    };
    let c = &coefficients[first..=last];
    let n = c.len() - 1;
    let mut m = Matrix::zero(n);
    for i in 0..n {
        if i + 1 < n {
            m.set(i + 1, i, C::ONE);
        }
        m.set(0, i, quotient(-c[i + 1], c[0]));
    }
    implicit_qr(m, 3.0 * f64::EPSILON)
}

/// A square complex matrix.
#[derive(Debug, Clone)]
struct Matrix {
    n: usize,
    entries: Vec<C>,
}

impl Matrix {
    fn zero(n: usize) -> Self {
        Self { n, entries: vec![C::ZERO; n * n] }
    }
    fn at(&self, r: usize, c: usize) -> C {
        self.entries[c * self.n + r]
    }
    fn set(&mut self, r: usize, c: usize, z: C) {
        self.entries[c * self.n + r] = z;
    }
}

/// The reflection I − 2vvᴴ/‖v‖² from the left on the block `rows × cols`:
/// w = Aᴴ·(βv), β = −2/‖v‖², then A += v·wᴴ.
fn reflect_left(m: &mut Matrix, rows: Range<usize>, cols: Range<usize>, v: &[C]) {
    let beta = -2.0 / norm_sqr(v);
    let w: Vec<C> = cols
        .clone()
        .map(|c| rows.clone().zip(v).fold(C::ZERO, |acc, (r, vi)| acc + vi * beta * m.at(r, c).conj()))
        .collect();
    for (c, wj) in cols.zip(&w) {
        for (r, vi) in rows.clone().zip(v) {
            m.set(r, c, vi * wj.conj() + m.at(r, c));
        }
    }
}

/// The same reflection from the right on `rows × cols`: w = A·(βv), then
/// A += w·vᴴ.
fn reflect_right(m: &mut Matrix, rows: Range<usize>, cols: Range<usize>, v: &[C]) {
    let beta = -2.0 / norm_sqr(v);
    let mut w = vec![C::ZERO; rows.len()];
    for (c, vj) in cols.clone().zip(v) {
        let s = vj * beta;
        for (wi, r) in w.iter_mut().zip(rows.clone()) {
            *wi += s * m.at(r, c);
        }
    }
    for (c, vj) in cols.zip(v) {
        for (r, wi) in rows.clone().zip(&w) {
            m.set(r, c, wi * vj.conj() + m.at(r, c));
        }
    }
}

/// Σ |v_i|².
fn norm_sqr(v: &[C]) -> f64 {
    v.iter().map(num_complex::Complex::norm_sqr).sum()
}

/// The Householder vector of `v` in place: v scaled by
/// (|v₀|/v₀)/(|v₀| + ‖v‖) (by 1/‖v‖ when v₀ is zero), then v₀ = 1. The
/// phase |v₀|/v₀ divides both parts by max(|re v₀|, |im v₀|) first.
fn householder(v: &mut [C]) {
    let sum = norm_sqr(v);
    if sum != 0.0 {
        let first = v[0];
        let factor = if first.norm_sqr() == 0.0 {
            C { re: 1.0 / sum.sqrt(), im: 0.0 }
        } else {
            let size = first.norm();
            let scale = first.re.abs().max(first.im.abs());
            quotient(C { re: size / scale, im: 0.0 }, first / scale) / (sum.sqrt() + size)
        };
        for z in v.iter_mut() {
            *z *= factor;
        }
    }
    if v.last().is_some_and(|z| !z.re.is_finite()) {
        v.fill(C::ZERO);
    }
    v[0] = C::ONE;
}

/// Hessenberg form: one reflection per column k − 1, 1 ≤ k < n − 1.
fn reduce(m: &mut Matrix) {
    let n = m.n;
    for k in 1..n.saturating_sub(1) {
        let mut v: Vec<C> = (k..n).map(|j| m.at(j, k - 1)).collect();
        householder(&mut v);
        reflect_left(m, k..n, k - 1..n, &v);
        reflect_right(m, 0..n, k..n, &v);
    }
}

/// One Wilkinson double-shift step on the active block `lo..lo + n`
/// (n ≥ 3): the shift from the block's last 2×2 (or the exceptional shift
/// 0.75·s, s the last two subdiagonal sizes, with product −0.4375·s²), the
/// starting row m where two consecutive subdiagonal entries are small,
/// then the bulge chased down by three-component reflections and a last
/// two-component one.
fn qr_step(mat: &mut Matrix, lo: usize, n: usize, exceptional: bool, tolerance: f64) {
    let h = |mat: &Matrix, r: usize, c: usize| mat.at(lo + r, lo + c);
    let (h44, h33, h43h34) = if exceptional {
        let s = h(mat, n - 1, n - 2).norm() + h(mat, n - 2, n - 3).norm();
        let a = C { re: 0.75 * s, im: 0.0 };
        (a, a, C { re: -0.4375 * s * s, im: 0.0 })
    } else {
        (h(mat, n - 1, n - 1), h(mat, n - 2, n - 2), h(mat, n - 1, n - 2) * h(mat, n - 2, n - 1))
    };
    let mut m = n - 3;
    let mut v: [C; 3];
    loop {
        let h11 = h(mat, m, m);
        let h22 = h(mat, m + 1, m + 1);
        let (h44s, h33s) = (h44 - h11, h33 - h11);
        let v1 = h(mat, m, m + 1) + quotient(h33s * h44s - h43h34, h(mat, m + 1, m));
        let v2 = h22 - h11 - h33s - h44s;
        let v3 = h(mat, m + 2, m + 1);
        let s = v2.norm() + v1.norm() + v3.norm();
        v = [v1 / s, v2 / s, v3 / s];
        if m == 0 {
            break;
        }
        let near = tolerance * (v[0].norm() * (h22.norm() + h11.norm() + h(mat, m - 1, m - 1).norm()));
        let far = (v[1].norm() + v[2].norm()) * h(mat, m, m - 1).norm();
        if far <= near {
            break;
        }
        m -= 1;
    }
    for k in m..n - 2 {
        householder(&mut v);
        reflect_left(mat, lo + k..lo + k + 3, lo + k - usize::from(k != 0)..lo + n, &v);
        reflect_right(mat, lo..lo + (k + 4).min(n), lo + k..lo + k + 3, &v);
        if m < k {
            mat.set(lo + k + 1, lo + k - 1, C::ZERO);
            if k < n - 3 {
                mat.set(lo + k + 2, lo + k - 1, C::ZERO);
            }
        }
        v[0] = h(mat, k + 1, k);
        v[1] = h(mat, k + 2, k);
        if k < n - 3 {
            v[2] = h(mat, k + 3, k);
        }
    }
    let mut tail = [v[0], v[1]];
    householder(&mut tail);
    reflect_left(mat, lo + n - 2..lo + n, lo + n - 3..lo + n, &tail);
    reflect_right(mat, lo..lo + n, lo + n - 2..lo + n, &tail);
}

/// The principal square root of `z`: √(|im|/2)·(1, ±1) on the imaginary
/// axis, else from t = √(2(|re| + |z|)).
fn square_root(z: C) -> C {
    let signed = |x: f64, of: f64| if 0.0 <= of { x } else { -x };
    if z.re == 0.0 {
        let r = (0.5 * z.im.abs()).sqrt();
        return C { re: r, im: signed(r, z.im) };
    }
    let t = (2.0 * (z.re.abs() + z.norm())).sqrt();
    if z.re <= 0.0 { C { re: z.im.abs() / t, im: signed(0.5 * t, z.im) } } else { C { re: 0.5 * t, im: z.im / t } }
}

/// The eigenvalues off the quasi-triangular matrix: a diagonal entry
/// where the subdiagonal next to it is small against the diagonal, else the
/// 2×2 block's (tr ± √(tr² − 4 det))/2.
fn eigenvalues(m: &Matrix, tolerance: f64) -> Vec<C> {
    let n = m.n;
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        let a = m.at(i, i);
        if i + 1 == n {
            out.push(a);
            break;
        }
        let b = m.at(i + 1, i + 1);
        let lower = m.at(i + 1, i);
        if lower.norm() < 2.0 * tolerance * (a.norm() + b.norm()) {
            out.push(a);
            i += 1;
            continue;
        }
        let tr = a + b;
        let root = square_root(tr * tr - 4.0 * (a * b - m.at(i, i + 1) * lower));
        out.push((tr + root) * 0.5);
        out.push((tr - root) * 0.5);
        i += 2;
    }
    out
}

/// Zeroes the active part's negligible subdiagonal entries (small against
/// the diagonal entries beside them, or below twice the smallest normal),
/// then grows q, the converged tail, and finds p, where the active block
/// starts.
fn deflate(m: &mut Matrix, p: &mut usize, q: &mut usize, tolerance: f64) {
    let n = m.n;
    if n < 3 {
        *q = n;
        *p = 0;
        return;
    }
    for i in 1..n - *q {
        let link = m.at(i, i - 1).norm();
        if link < tolerance * (m.at(i, i).norm() + m.at(i - 1, i - 1).norm()) || link < 2.0 * f64::MIN_POSITIVE {
            m.set(i, i - 1, C::ZERO);
        }
    }
    let zero = |z: C| z == C::ZERO;
    while (*q < n - 1 && zero(m.at(n - 1 - *q, n - 2 - *q))) || (*q < n - 2 && zero(m.at(n - 2 - *q, n - 3 - *q))) {
        *q += 1;
    }
    if *q >= n - 2 {
        *q = n;
    }
    *p = (n - *q).saturating_sub(2);
    while *p > 0 && !zero(m.at(*p, *p - 1)) {
        *p -= 1;
    }
}

/// Hessenberg reduction, deflation at `tolerance`, then double-shift steps
/// on the active block (exceptional shifts at the 10th and 20th step since
/// the converged tail last grew), deflating at twice the tolerance, and
/// the eigenvalues off the result.
fn implicit_qr(mut m: Matrix, tolerance: f64) -> Result<Vec<C>, Error> {
    let n = m.n;
    reduce(&mut m);
    let (mut p, mut q) = (0, 0);
    deflate(&mut m, &mut p, &mut q, tolerance);
    let (mut since_growth, mut steps) = (0, 0);
    while q < n {
        qr_step(&mut m, p, n - q - p, since_growth == 10 || since_growth == 20, tolerance);
        let before = q;
        deflate(&mut m, &mut p, &mut q, 2.0 * tolerance);
        steps += 1;
        if steps == 100 * n {
            return Err(Error::IterationLimit);
        }
        since_growth = if q == before { since_growth + 1 } else { 1 };
    }
    Ok(eigenvalues(&m, tolerance))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn real(x: f64) -> C {
        C { re: x, im: 0.0 }
    }

    fn value(c: &[C], z: C) -> C {
        c.iter().fold(C::ZERO, |p, a| p * z + a)
    }

    #[test]
    fn real_cubic_roots_are_one_two_three() {
        let mut r = roots(&[real(1.0), real(-6.0), real(11.0), real(-6.0)]).unwrap();
        r.sort_by(|a, b| a.re.total_cmp(&b.re));
        for (z, e) in r.iter().zip([1.0, 2.0, 3.0]) {
            assert!((z - real(e)).norm() < 1e-12, "{r:?}");
        }
    }

    #[test]
    fn linear_and_quadratic_cases() {
        assert_eq!(roots(&[real(1.0), real(-2.0)]).unwrap(), [real(2.0)]);
        let mut r = roots(&[real(1.0), real(-3.0), real(2.0)]).unwrap();
        r.sort_by(|a, b| a.re.total_cmp(&b.re));
        assert_eq!(r, [real(1.0), real(2.0)]);
        assert_eq!(
            roots(&[real(1.0), real(0.0), real(1.0)]).unwrap(),
            [C { re: 0.0, im: 1.0 }, C { re: 0.0, im: -1.0 }]
        );
    }

    #[test]
    fn complex_and_higher_degree_roots_satisfy_the_polynomial() {
        for c in [
            vec![real(1.0); 5],
            vec![real(1.0), real(-1.0), real(1.0), real(-1.0)],
            vec![real(1.0), C { re: -2.0, im: -2.0 }, C { re: 0.0, im: 2.0 }],
            vec![real(1.0), real(0.0), C { re: 0.0, im: -1.0 }],
        ] {
            let r = roots(&c).unwrap();
            assert_eq!(r.len(), c.len() - 1);
            for z in &r {
                assert!(value(&c, *z).norm() < 1e-12, "{c:?}: {r:?}");
            }
        }
    }

    #[test]
    fn zero_polynomial_is_an_error() {
        assert_eq!(roots(&[C::ZERO; 3]), Err(Error::AllTermsDiscarded));
    }
}
