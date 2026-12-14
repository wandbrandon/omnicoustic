//! Numerics as the trial's libraries compute them: libc++'s introsort of
//! indices ([`sort::libcxx_sort`]) and `std::complex<double>`'s division
//! ([`complex`], on `num-complex`); and polynomial roots as the
//! companion matrix's eigenvalues by GMM++'s implicit QR
//! ([`polynomial::roots`]).

pub mod complex;
pub mod polynomial;
pub mod sort;
