//! Stretch tuning: the per-key frequency table and the per-note
//! multiplier that applies it.
//!
//! The solver makes the log2 frequencies `x[k]` of keys 8..=114 satisfy, as
//! hard constraints, `x[61]` = log2(reference) (A4) and, for each key pair a
//! tuning interval apart, `x[k + interval] − x[k]` = the interval at which
//! the coinciding partials of the two inharmonic strings beat-free match.
//! The remaining freedom minimises a sine-windowed second and third
//! difference of x (a KKT system solved densely). Keys 0..=7 and 115..=127
//! continue the end ratios geometrically.

use dsp::math::{Rounding, continued_fraction};
use dsp::signal::biquad::Biquad;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    /// Interval outside 1..=107.
    #[error("interval outside 1..=107")]
    Interval,
    /// Fewer than 128 inharmonicity values.
    #[error("fewer than 128 inharmonicity values")]
    Inharmonicity,
    /// Singular system or residual above 1e-6.
    #[error("singular system or residual above 1e-6")]
    Solve,
}

/// What the solver reads.
pub struct Input<'a> {
    /// Reference frequency in Hz (440 for the D4 model). Pins key 69.
    pub reference_frequency: f32,
    /// The preset's Octave Stretching; scales B.
    pub inharmonicity_scale: f32,
    /// The tuning interval in semitones.
    pub interval: i32,
    /// The matched partial number per key, evaluated linearly with
    /// clamped ends.
    pub partial_curve: &'a dyn Fn(f32) -> f32,
    /// [`smoothing`] of the model's and the preset's values.
    pub smoothing: f32,
    /// Protected weight of the second-difference term; the original
    /// returns 1.0.
    pub second_difference_weight: f64,
    /// Inharmonicity B per key 0..=127, equal to the key-physics quadratic.
    pub inharmonicity: &'a [f64],
}

impl<'a> std::fmt::Debug for Input<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Input").finish_non_exhaustive()
    }
}

/// The highest partial number considered.
const PARTIAL_LIMIT: u32 = 15;
const KEYS: usize = 107; // keys 8..=114
const FIRST_KEY: usize = 8;
const A4: usize = 69 - FIRST_KEY;
const THIRD_DIFFERENCE_WEIGHT: f64 = 100.0;

/// `1 - (1 - clamp(model)) * (1 - clamp(preset))`, each
/// clamped to [0, 1] with negatives treated as 0.
pub fn smoothing(model: f32, preset: f32) -> f32 {
    let rest = |v: f32| if v < 0.0 { 1.0 } else { 1.0 - v.min(1.0) };
    1.0 - rest(preset) * rest(model)
}

/// Interval ratio rounded to quarters, `round(4 * 2^(n/12)) / 4`, and its
/// continued-fraction approximation p/q (tolerance 1e-5).
fn interval_ratio(interval: i32) -> (f64, f64, f64) {
    let quarters = ((interval as f64 / 12.0).exp2() * 4.0) as f32;
    let ratio = quarters.round() as i32 as f64 / 4.0;
    let (p, q) = continued_fraction(ratio, Rounding::Nearest);
    (ratio, p, q)
}

/// A Butterworth low-pass biquad at
/// `cutoff` (fraction of Nyquist), run in f32 over the input extended with
/// its last value, its output advanced by the peak of the impulse response
/// over round(1 / cutoff) samples.
fn smooth(values: &[f32], cutoff: f32) -> Vec<f32> {
    let cutoff = cutoff.max(1.0e-5_f32).min(0.999999_f32);
    let (sin, cos) = (cutoff as f64 * std::f64::consts::PI).sin_cos();
    let alpha = sin * std::f64::consts::FRAC_1_SQRT_2;
    let g = 1.0 / (alpha + 1.0);
    let b0 = 0.5 * (1.0 - cos) * g;
    let b1 = (1.0 - cos) * g;
    let a1 = -2.0 * cos * g;
    let a2 = (1.0 - alpha) * g;
    let section = Biquad::new([b0, b1, b0], [a1, a2]);
    let run = |input: &mut dyn Iterator<Item = f32>| -> Vec<f32> {
        let mut filter = section;
        input.map(|x| filter.tick(x)).collect()
    };
    let span = (1.0 / cutoff).round() as usize;
    let impulse = run(&mut (0..span).map(|i| if i == 0 { 1.0 } else { 0.0 }));
    let mut delay = 0;
    for (i, h) in impulse.iter().enumerate() {
        if h.abs() > impulse[delay].abs() {
            delay = i;
        }
    }
    let last = values.len() - 1;
    let out = run(&mut (0..values.len() + delay).map(|i| values[i.min(last)]));
    out[delay..].to_vec()
}

/// Target log2 frequency ratio of each key pair (k, k + interval) for keys
/// k = 8.. : partial r*n of the lower string coincides with partial n of
/// the upper, each partial at n*sqrt(1 + B n^2)/sqrt(1 + B) of its string's
/// fundamental.
fn targets(input: &Input<'_>, ratio: f64, p: f64, q: f64) -> Vec<f32> {
    let limit = PARTIAL_LIMIT / p.abs().round() as u32;
    let q = if p < 0.0 { -q.round() } else { q.round() } as i32;
    let partial = |key: usize| ((input.partial_curve)(key as f32).round() as i32).min(limit as i32) * q;
    let count = KEYS + 1 - input.interval as usize;
    let scale = input.inharmonicity_scale as f64;
    (0..count - 1)
        .map(|i| {
            let lower = input.inharmonicity[FIRST_KEY + i] * scale;
            let upper = input.inharmonicity[FIRST_KEY + input.interval as usize + i] * scale;
            let n = partial(FIRST_KEY + i);
            let n2 = ((n as f32) * (n as f32)) as f64;
            let rn = ratio * n as f64;
            let low = rn * (rn * rn * lower + 1.0).sqrt() / (lower + 1.0).sqrt();
            let high = n as f64 * (n2 * upper + 1.0).sqrt() / (upper + 1.0).sqrt();
            (low / high).log2() as f32
        })
        .collect()
}

/// Dense column-major matrix of the KKT system, `size` x `size`.
fn system(input: &Input<'_>) -> (usize, Vec<f64>) {
    let window: Vec<f64> = (0..KEYS).map(|k| ((k + 1) as f64 * std::f64::consts::PI / 107.0).sin()).collect();
    let mut hessian = vec![0.0; KEYS * KEYS];
    let mut add = |rows: &[(usize, f64)], weight: f64| {
        for &(i, a) in rows {
            for &(j, b) in rows {
                hessian[j * KEYS + i] += weight * a * b;
            }
        }
    };
    for (i, s) in window.iter().take(KEYS - 2).enumerate() {
        add(&[(i, -s), (i + 1, 2.0 * s), (i + 2, -s)], input.second_difference_weight);
    }
    for (i, s) in window.iter().take(KEYS - 3).enumerate() {
        add(&[(i, *s), (i + 1, -3.0 * s), (i + 2, 3.0 * s), (i + 3, -s)], THIRD_DIFFERENCE_WEIGHT);
    }
    let interval = input.interval as usize;
    let size = 2 * KEYS + 1 - interval;
    let mut matrix = vec![0.0; size * size];
    for c in 0..KEYS {
        matrix[c * size..c * size + KEYS].copy_from_slice(&hessian[c * KEYS..(c + 1) * KEYS]);
    }
    let mut set = |r: usize, c: usize, v: f64| matrix[c * size + r] = v;
    set(A4, KEYS, 1.0);
    set(KEYS, A4, 1.0);
    for i in 0..KEYS - interval {
        let row = KEYS + 1 + i;
        set(i, row, -1.0);
        set(row, i, -1.0);
        set(interval + i, row, 1.0);
        set(row, interval + i, 1.0);
    }
    (size, matrix)
}

/// Gaussian elimination with partial pivoting on a column-major matrix.
fn solve_dense(size: usize, matrix: &[f64], rhs: &[f64]) -> Option<Vec<f64>> {
    let mut a: Vec<Vec<f64>> = (0..size).map(|r| (0..size).map(|c| matrix[c * size + r]).collect()).collect();
    let mut b = rhs.to_vec();
    for col in 0..size {
        let pivot = (col..size).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[pivot][col] == 0.0 {
            return None;
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        for row in col + 1..size {
            let f = a[row][col] / a[col][col];
            if f != 0.0 {
                for k in col..size {
                    a[row][k] -= f * a[col][k];
                }
                b[row] -= f * b[col];
            }
        }
    }
    let mut x = vec![0.0; size];
    for row in (0..size).rev() {
        let s: f64 = (row + 1..size).map(|k| a[row][k] * x[k]).sum();
        x[row] = (b[row] - s) / a[row][row];
    }
    Some(x)
}

/// The right-hand side and matrix of the system, as assembled before the
/// solve, for comparison with reference values.
///
/// # Errors
///
/// [`Error::Interval`] for an interval outside 1 to 107 keys. [`Error::Inharmonicity`] for
/// fewer than 128 inharmonicity values.
pub fn assemble(input: &Input<'_>) -> Result<(Vec<f64>, usize, Vec<f64>), Error> {
    if !(1..=KEYS as i32).contains(&input.interval) {
        return Err(Error::Interval);
    }
    if input.inharmonicity.len() < 128 {
        return Err(Error::Inharmonicity);
    }
    let (ratio, p, q) = interval_ratio(input.interval);
    let mut targets = targets(input, ratio, p, q);
    if input.smoothing as f64 > 1e-4 && !targets.is_empty() {
        let first = targets[0];
        let shifted: Vec<f32> = targets.iter().map(|t| t - first).collect();
        targets = smooth(&shifted, input.smoothing).into_iter().map(|t| t + first).collect();
    }
    let mut rhs = vec![0.0; KEYS];
    rhs.push((input.reference_frequency as f64).log2());
    rhs.extend(targets.iter().map(|&t| t as f64));
    let (size, matrix) = system(input);
    Ok((rhs, size, matrix))
}

/// The 128-entry key frequency table.
///
/// # Errors
///
/// As [`assemble`], plus [`Error::Solve`] when the tuning system is singular or its solution
/// leaves a residual above 1e-6.
pub fn solve(input: &Input<'_>) -> Result<[f32; 128], Error> {
    let (rhs, size, matrix) = assemble(input)?;
    let x = solve_dense(size, &matrix, &rhs).ok_or(Error::Solve)?;
    let residual: f64 = (0..size)
        .map(|r| {
            let row: f64 = (0..size).map(|c| matrix[c * size + r] * x[c]).sum();
            (row - rhs[r]).powi(2)
        })
        .sum::<f64>()
        .sqrt();
    if residual > 1e-6 {
        return Err(Error::Solve);
    }
    let mut table = [0f32; 128];
    for k in FIRST_KEY..FIRST_KEY + KEYS {
        table[k] = x[k - FIRST_KEY].exp2() as f32;
    }
    let low = table[9] / table[8];
    for k in 0..FIRST_KEY {
        table[k] = (table[8] as f64 * (low as f64).powi(k as i32 - 8)) as f32;
    }
    let last = FIRST_KEY + KEYS - 1;
    let high = table[last] / table[last - 1];
    for k in last + 1..128 {
        table[k] = (table[last] as f64 * (high as f64).powi((k - last) as i32)) as f32;
    }
    Ok(table)
}

/// Per-note ratio:
/// `table[key]·exp2f((pitch − key)/12) / (float)(exp2((pitch − 69)/12)·reference)`,
/// the table's deviation from equal temperament at the record's pitch
/// (host `exp2f` / `exp2`). The 69 is a protected value (clamped to 100).
pub fn key_ratio(table: &[f32; 128], key: u32, pitch: f32, reference: f32) -> f32 {
    let detune = ((pitch - key as f32) / 12.0).exp2();
    let equal = ((pitch as f64 - 69.0) / 12.0).exp2();
    (table[key as usize] * detune) / (equal * reference as f64) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_ratios_round_to_quarters() {
        assert_eq!(interval_ratio(12), (2.0, 2.0, 1.0));
        assert_eq!(interval_ratio(19), (3.0, 3.0, 1.0));
        // Rounding 1.5 away from zero makes the expansion end negative;
        // the caller takes |p| and q with p's sign.
        assert_eq!(interval_ratio(7), (1.5, -3.0, -2.0));
        assert_eq!(interval_ratio(24), (4.0, 4.0, 1.0));
    }

    #[test]
    fn smoothing_combines_model_and_preset() {
        assert_eq!(smoothing(0.078947365, 0.0), 0.078947365);
        assert_eq!(smoothing(0.5, 0.5), 0.75);
        assert_eq!(smoothing(-1.0, 2.0), 1.0);
    }

    #[test]
    fn without_inharmonicity_octaves_are_pure() {
        let curve = |_: f32| 1.0;
        let b = vec![0.0; 128];
        let input = Input {
            reference_frequency: 440.0,
            inharmonicity_scale: 1.0,
            interval: 12,
            partial_curve: &curve,
            smoothing: 0.0,
            second_difference_weight: 1.0,
            inharmonicity: &b,
        };
        let table = solve(&input).unwrap();
        for k in 0..128 {
            let equal = 440.0 * ((k as f64 - 69.0) / 12.0).exp2();
            assert!((table[k] as f64 / equal - 1.0).abs() < 1e-6, "{k}: {}", table[k]);
        }
    }
}
