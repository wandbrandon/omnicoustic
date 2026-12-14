//! The mode tables of one mode array, one row per partial below the band
//! limit and one column per coupled component (string). The boundary at
//! the bridge is the caller's: the offset curves blended at the pitch.
use crate::coupled_modes::{self, Input as SolverInput};
use crate::coupled_polynomial::Configuration;
use dsp::numeric::complex::Complex64;
use dsp::rng::Xorshift128;

#[derive(Debug)]
pub struct Input<'a> {
    /// The partial indices.
    pub indices: &'a [f32],
    pub component_offsets: &'a [f32],
    pub component_curvatures: &'a [f32],
    pub base_frequency: f64,
    pub frequency_scale: f64,
    pub quadratic: f64,
    pub first_index: f32,
    pub sample_rate: f32,
    pub band_limit: f32,
    pub pitch_query: f32,
    pub random_control: f32,
    pub damping_ratio: f32,
    pub configuration: Configuration,
}
#[derive(Debug)]
pub struct Tables {
    pub components: usize,
    pub rows: usize,
    /// Row-major (one row per partial), rounded to float as stored.
    pub frequencies: Vec<f32>,
    pub damping: Vec<f32>,
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the test of the seeding and the number of draws"))]
    pub(crate) final_random_state: Xorshift128,
}
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error<B> {
    /// The caller's boundary failed.
    #[error("boundary: {0}")]
    Boundary(#[source] B),
    #[error("coupled solver: {0}")]
    Solver(#[source] crate::coupled_polynomial::Error),
}

/// `boundary(frequency, rate)` is the complex boundary at a
/// partial's frequency (float) and the solver rate (float). The components
/// are ordered by offset (libc++ `std::sort`); per partial i:
/// f = (scale·i)·sqrt(fma(q + c₀, i², 1)), stopping at
/// 0.99·min(rate/2, band limit); the boundary times
/// fma(u − 1/2, control, 1) for the next xorshift draw u (seeded by
/// fma(pitch, 10, 10000) in float, then three LCG steps); component j's
/// offset fma(base, fma(i²·c_order(j), 1/2, 1), o_j); the modes of the
/// coupled solver. Finally each component's column is bubble-sorted by
/// frequency, damping moving along.
///
/// # Errors
///
/// [`Error::Boundary`] when `boundary` fails at a partial. [`Error::Solver`] when the coupled
/// solver fails for a partial ([`crate::coupled_polynomial::Error`]).
pub fn construct<B>(
    input: &Input<'_>,
    mut boundary: impl FnMut(f32, f32) -> Result<Complex64, B>,
) -> Result<Tables, Error<B>> {
    let n = input.component_offsets.len();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| input.component_offsets[a].total_cmp(&input.component_offsets[b]));
    let rate = input.frequency_scale * input.first_index as f64;
    let c0 = input.quadratic + input.component_curvatures[0] as f64;
    let seed = input.pitch_query.mul_add(10.0, 10000.0) as i32 as u32;
    let mut random = Xorshift128::seeded(seed);
    let mut frequencies = Vec::new();
    let mut damping = Vec::new();
    for &index in input.indices {
        let index = index as f64;
        let squared = index * index;
        let frequency = (input.frequency_scale * index) * c0.mul_add(squared, 1.0).sqrt();
        let half = input.sample_rate * 0.5;
        let limit = if half < input.band_limit { half } else { input.band_limit };
        if frequency >= limit as f64 * 0.99_f64 {
            break;
        }
        let raw = boundary(frequency as f32, rate as f32).map_err(Error::Boundary)?;
        let offsets: Vec<f64> = (0..n)
            .map(|j| {
                let curvature = (squared * input.component_curvatures[order[j]] as f64).mul_add(0.5, 1.0);
                input.base_frequency.mul_add(curvature, input.component_offsets[j] as f64)
            })
            .collect();
        let factor = random.centred_f64().mul_add(input.random_control as f64, 1.0);
        let modes = coupled_modes::solve(&SolverInput {
            boundary: Complex64 { re: raw.re * factor, im: raw.im * factor },
            rate,
            base_frequency: frequency,
            component_index: index,
            damping_ratio: input.damping_ratio as f64,
            offsets: &offsets,
            configuration: input.configuration,
        })
        .map_err(Error::Solver)?;
        for mode in modes {
            frequencies.push(mode.frequency as f32);
            damping.push(mode.damping as f32);
        }
    }
    let rows = if n == 0 { 0 } else { frequencies.len() / n };
    loop {
        let mut changed = false;
        for column in 0..n {
            for row in 1..rows {
                let (previous, current) = ((row - 1) * n + column, row * n + column);
                if frequencies[current] < frequencies[previous] {
                    frequencies.swap(current, previous);
                    damping.swap(current, previous);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    Ok(Tables { components: n, rows, frequencies, damping, final_random_state: random })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(indices: &[f32]) -> Input<'_> {
        Input {
            indices,
            component_offsets: &[0.],
            component_curvatures: &[0.],
            base_frequency: 440.,
            frequency_scale: 440.,
            quadratic: 0.,
            first_index: 1.,
            sample_rate: 48000.,
            band_limit: 18000.,
            pitch_query: 69.,
            random_control: 0.,
            damping_ratio: 2.,
            configuration: Configuration { offset_scale: 1., leading_imaginary: 0 },
        }
    }
    #[test]
    fn cutoff_stops_boundary_calls_and_random_draws_before_excluded_row() {
        let mut input = input(&[1., 2., 3.]);
        input.sample_rate = 1000.;
        let mut calls = 0;
        let tables = construct(&input, |frequency, rate| {
            calls += 1;
            assert_eq!((frequency, rate), (440., 440.));
            Ok::<_, !>(Complex64 { re: 4., im: 0. })
        })
        .unwrap();
        assert_eq!(tables.frequencies, [440.]);
        assert_eq!(tables.damping, [220.]);
        assert_eq!(calls, 1);
        // fma(69, 10, 10000) = 10690, three LCG steps, one draw.
        let mut seed = Xorshift128([0x29c2, 0x9ad713d3, 0x5dcfeb10, 0x29862609]);
        seed.draw();
        assert_eq!(tables.final_random_state, seed);
    }
    #[test]
    fn final_column_sort_moves_damping_with_each_frequency() {
        let tables = construct(&input(&[3., 1., 2.]), |frequency, _| {
            Ok::<_, !>(Complex64 { re: frequency as f64 / 440., im: 0. })
        })
        .unwrap();
        assert_eq!(tables.frequencies, [440., 880., 1320.]);
        assert_eq!(tables.damping, [880., 440., (880f64 / 3.) as f32]);
    }
}
