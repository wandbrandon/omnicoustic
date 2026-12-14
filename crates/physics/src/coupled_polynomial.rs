//! The coupled strings' characteristic polynomial, whose roots
//! `coupled_modes` turns into modes.
use dsp::numeric::complex::Complex64 as C;

/// Two constants set once at start-up.
#[derive(Debug, Clone, Copy)]
pub struct Configuration {
    pub offset_scale: f64,
    /// An unsigned 32-bit value converted to double.
    pub leading_imaginary: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Fewer than two components.
    #[error("fewer than two components")]
    UnsupportedComponents,
    /// A product's top coefficient or the sum's is not zero; reached only by NaN.
    #[error("a top coefficient is not zero (NaN input)")]
    NumericalFailure,
    #[error("root solver: {0}")]
    RootSolver(#[source] dsp::numeric::polynomial::Error),
}

/// Highest degree first, n + 1 complex coefficients for n
/// components. With m the offsets' mean, d_j = o_j/m − 1 and
/// w_j = (1 − d_j)/2/m, the sum over j of Π_{k≠j} (w_k + s·d_k·x)
/// (s = −index·scale) gives the imaginary parts (shifted one place, the
/// leading one the configured constant); the last product times
/// (w_{n−2} + s·d_{n−1}·x), times −boundary, the rest. Each factor step
/// uses fused multiply-add, as does the subtraction of p·boundary.im.
///
/// # Errors
///
/// [`Error::UnsupportedComponents`] for fewer than two offsets. [`Error::NumericalFailure`]
/// when a top coefficient is not zero, which only a NaN offset or index causes.
pub fn coefficients(
    boundary: C,
    offsets: &[f64],
    component_index: f64,
    config: Configuration,
) -> Result<Vec<C>, Error> {
    let n = offsets.len();
    if n < 2 {
        return Err(Error::UnsupportedComponents);
    }
    let mut sum = 0.0;
    for offset in offsets {
        sum += offset;
    }
    let mean = sum / n as f64;
    let deviations: Vec<f64> = offsets.iter().map(|o| o / mean + -1.0).collect();
    let weights: Vec<f64> = deviations.iter().map(|d| ((1.0 - d) * 0.5) / mean).collect();
    let shift = config.offset_scale * -component_index;
    let mut accumulated = vec![0.0; n + 1];
    let mut product = vec![0.0; n + 1];
    for excluded in 0..n {
        product.fill(0.0);
        product[0] = 1.0;
        for j in (0..n).filter(|&j| j != excluded) {
            if product[n] != 0.0 {
                return Err(Error::NumericalFailure);
            }
            let mut next = vec![0.0; n + 1];
            let s = shift * deviations[j];
            for u in 0..n {
                next[u] = weights[j].mul_add(product[u], next[u]);
                next[u + 1] = product[u].mul_add(s, next[u + 1]);
            }
            product = next;
        }
        for (a, p) in accumulated.iter_mut().zip(&product) {
            *a += p;
        }
    }
    if accumulated[n] != 0.0 {
        return Err(Error::NumericalFailure);
    }
    let weight = weights[n - 2];
    let s = -(component_index * config.offset_scale) * deviations[n - 1];
    let mut last = vec![0.0; n + 1];
    for u in 0..n {
        last[u] = weight.mul_add(product[u], last[u]);
        last[u + 1] = s.mul_add(product[u], last[u + 1]);
    }
    Ok(last
        .iter()
        .enumerate()
        .map(|(k, p)| C {
            re: 0.0 - p * boundary.re,
            im: (-p).mul_add(boundary.im, if k == 0 { config.leading_imaginary as f64 } else { accumulated[k - 1] }),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// These roots lie within 0.01 of the stored ones, with the
    /// configuration (π, 0).
    #[test]
    fn startup_self_test_roots() {
        let c = coefficients(
            C { re: 1021.37_f64, im: (-671.371_f64) },
            &[174.443, 174.458, 174.511],
            2.0,
            Configuration { offset_scale: std::f64::consts::PI, leading_imaginary: 0 },
        )
        .unwrap();
        let roots = dsp::numeric::polynomial::roots(&c).unwrap();
        let expected =
            [C { re: -0.57144, im: 0.628555 }, C { re: 0.351725, im: 0.0738063 }, C { re: -0.250552, im: 0.0131108 }];
        assert_eq!(roots.len(), expected.len());
        for e in expected {
            assert!(roots.iter().any(|z| (z - e).norm() < 0.01), "{roots:?}");
        }
    }

    #[test]
    fn one_component_is_unsupported() {
        let config = Configuration { offset_scale: 1.0, leading_imaginary: 0 };
        assert_eq!(coefficients(C::ONE, &[1.0], 2.0, config), Err(Error::UnsupportedComponents));
    }
}
