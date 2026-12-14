//! The solution of a square linear system for the autotunes'
//! harmonic-balance Newton steps (at most a few dozen unknowns); the
//! arithmetic is faer's.

use faer::ColRef;
use faer::Mat;
use faer::linalg::solvers::Solve;

/// The solution x of A·x = b for the square `matrix` A, by LU decomposition
/// with partial pivoting.
pub fn solve_linear(matrix: &Mat<f64>, b: &[f64]) -> Vec<f64> {
    assert_eq!(matrix.nrows(), matrix.ncols(), "a square matrix");
    let x = matrix.partial_piv_lu().solve(ColRef::from_slice(b));
    x.iter().copied().collect()
}
