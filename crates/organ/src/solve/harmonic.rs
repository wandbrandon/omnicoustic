//! The harmonic-balance solves' DFT tables over one period of
//! [`PERIOD_SAMPLES`] samples (a cached object, built once), for 1 to 30
//! harmonics; the flue and the reed
//! autotune share them.
//!
//! With H = harmonics + 1 rows (harmonic 0 to `harmonics`):
//! * analysis: cos(r·t·2π/128)/128 and −sin(r·t·2π/128)/128, H × 128;
//! * synthesis: 1, 2cos(k·t·2π/128) and −2sin(k·t·2π/128) per sample,
//!   128 × 2H, column 0 the constant and column H (the sine of harmonic
//!   0) zero; the compact synthesis drops that zero column, 128 × 2H − 1.
//!
//! The angles come by rotation, not from `sin`/`cos`: each row (or
//! sample) rotates the previous row's step by (cos, sin)(2π/128), and each
//! entry rotates the last by the step, every rotation two fused
//! multiply-adds. So row 0's step is (fma(c, c, s²), fma(−s, c, c·s)),
//! not exactly (1, 0), and the tables are exactly the original's.

use faer::Mat;
use std::sync::OnceLock;

/// Samples per period.
pub const PERIOD_SAMPLES: usize = 128;

/// The largest harmonic count the tables are built for.
pub const MAX_HARMONICS: usize = 30;

/// cos(2π/128) and sin(2π/128), the original's constants.
const STEP_COS: f64 = 0.9987954562051724;
const STEP_SIN: f64 = 0.049067674327418015;

/// The tables for one harmonic count.
#[derive(Debug, Clone, PartialEq)]
pub struct HarmonicDft {
    pub harmonics: usize,
    /// H × 128: cos(r·θ_t)/128.
    pub analysis_cos: Mat<f64>,
    /// H × 128: −sin(r·θ_t)/128.
    pub analysis_sin: Mat<f64>,
    /// 128 × 2H: 1, 2cos(k·θ_t) for k = 1..H, then 0, −2sin(k·θ_t).
    pub synthesis: Mat<f64>,
    /// 128 × (2H − 1): the synthesis without the zero sine column.
    pub synthesis_compact: Mat<f64>,
}

/// One rotation step: the next step (cos, sin) from the previous one,
/// and the negated sine the entries rotate with.
fn next_step(cos: f64, sin: f64) -> (f64, f64, f64) {
    let c = cos.mul_add(STEP_COS, sin * -STEP_SIN);
    let t = cos * STEP_SIN;
    let s = sin.mul_add(STEP_COS, t);
    let minus_s = -sin.mul_add(STEP_COS, t);
    (c, s, minus_s)
}

impl HarmonicDft {
    /// Builds the tables for `harmonics` (1 to 30).
    pub fn build(harmonics: usize) -> Self {
        let rows = harmonics + 1;
        let n = PERIOD_SAMPLES;
        let mut analysis_cos = Mat::zeros(rows, n);
        let mut analysis_sin = Mat::zeros(rows, n);
        let (mut cos, mut sin) = (STEP_COS, -STEP_SIN);
        for r in 0..rows {
            let (c3, s4, m5) = next_step(cos, sin);
            // The angle before t = 0 is one step back.
            let (mut ci, mut si) = (c3, m5);
            for t in 0..n {
                let cn = ci.mul_add(c3, si * m5);
                analysis_cos[(r, t)] = cn * 0.0078125;
                si = si.mul_add(c3, s4 * ci);
                analysis_sin[(r, t)] = si * -0.0078125;
                ci = cn;
            }
            cos = c3;
            sin = s4;
        }
        let mut synthesis = Mat::zeros(n, 2 * rows);
        let mut synthesis_compact = Mat::zeros(n, 2 * harmonics + 1);
        let (mut cos, mut sin) = (STEP_COS, -STEP_SIN);
        for t in 0..n {
            synthesis[(t, 0)] = 1.0;
            synthesis[(t, rows)] = 0.0;
            synthesis_compact[(t, 0)] = 1.0;
            let (c3, s4, m5) = next_step(cos, sin);
            let (mut ci, mut si) = (1.0f64, 0.0f64);
            for k in 1..=harmonics {
                let cn = ci.mul_add(c3, si * m5);
                si = si.mul_add(c3, s4 * ci);
                synthesis[(t, k)] = cn + cn;
                synthesis[(t, rows + k)] = si * -2.0;
                synthesis_compact[(t, k)] = cn + cn;
                synthesis_compact[(t, harmonics + k)] = si * -2.0;
                ci = cn;
            }
            cos = c3;
            sin = s4;
        }
        Self { harmonics, analysis_cos, analysis_sin, synthesis, synthesis_compact }
    }
}

/// The tables for `harmonics`, built once per count and shared; None
/// outside 1 to 30 (where the original asserts).
pub fn harmonic_dft(harmonics: usize) -> Option<&'static HarmonicDft> {
    static TABLES: [OnceLock<HarmonicDft>; MAX_HARMONICS] = [const { OnceLock::new() }; MAX_HARMONICS];
    let slot = TABLES.get(harmonics.checked_sub(1)?)?;
    Some(slot.get_or_init(|| HarmonicDft::build(harmonics)))
}
