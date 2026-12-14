//! One mode per coupled string (component) at one partial, from the
//! boundary at the bridge and the components' offsets.
use crate::coupled_polynomial::{self, Configuration, Error};
use dsp::numeric::complex::{Complex64 as C, quotient};
use dsp::numeric::polynomial;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Mode {
    pub(crate) frequency: f64,
    pub(crate) damping: f64,
}

pub(crate) struct Input<'a> {
    pub boundary: C,
    pub rate: f64,
    pub base_frequency: f64,
    pub component_index: f64,
    pub damping_ratio: f64,
    pub offsets: &'a [f64],
    pub configuration: Configuration,
}

/// One component: f + im(1/b)·rate/(−π) (fused) and
/// 2·rate·re(1/b). Several: the roots of the coupling
/// polynomial (padded with zeros to one per component), frequency
/// |(2π f + re)/2π| and damping im, ordered by descending
/// damping + frequency·1e-16 (fused), each damping at least the first's
/// over `damping_ratio`; both rounded to float.
pub(crate) fn solve(input: &Input<'_>) -> Result<Vec<Mode>, Error> {
    let n = input.offsets.len();
    if n == 0 {
        return Err(Error::UnsupportedComponents);
    }
    let round = |x: f64| x as f32 as f64;
    if n == 1 {
        let pi = std::f64::consts::PI;
        let frequency = round((input.rate / -pi).mul_add(quotient(C::ONE, input.boundary).im, input.base_frequency));
        let damping = round((input.rate + input.rate) * quotient(C::ONE, input.boundary).re);
        return Ok(vec![Mode { frequency, damping }]);
    }
    let coefficients =
        coupled_polynomial::coefficients(input.boundary, input.offsets, input.component_index, input.configuration)?;
    let mut roots = polynomial::roots(&coefficients).map_err(Error::RootSolver)?;
    roots.resize(n, C::ZERO);
    let pi = std::f64::consts::PI;
    let tau = std::f64::consts::TAU;
    let base = (input.base_frequency + input.base_frequency) * pi;
    let frequency: Vec<f64> = roots.iter().map(|z| ((base + z.re) / tau).abs()).collect();
    let key = |i: usize| frequency[i].mul_add(1.0e-16_f64, roots[i].im);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| key(b).total_cmp(&key(a)));
    let floor = roots[order[0]].im / input.damping_ratio;
    Ok(order
        .iter()
        .map(|&i| {
            let d = roots[i].im;
            Mode { frequency: round(frequency[i]), damping: round(if d < floor { floor } else { d }) }
        })
        .collect())
}
