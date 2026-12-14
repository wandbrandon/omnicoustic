//! The voice's random variations of a strike's mode tables (frequency
//! perturbation, phase variation, carried-strike amplitudes and bands) and
//! the triangular random range.

use dsp::math::{db_to_gain, gain_to_db};
use dsp::rng::{self, Xorshift128};
use library::instrument::VariationKind;

/// Four draws, one per lane in order, each u·2⁻³² − 1/2.
fn four_lanes(random: &mut Xorshift128) -> [f32; 4] {
    let words = [random.draw(), random.draw(), random.draw(), random.draw()];
    // u·2⁻³² − 1/2 is exact, so a fused form gives the same.
    words.map(|v| rng::unit(v) - 0.5)
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("tables of inconsistent geometry")]
    InvalidGeometry,
    #[error("the band table: {0}")]
    Bands(#[from] crate::soundboard::Error),
    /// A carried strike's amplitude variation of 0.99 or more.
    #[error("carried amplitude variation of 0.99 or more")]
    CarryVariation,
    /// A carried strike's band walk with equal bounds or a factor that is
    /// not positive.
    #[error("carried band walk with equal bounds or a factor not positive")]
    CarryBands,
}

/// The kind a stored word names (0 offset, 1 scale, any other off).
pub fn variation_kind(code: u32) -> VariationKind {
    match code {
        0 => VariationKind::Offset,
        1 => VariationKind::Scale,
        _ => VariationKind::Off,
    }
}

/// An active random modifier {mode, lo, hi}.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RandomModifier {
    pub mode: VariationKind,
    pub lo: f32,
    pub hi: f32,
}

/// `p` without a modifier, else a draw from the
/// triangle over the modifier's range with its peak at `p` (a range not
/// containing `p` collapses to `p`): up to ten tries of two draws u1, u2 of
/// the voice state, x = fma(hi − lo, u1, lo), accepted when u2 lies under the
/// triangle; the last x is kept.
pub fn random_range(p: f32, modifier: Option<RandomModifier>, state: &mut Xorshift128) -> f32 {
    random_range_with(p, modifier, &mut || state.draw())
}

/// [`random_range`] drawing from any state of the same generator (the
/// engine's, for the strike point).
pub fn random_range_with(p: f32, modifier: Option<RandomModifier>, draw: &mut dyn FnMut() -> u32) -> f32 {
    let Some(m) = modifier else { return p };
    let (a, b) = match m.mode {
        VariationKind::Offset => (p + m.lo, p + m.hi),
        VariationKind::Scale => (p * m.lo, p * m.hi),
        VariationKind::Off => return p,
    };
    let (lo, hi) = if a > b { (b, a) } else { (a, b) };
    let (lo, hi) = if lo > p || hi < p { (p, p) } else { (lo, hi) };
    let mut x = p;
    for _ in 0..10 {
        let u1 = draw();
        x = (hi - lo).mul_add(rng::unit(u1), lo);
        let u2 = rng::unit(draw());
        let accept = if x <= p { (p - lo) * u2 <= x - lo } else { u2 <= 1.0 - (x - p) / (hi - p) };
        if accept {
            break;
        }
    }
    x
}

/// The strike's frequency perturbation: per group of four values, four
/// draws c = u − 1/2 and v = fma(c, add, v·fma(c, 0.004·amount, 1)),
/// add = 2·additive; then each row's first value is held at least 0.1
/// above the previous row's.
///
/// # Errors
///
/// [`Error::InvalidGeometry`] when the stride is 0 for several rows, or the values are too few
/// for the mutated groups or the rows.
pub fn perturb_modes(
    random: &mut Xorshift128,
    values: &mut [f32],
    stride: usize,
    rows: usize,
    mutation_groups: usize,
    multiplicative_input: f32,
    additive_input: f32,
) -> Result<(), Error> {
    let mutation_count = mutation_groups.checked_mul(4).ok_or(Error::InvalidGeometry)?;
    let last_column_index = if rows == 0 {
        None
    } else {
        if stride == 0 {
            return Err(Error::InvalidGeometry);
        }
        Some((rows - 1).checked_mul(stride).ok_or(Error::InvalidGeometry)?)
    };
    if mutation_count > values.len() || last_column_index.is_some_and(|i| i >= values.len()) {
        return Err(Error::InvalidGeometry);
    }
    if multiplicative_input != 0.0 || additive_input != 0.0 {
        let multiply = multiplicative_input * 0.004_f32;
        let add = additive_input + additive_input;
        for group in values[..mutation_count].as_chunks_mut::<4>().0 {
            let draws = four_lanes(random);
            for lane in 0..4 {
                let scale = draws[lane].mul_add(multiply, 1.0);
                group[lane] = draws[lane].mul_add(add, group[lane] * scale);
            }
        }
    }
    if rows > 1 {
        let spacing = 0.1_f32;
        let mut previous = values[0];
        for row in 1..rows {
            let minimum = previous + spacing;
            let value = &mut values[row * stride];
            if !(minimum <= *value) {
                *value = minimum;
            }
            previous = *value;
        }
    }
    Ok(())
}

/// The amplitude variation of a carried strike. When the strike continues
/// a recent voice on its key (with a carry above 0), every mode's amplitude
/// is multiplied by fma(`amount`·`carry`, 2u − 1, 1), u one draw of the
/// voice state over 2³², row-major; `amount` is a model curve at the
/// pitch. Xylophone Bowed's bounce strikes (amount
/// 0.3, carry 0.81) moved their amplitudes by up to ±24 %.
///
/// # Errors
///
/// [`Error::CarryVariation`] when the carry times the amount is 0.99 or more.
/// [`Error::InvalidGeometry`] when the amplitudes are too few for the rows and components.
pub fn vary_carried_amplitudes(
    random: &mut Xorshift128,
    amplitude: &mut [f32],
    components: usize,
    rows: usize,
    amount: f32,
    carry: f32,
) -> Result<(), Error> {
    if !(0.0 < carry) {
        return Ok(());
    }
    if (carry * amount) as f64 >= 0.99 {
        return Err(Error::CarryVariation);
    }
    if rows * components > amplitude.len() {
        return Err(Error::InvalidGeometry);
    }
    for row in 0..rows {
        for c in 0..components {
            let u = random.fraction();
            let a = &mut amplitude[row * components + c];
            *a *= (amount * carry).mul_add(u + u + -1.0, 1.0);
        }
    }
    Ok(())
}

/// The constants of the carried band walk, after
/// [`vary_carried_amplitudes`]: `step`, `upper`, `lower` and `mix` (model
/// curves at the pitch) and a `curve` over frequency.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CarryBands {
    pub step: f32,
    pub upper: f32,
    pub lower: f32,
    pub curve: (Vec<f32>, Vec<f32>),
    pub mix: f32,
}

/// The band walk of a carried strike. The
/// `appended` rows the timbre's first extra group added after the
/// `entry_rows` it was given (at most 16; NY Steinway D C6 walks its 4
/// rows, not the second group's 4 behind them) each own a factor, kept per
/// voice and taken over from the carried voice (`factors`); missing ones start at 1. With c = min(3·carry,
/// 1), lo = 1 + c·(lower − 1) and hi = 1 + c·(upper − 1), each factor f
/// takes one draw u of the voice state and walks to lo·2^(c·step·u) when
/// f ≤ lo, hi·2^(−c·step·u) when f ≥ hi, else f·2^(c·step·(2u − 1)),
/// clamped to [lo, hi]. In dB (d = 20·log10 f, d_lo / d_hi of lower and
/// upper, −1000 for 0) band i's rows then gain
/// d_lo + ((1 − mix)·d_i + mix·d_last − d_lo)·(d_hi + c·curve(f_i) − d_lo)
/// / (d_hi − d_lo), f_i the row's frequency (component 0). Only for a
/// strike with a carry above 0, and not on the secondary array.
///
/// # Errors
///
/// [`Error::InvalidGeometry`] when the amplitudes or frequencies are too few for the rows.
/// [`Error::Bands`] when the model curve has no values or its knots and values differ in
/// length. [`Error::CarryBands`] when the bands' lower and upper bounds are equal, or a factor
/// ends up not above 0.
#[expect(
    clippy::too_many_arguments,
    reason = "the routine's inputs, passed one by one as the trial's routine takes them"
)]
pub fn walk_carried_bands(
    random: &mut Xorshift128,
    frequency: &[f32],
    amplitude: &mut [f32],
    components: usize,
    entry_rows: usize,
    appended: usize,
    factors: &mut crate::note_on::BandFactors,
    carry: f32,
    bands: &CarryBands,
) -> Result<(), Error> {
    let count = appended.min(16);
    let rows = entry_rows + count;
    if !(0.0 < carry) || count == 0 {
        return Ok(());
    }
    if rows * components > amplitude.len() || rows * components > frequency.len() {
        return Err(Error::InvalidGeometry);
    }
    for v in &mut factors.values[factors.len.min(16)..count] {
        *v = 1.0;
    }
    factors.len = count;
    // The model curve, clamped at its ends; a curve with no knots is its
    // single value (the Hand Pan's).
    let curve: Vec<f32> = match (bands.curve.0.is_empty(), bands.curve.1.as_slice()) {
        (true, [v]) => vec![*v; count],
        _ => (0..count)
            .map(|i| {
                let x = frequency[(entry_rows + i) * components];
                library::interpolate(&bands.curve.0, &bands.curve.1, x, library::Boundary::Clamp)
            })
            .collect(),
    };
    if bands.upper == bands.lower {
        return Err(Error::CarryBands);
    }
    let c = (carry * 3.0).min(1.0);
    let lo = c.mul_add(bands.lower + -1.0, 1.0);
    let hi = (bands.upper + -1.0).mul_add(c, 1.0);
    for f in &mut factors.values[..count] {
        let u = random.fraction();
        let (base, e) = if *f <= lo {
            (lo, c * bands.step * u)
        } else if !(*f >= hi) {
            (*f, c * bands.step * (u + u + -1.0))
        } else {
            (hi, u * -(c * bands.step))
        };
        let y = base * e.exp2();
        let y = if y < lo { lo } else { y };
        *f = if hi < y { hi } else { y };
    }
    let (d_lo, d_hi) = (gain_to_db(bands.lower), gain_to_db(bands.upper));
    let mut d = [0f32; 16];
    for (o, &f) in d.iter_mut().zip(&factors.values[..count]) {
        if !(0.0 < f) {
            return Err(Error::CarryBands);
        }
        *o = f.log10() * 20.0;
    }
    let last = d[count - 1];
    for i in 0..count {
        let x = d_lo
            + ((bands.mix.mul_add(last, (1.0 - bands.mix) * d[i]) - d_lo) * (c.mul_add(curve[i], d_hi) - d_lo))
                / (d_hi - d_lo);
        let g = db_to_gain(x);
        let row = entry_rows + i;
        for a in &mut amplitude[row * components..(row + 1) * components] {
            *a *= g;
        }
    }
    Ok(())
}

/// Per-strike phase variation, applied to the merged table after the array
/// merge with the voice state that the strike perturbation left. `spread`
/// and `frequency_spread` (scaled by 0.001) are per-key amounts, `start_row`
/// the first row varied. Each
/// row from `start_row` draws one word for a row term proportional to its
/// first component's frequency; each component then draws one word for
/// a uniform offset in ±spread·π and, past component 0, one more for a
/// term proportional to its own frequency. Row-major `rows x components`.
///
/// # Errors
///
/// [`Error::InvalidGeometry`] when the frequencies or phases are too few for the rows and
/// components.
pub fn vary_phases(
    random: &mut Xorshift128,
    frequency: &[f32],
    phase: &mut [f32],
    components: usize,
    rows: usize,
    start_row: usize,
    spread: f32,
    frequency_spread: f32,
) -> Result<(), Error> {
    if rows * components > frequency.len().min(phase.len()) {
        return Err(Error::InvalidGeometry);
    }
    let unit = |v: u32| rng::unit(v) - 0.5;
    let pi = std::f32::consts::PI;
    let clamp = |s: f32, tail: f32| {
        let t = (if s > 1.0 { 1.0 } else { s }) + tail;
        if s < 0.0 { 0.0 } else { t }
    };
    let spread = clamp(clamp(spread, 0.0), -0.0);
    if !(spread > 0.0) && frequency_spread <= 0.0 {
        return Ok(());
    }
    let per_hz = frequency_spread * 0.001_f32;
    let spread = (spread + spread) * pi;
    for row in start_row..rows {
        let base = row * components;
        if components == 0 {
            random.draw();
            continue;
        }
        let r = per_hz * frequency[base] * unit(random.draw());
        let r = (r + r) * pi;
        for c in 0..components {
            let common = spread.mul_add(unit(random.draw()), r);
            let x = if c == 0 {
                common
            } else {
                let t = per_hz * frequency[base + c] * unit(random.draw());
                (t + t).mul_add(pi, common)
            };
            phase[base + c] += x;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovered_draw_order_and_float_rounding() {
        let mut state = Xorshift128([1, 2, 3, 4]);
        assert_eq!(four_lanes(&mut state).map(f32::to_bits), [0xbefffff0, 0xbeffffd0, 0xbf000000, 0xbeffffc0]);
        assert_eq!(state.0, [2061, 6175, 4, 8224]);
    }

    #[test]
    fn zero_perturbation_keeps_random_state_but_enforces_column_spacing() {
        let mut state = Xorshift128([1, 2, 3, 4]);
        let mut values = [10.0, 99.0, 10.01, 77.0, 9.0, 66.0];
        perturb_modes(&mut state, &mut values, 2, 3, 1, 0.0, -0.0).unwrap();
        assert_eq!(state.0, [1, 2, 3, 4]);
        assert_eq!(values[2], 10.0 + 0.1f32);
        assert_eq!(values[4], (10.0 + 0.1f32) + 0.1f32);
        assert_eq!([values[1], values[3], values[5]], [99.0, 77.0, 66.0]);
    }

    #[test]
    fn additive_only_updates_selected_four_value_groups() {
        let mut state = Xorshift128([1, 2, 3, 4]);
        let mut values = [0.0, 0.0, 0.0, 0.0, 7.0];
        perturb_modes(&mut state, &mut values, 1, 0, 1, 0.0, 0.5).unwrap();
        assert_eq!(
            values[..4].iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            [0xbefffff0, 0xbeffffd0, 0xbf000000, 0xbeffffc0]
        );
        assert_eq!(values[4], 7.0);
    }

    #[test]
    fn invalid_geometry_cannot_change_seed_or_values() {
        let mut state = Xorshift128([1, 2, 3, 4]);
        let mut values = [8.0];
        assert_eq!(perturb_modes(&mut state, &mut values, 1, 1, 1, 1.0, 1.0), Err(Error::InvalidGeometry));
        assert_eq!(state.0, [1, 2, 3, 4]);
        assert_eq!(values, [8.0]);
    }

    #[test]
    fn vary_phases_draws_one_per_row_and_one_or_two_per_mode() {
        let frequency = [100., 200., 300., 400.];
        let mut phase = [0f32; 4];
        let mut state = Xorshift128([1, 2, 3, 4]);
        // Two rows of two components from row 1: 1 + 1 + 2 draws.
        vary_phases(&mut state, &frequency, &mut phase, 2, 2, 1, 0.5, 0.0).unwrap();
        let mut reference = Xorshift128([1, 2, 3, 4]);
        let words: Vec<u32> = Vec::from_fn(4, |_| reference.draw());
        assert_eq!(state, reference);
        let unit = |v: u32| rng::unit(v) - 0.5;
        let spread = (0.5f32 + 0.5) * std::f32::consts::PI;
        assert_eq!(phase[..2], [0.0, 0.0]);
        assert_eq!(phase[2], unit(words[1]) * spread + 0.0 + 0.0 + 0.0);
        assert_eq!(phase[3], unit(words[2]) * spread + 0.0 + 0.0 + 0.0);
        // Nothing to do without either spread.
        let mut untouched = [1f32; 4];
        vary_phases(&mut state, &frequency, &mut untouched, 2, 2, 0, 0.0, 0.0).unwrap();
        assert_eq!(untouched, [1.0; 4]);
    }
}
