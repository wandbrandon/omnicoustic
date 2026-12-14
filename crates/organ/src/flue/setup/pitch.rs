//! A pipe's pitch: the organ's tuning (a temperament and the diapason),
//! the key folded into a stop's compass, the per-pipe random detune and
//! the evaluation pitch the stop's curves are read at.

use super::curve::{self, CurveReadError};
use crate::shared::draw_fraction;
use dsp::rng::Xorshift128;
use library::Curve;
use library::instrument::organ::KeyRange;
pub use library::preset::organ::Temperament;

/// Degrees 1..=11 of each temperament, cents, as the program derives them
/// from its frequency ratios (1200·log2 of the ratio in float, read back
/// from the original). Degree 0 is 0 cents.
const DEGREES: [[f32; 11]; 14] = [
    [100.0, 200.0, 300.0, 400.0, 500.0, 600.0, 700.0, 800.0, 900.0, 1000.0, 1100.0],
    [
        90.2252731, 203.909973, 294.135101, 407.819763, 498.045105, 611.729797, 701.954956, 792.180176, 905.864868,
        996.090088, 1109.7749,
    ],
    [
        70.6723022, 203.909973, 294.13501, 386.313568, 498.045105, 590.223633, 701.954956, 772.62738, 884.358643,
        996.090088, 1088.2688,
    ],
    [
        76.0491638, 193.156998, 310.26474, 386.31366, 503.421478, 579.470764, 696.578491, 772.62738, 889.735291,
        1006.84302, 1082.89221,
    ],
    [
        90.2801666, 194.556976, 294.168335, 389.1138, 498.055939, 588.336365, 697.27832, 792.22406, 891.835327,
        996.112, 1091.05798,
    ],
    [
        90.2247543, 192.175018, 294.135193, 390.187286, 498.045197, 588.270081, 696.058655, 792.179993, 888.2323,
        996.090088, 1092.14221,
    ],
    [
        90.2249603, 193.156998, 294.13501, 386.31366, 498.045197, 590.223694, 696.578491, 792.179993, 889.735291,
        996.089966, 1088.2688,
    ],
    [
        87.2924271, 200.0, 307.82019, 390.225159, 502.932648, 590.225159, 700.0, 784.360107, 895.112671, 1005.86523,
        1090.2251,
    ],
    [
        86.8020248, 193.156998, 297.80014, 386.31366, 503.421692, 584.847046, 696.578491, 788.757202, 889.735291,
        1006.84302, 1082.89209,
    ],
    [
        86.3136673, 193.156998, 288.268768, 386.31366, 496.089539, 586.313782, 696.578491, 786.313782, 889.735291,
        992.179138, 1086.31372,
    ],
    [100.0, 200.0, 300.0, 400.0, 500.0, 600.0, 700.0, 800.0, 900.0, 1000.0, 1100.0],
    [
        94.1349945, 196.089966, 298.045013, 392.179993, 501.954956, 592.179993, 698.044983, 796.089966, 894.13501,
        1000.0, 1090.22498,
    ],
    [
        98.0499573, 198.699936, 299.350098, 397.399933, 500.649963, 596.10022, 699.350098, 797.400024, 898.049988,
        998.700134, 1096.75,
    ],
    [
        99.6100006, 199.2099, 298.820129, 398.429779, 500.390015, 597.640015, 699.609985, 799.2099, 898.819946,
        998.429993, 1098.03003,
    ],
];

/// The cents of a temperament's 12 degrees, the first 0.
fn degree_cents(temperament: Temperament) -> [f32; 12] {
    let mut out = [0.0f32; 12];
    out[1..].copy_from_slice(&DEGREES[temperament.index() as usize]);
    out
}

/// Every MIDI key's frequency under one temperament and diapason.
#[derive(Debug, Clone, PartialEq)]
pub struct Tuning {
    /// Hz per key 0..128.
    pub frequencies: [f32; 128],
}

impl Tuning {
    /// f(k) = diapason · 2^((cents(k mod 12)/100 + (k − k mod 12) − 69)/12),
    /// the exponent summed in double and rounded to float before the −69.
    pub fn new(diapason_hz: f32, temperament: Temperament) -> Self {
        let cents = degree_cents(temperament);
        let mut frequencies = [0.0f32; 128];
        for (k, f) in frequencies.iter_mut().enumerate() {
            let degree = k % 12;
            let octave = (k - degree) as f64;
            let exponent = ((cents[degree] as f64 / 100.0 + octave) as f32 - 69.0) / 12.0;
            *f = diapason_hz * 2.0f32.powf(exponent);
        }
        Self { frequencies }
    }

    /// The frequency of `key`, Hz (keys below 128).
    pub fn frequency(&self, key: u32) -> Option<f32> {
        self.frequencies.get(key as usize).copied()
    }
}

/// The fractional MIDI number of `hz` against a reference pitch at A4:
/// fma(log2(hz/reference), 12, 69).
pub fn hz_to_midi(hz: f32, reference_hz: f32) -> f32 {
    (hz / reference_hz).log2().mul_add(12.0, 69.0)
}

/// The key `low + index + offset` folded by whole octaves into
/// [low, high] (integer arithmetic, C division): mixture ranks break back
/// into the compass this way.
pub fn fold_key(low: i32, high: i32, index: i32, offset: i32) -> i32 {
    let mut p = index.wrapping_add(low).wrapping_add(offset);
    let above = p.wrapping_sub(high);
    if above != 0 && p >= high {
        p = p.wrapping_add((above / 12).wrapping_mul(-12)).wrapping_sub(12);
    }
    let below = low.wrapping_sub(p);
    if below != 0 && p <= low {
        return low.wrapping_add((below / 12).wrapping_mul(12).wrapping_sub(below)).wrapping_add(12);
    }
    p
}

/// Why a pipe's key range cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyRangeError {
    #[error("the footage curve changes value between keys that are not adjacent")]
    BrokenFootage,
    #[error("the key lies outside the footage curve's runs")]
    OutsideRuns,
}

/// A pipe's key span: the keys its evaluation pitch is clamped to, and
/// whether it is empty (the range is switched off or misses the run).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySpan {
    pub low: u32,
    pub high: u32,
    pub empty: bool,
}

/// The keys around `key` over which the footage ratio is constant (a
/// mixture rank's run between two breaks), intersected with `range`:
/// the evaluation pitch is clamped to it. A curve without knots gives
/// `range` itself.
pub fn key_range(range: KeyRange, footage: &Curve, key: u32) -> Result<KeySpan, KeyRangeError> {
    let knots = &footage.knots;
    let n = knots.len();
    let intersect = |start: u32, end: u32| {
        Ok(if range.disabled || start > range.high || end < range.low {
            KeySpan { low: 0, high: 0, empty: true }
        } else {
            KeySpan { low: start.max(range.low), high: range.high.min(end), empty: false }
        })
    };
    if n == 0 {
        return Ok(KeySpan { low: range.low, high: range.high, empty: range.disabled });
    }
    let knot = |i: usize| knots.get(i).copied().unwrap_or(f32::NAN) as u32;
    let value = |i: usize| footage.values.get(i).copied().unwrap_or(f32::NAN);
    let mut start = knot(0);
    let mut end = knot(1);
    let mut run_value = value(0);
    let mut i = 1;
    while i < n {
        if value(i) == run_value {
            end = knot(i);
            i += 1;
            continue;
        }
        let (previous, current) = (knot(i - 1), knot(i));
        if current.wrapping_sub(previous) != 1 {
            return Err(KeyRangeError::BrokenFootage);
        }
        if start <= key && key <= end {
            return intersect(start, end);
        }
        run_value = value(i);
        start = current;
        end = current;
        i += 1;
    }
    if key < start || end < key {
        return Err(KeyRangeError::OutsideRuns);
    }
    intersect(start, end)
}

/// The per-pipe detune draw: a xorshift128 seeded from `seed`, advanced
/// `steps` times; the next output as a fraction of 2³² (rounded to float).
pub fn detune_draw(seed: u32, steps: u32) -> f32 {
    let mut rng = Xorshift128::seeded(seed);
    for _ in 0..steps {
        rng.draw();
    }
    draw_fraction(&mut rng)
}

/// The footage curve as the pipe reads it: extended flat to cover the
/// stop's curve range (a knot added at its low end, the last knot moved
/// up to its high end, or a knot with the last value added at the high
/// end when that falls inside the curve).
pub fn extend_footage(footage: &Curve, range: KeyRange) -> Result<Curve, PitchError> {
    let mut knots = footage.knots.clone();
    let mut values = footage.values.clone();
    if knots.is_empty() {
        return Ok(footage.clone());
    }
    let low = range.low as f32;
    if low <= knots[0] {
        if low < knots[0] {
            knots.insert(0, low);
            values.insert(0, values[0]);
        }
    } else if knots[knots.len() - 1] < low {
        return Err(PitchError::FootageBelowRange);
    }
    let last = knots.len() - 1;
    let high = range.high as f32;
    if high <= knots[last] {
        if high < knots[last] && !knots.contains(&high) {
            let at = knots.partition_point(|&k| k <= high);
            let v = values[last];
            knots.insert(at, high);
            values.insert(at, v);
        }
    } else {
        knots[last] = high;
    }
    Ok(Curve { knots, values })
}

/// Why a pipe's pitch cannot be set up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PitchError {
    #[error("the footage curve ends below the stop's curve range")]
    FootageBelowRange,
    #[error("the key has no tuned frequency")]
    Untuned,
    #[error(transparent)]
    KeyRange(#[from] KeyRangeError),
    #[error("the pipe's key span is empty")]
    EmptySpan,
    #[error(transparent)]
    Curve(#[from] CurveReadError),
}

/// The footage ratio at the folded key.
pub fn footage_ratio(footage: &Curve, folded_key: u32) -> Result<f32, CurveReadError> {
    curve::held(footage, folded_key as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_by_octaves() {
        assert_eq!(fold_key(36, 96, 10, 0), 46);
        // Twelve above the top folds down two octaves, as the original does.
        assert_eq!(fold_key(36, 96, 60, 12), 84);
        assert_eq!(fold_key(36, 96, 61, 12), 85);
        assert_eq!(fold_key(36, 96, 0, -5), 43);
    }

    #[test]
    fn equal_temperament_a4() {
        let t = Tuning::new(440.0, Temperament::Equal);
        assert_eq!(t.frequencies[69], 440.0);
        assert!((hz_to_midi(t.frequencies[60], 440.0) - 60.0).abs() < 1e-4);
    }
}
