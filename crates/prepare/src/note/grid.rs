//! Values given at the instrument's grid keys, interpolated at a key: the
//! boundary parameters of each mode array and the strings' frequency
//! offsets, with float grouping and fusion kept as the original computes
//! them. Internal key numbers are not MIDI mappings.
use crate::Error;
use crate::note::CurveRead;
use dsp::rng::unit;
use library::preset::DiatonicSwitch;
use library::{Instrument, InstrumentKind, Preset};
use physics::resonance::condition_hash;

/// The preset's controls of one key's boundary.
#[derive(Debug)]
pub struct BoundaryControls {
    /// Includes the preset curve/scalar and any mutation.
    pub(crate) amplitude: f32,
    /// Preset curve and scalar, kept separate to preserve multiplication order.
    pub(crate) reference_curve: f32,
    pub(crate) reference_scalar: f32,
    /// Preset curve and scalar, before optional mutation.
    pub(crate) slope_curve: f32,
    pub(crate) slope_scalar: f32,
}

/// The preset's controls of one key's string offsets.
#[derive(Clone, Copy)]
pub(crate) struct ComponentControls {
    pub(crate) detune_curve: f32,
    pub(crate) detune_scalar: f32,
    pub(crate) spread_curve: f32,
    pub(crate) spread_scalar: f32,
    /// The preset's Condition and its seed.
    pub(crate) mutation: f32,
    pub(crate) mutation_seed: u32,
}

/// The boundary controls of `internal_key`: the soundboard impedance,
/// cutoff and Q factor with their per-key curves at the key, under the
/// condition c. A 2 % draw above condition 9 breaks the string (amplitude
/// ×0.3, slope ×2); the amplitude also moves to ((1 − 0.1c) + (0.3u +
/// 0.5)·0.1c) of itself, unless the keyswitches are on.
pub(crate) fn boundary_controls(preset: &Preset, internal_key: u32) -> Result<BoundaryControls, Error> {
    let query = internal_key as f32;
    let sb = &preset.soundboard;
    let mut amplitude = sb.impedance_per_key.clamped(query, "impedance")? * sb.impedance;
    let mut slope_scalar = sb.q_factor;
    let c = preset.condition.amount;
    if c != 0. {
        let seed = preset.condition.seed;
        let u = |salt: u32| unit(condition_hash(0, seed, query, salt));
        let broken = |u: f32| u < 0.02 && c > 9.0;
        if preset.guitar.diatonic_switch != DiatonicSwitch::Keyswitches {
            let ua = u(0x90690bf2);
            let base = if broken(ua) { amplitude * 0.3 } else { amplitude };
            amplitude = ((1.0 - c * 0.1) + (ua * 0.3 + 0.5) * c * 0.1) * base;
        }
        if broken(u(0x5af86bbf)) {
            slope_scalar += slope_scalar;
        }
    }
    Ok(BoundaryControls {
        amplitude,
        reference_curve: sb.cutoff_per_key.clamped(query, "impedance cutoff")?,
        reference_scalar: sb.cutoff,
        slope_curve: sb.q_factor_per_key.clamped(query, "Q factor")?,
        slope_scalar,
    })
}

/// The string-offset controls of `internal_key`: the unison width and
/// balance with their per-key curves at the key, and the condition.
pub(crate) fn component_controls(preset: &Preset, internal_key: u32) -> Result<ComponentControls, Error> {
    let query = internal_key as f32;
    let t = &preset.tuning;
    Ok(ComponentControls {
        detune_curve: t.unison_per_key.clamped(query, "unison")?,
        detune_scalar: t.unison,
        spread_curve: t.unison_balance_per_key.clamped(query, "unison balance")?,
        spread_scalar: t.unison_balance,
        mutation: preset.condition.amount,
        mutation_seed: preset.condition.seed,
    })
}

/// The grid entries around a key and the stored boundary values there,
/// before the instrument's and the preset's multipliers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Sample {
    pub(crate) lower: usize,
    pub(crate) upper: usize,
    pub(crate) weight: f32,
    /// Strings of the key.
    pub(crate) components: u32,
    /// Per-string grid amplitude, interpolated and multiplied by the key's
    /// string count.
    pub(crate) amplitude: f32,
    pub(crate) frequency: f32,
    pub(crate) slope: f32,
}

/// The grid at `internal_key`: clamped outside the grid keys; an exact
/// interior grid key takes the interval ending there.
pub(crate) fn sample(inst: &Instrument, internal_key: u32) -> Result<Sample, Error> {
    let b = &inst.boundary;
    sample_grid(
        &inst.keys.grid,
        &inst.strings.per_key,
        [&b.grid_amplitude, &b.grid_frequency, &b.grid_slope],
        internal_key,
    )
}

/// [`sample`] of grid keys `keys` with the given strings per key and
/// (amplitude, frequency, slope) per grid key.
fn sample_grid(
    keys: &[u32],
    per_key: &[u32],
    [amplitude, frequency, slope]: [&[f32]; 3],
    internal_key: u32,
) -> Result<Sample, Error> {
    if internal_key > 16_777_216 {
        return Err("query integer is not exactly representable in f32".into());
    }
    let &[first, .., last] = keys else { return Err("the key grid needs two keys".into()) };
    let query = internal_key as f32;
    let lower = if query <= first as f32 {
        0
    } else if query >= last as f32 {
        keys.len() - 2
    } else {
        let mut i = 0;
        while (keys[i + 1] as f32) < query {
            i += 1;
        }
        i
    };
    let upper = lower + 1;
    let (a, c) = (keys[lower] as f32, keys[upper] as f32);
    let raw = (query - a) / (c - a);
    let weight = if raw < 0.0 {
        0.0
    } else if raw > 1.0 {
        1.0
    } else {
        raw
    };
    let count = |key: u32| per_key.get(key as usize).copied().unwrap_or(0);
    let left_count = count(keys[lower]);
    let right_count = count(keys[upper]);
    let components = count(internal_key);
    if components == 0 || left_count == 0 || right_count == 0 {
        return Err("boundary amplitude requires nonzero component counts".into());
    }
    // Each routine blends fused: fmadd(1 - w, left, w * right).
    let left = 1.0 - weight;
    let blend = |l: f32, r: f32| left.mul_add(l, weight * r);
    Ok(Sample {
        lower,
        upper,
        weight,
        components,
        amplitude: blend(amplitude[lower] / left_count as f32, amplitude[upper] / right_count as f32)
            * components as f32,
        frequency: blend(frequency[lower], frequency[upper]),
        slope: blend(slope[lower], slope[upper]),
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Parameters {
    pub(crate) amplitude: f32,
    pub(crate) minimum_reference: f32,
    pub(crate) slope: f32,
    pub(crate) components: u32,
}

/// Boundary parameters of mode array `index` (the preset's mutation is not
/// applied: callers establish that it is zero). Array 1 multiplies each
/// clamped control by its own curve before the grid term.
pub(crate) fn boundary_parameters(
    inst: &Instrument,
    internal_key: u32,
    controls: &BoundaryControls,
    index: usize,
) -> Result<Parameters, Error> {
    let b = &inst.boundary;
    let second = match index {
        0 => None,
        1 => Some(b.second_array.as_ref().ok_or("model has one mode array")?),
        _ => return Err(Error::NoModeArray(index)),
    };
    if [
        controls.amplitude,
        controls.reference_curve,
        controls.reference_scalar,
        controls.slope_curve,
        controls.slope_scalar,
    ]
    .iter()
    .any(|v| !v.is_finite())
    {
        return Err("nonfinite boundary control".into());
    }
    let sample = sample(inst, internal_key)?;
    let query = internal_key as f32;
    let at = |c: &library::Curve| c.clamped(query, "boundary curve lookup failed");
    let mut amplitude = (controls.amplitude * at(&b.amplitude)?).clamp(0.1_f32, 20.0);
    let mut frequency =
        ((controls.reference_curve * at(&b.frequency)?) * controls.reference_scalar).clamp(0.1_f32, 10.0);
    let mut slope = ((controls.slope_curve * at(&b.slope)?) * controls.slope_scalar).clamp(0.1_f32, 10.0);
    if let Some(s) = second {
        amplitude *= at(&s.amplitude)?;
        frequency *= at(&s.frequency)?;
        slope *= at(&s.slope)?;
    }
    Ok(Parameters {
        amplitude: sample.amplitude * amplitude,
        minimum_reference: sample.frequency * frequency,
        slope: sample.slope * slope,
        components: sample.components,
    })
}

/// The condition hash with instrument seed 0, a fixed salt, the condition
/// seed, then the float bits of `key·1000 + i`, as a uniform value in [0, 1].
fn mutation_unit(seed: u32, item: f32) -> f32 {
    unit(condition_hash(0, seed, item, 0x5b349e69))
}

fn min_max(v: &[f32]) -> (f32, f32) {
    v.iter().skip(1).fold((v[0], v[0]), |(lo, hi), &x| (if lo <= x { lo } else { x }, if x <= hi { hi } else { x }))
}

/// `2·(0.5 − (interior mean − min) / range)` of three or more offsets.
fn asymmetry(v: &[f32]) -> f32 {
    let (lo, hi) = min_max(v);
    let sum: f32 = v.iter().sum();
    let range = if hi - lo <= 1e-10 { 1e-10 } else { hi - lo };
    let a = 0.5 - ((sum - (lo + hi)) / (v.len() - 2) as f32 - lo) / range;
    a + a
}

/// The condition branch (instrument kind strings): each
/// string i draws `r_i = c·u_i` and moves by `r_i − max r`, string 1 times
/// `3(c − 9)` above condition 9; a spread that shrank is stretched back to
/// the original one; with three strings or more the inner ones are shifted
/// to bring the asymmetry within `min(c + |a_before|, 2)`.
fn mutate(values: &mut [f32], c: f32, seed: u32, key: f32) {
    let n = values.len();
    if n == 0 {
        return;
    }
    let (lo0, hi0) = min_max(values);
    let before = if n >= 3 { asymmetry(values) } else { 0.0 };
    let r: Vec<f32> = (0..n).map(|i| c * mutation_unit(seed, key * 1000.0 + i as f32)).collect();
    let top = r.iter().fold(0f32, |m, &x| if m <= x { x } else { m });
    values[0] += r[0] - top;
    if n > 1 {
        let v = values[1] + (r[1] - top);
        values[1] = if c <= 9.0 { v } else { (c - 9.0) * 3.0 * v };
        for i in 2..n {
            values[i] += r[i] - top;
        }
    }
    let (lo, hi) = min_max(values);
    let (old, new) = (hi0 - lo0, hi - lo);
    if 1e-10 < new && new < old {
        for v in values.iter_mut() {
            *v = lo + (old * (*v - lo)) / new;
        }
    }
    if n > 2 {
        let after = asymmetry(values);
        let lim = (c + before.abs()).min(2.0);
        let target = if after <= lim {
            if after < -lim { (lim + lim) * ((lim + after) / (lim - 1.0)) - lim } else { after }
        } else {
            lim + ((after - lim) / (1.0 - lim)) * (-lim - lim)
        };
        if target != after {
            let (lo, hi) = min_max(values);
            let shift = (after - target) * 0.5 * (hi - lo);
            for v in values.iter_mut() {
                if *v != lo && *v != hi {
                    *v += shift;
                }
            }
        }
    }
}

/// The frequency offsets of the key's strings: the grid rows around the key
/// blended, scaled by the detune, spread and (Condition) mutated.
pub(crate) fn component_offsets(
    inst: &Instrument,
    internal_key: u32,
    controls: &ComponentControls,
) -> Result<Vec<f32>, Error> {
    if [controls.detune_curve, controls.detune_scalar, controls.spread_curve, controls.spread_scalar, controls.mutation]
        .iter()
        .any(|v| !v.is_finite())
    {
        return Err("nonfinite component offset control".into());
    }
    let sample = sample(inst, internal_key)?;
    let rows = &inst.strings.offsets;
    let n = sample.components as usize;
    if n > rows[0].len() {
        return Err("component count exceeds table row width".into());
    }
    let model = inst.strings.detune.clamped(internal_key as f32, "detune lookup failed")?;
    // Order: preset curve · scalar first, then the model's detune times that.
    let gain = (model * (controls.detune_curve * controls.detune_scalar)).clamp(0., 50.);
    let spread = (controls.spread_curve + controls.spread_scalar).clamp(-2., 2.);
    let mut values = rows[sample.lower][..n]
        .iter()
        .zip(&rows[sample.upper][..n])
        // fmadd(1 − w, a, w·b), then the gain.
        .map(|(&a, &b)| gain * (1. - sample.weight).mul_add(a, sample.weight * b))
        .collect::<Vec<_>>();
    // Only interior components change. Source accepts |spread|>1;
    // the resulting negative middle coefficient is not corrected.
    // With more than three interior components the first 4·⌊m/4⌋ go
    // through the build's 4-lane loop (unfused); the others through its
    // scalar loop: fmadd(max(s, 0), v[n−1], fnmsub(1 − |s|, v[i], min(s, 0)·v[0])).
    let interior = n.saturating_sub(2);
    let lanes = if interior > 3 { interior & !3 } else { 0 };
    let keep = 1. - spread.abs();
    let low = if spread > 0. { 0. } else { spread } * values.first().copied().unwrap_or(0.);
    let up = if spread < 0. { 0. } else { spread };
    for i in 1..n.saturating_sub(1) {
        let last = values[n - 1];
        values[i] = if i <= lanes {
            (keep * values[i] - low) + up * last
        } else {
            up.mul_add(last, keep.mul_add(values[i], -low))
        };
    }
    if controls.mutation != 0. && inst.kind == InstrumentKind::Strings {
        mutate(&mut values, controls.mutation, controls.mutation_seed, internal_key as f32);
    }
    // The final cap is one-sided; negative values are retained.
    for value in &mut values {
        *value = value.min(400.);
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_knots_choose_preceding_interval_and_outside_queries_clamp() {
        let sample =
            |key| sample_grid(&[1, 3, 5], &[2; 8], [&[2., 6., 10.], &[10., 30., 50.], &[1., 3., 5.]], key).unwrap();
        let knot = sample(3);
        assert_eq!((knot.lower, knot.upper, knot.weight), (0, 1, 1.0));
        assert_eq!((knot.amplitude, knot.frequency, knot.slope), (6., 30., 3.));
        let low = sample(0);
        assert_eq!((low.lower, low.weight, low.amplitude), (0, 0., 2.));
        let high = sample(7);
        assert_eq!((high.lower, high.weight, high.amplitude), (1, 1., 10.));
    }

    #[test]
    fn amplitude_normalizes_grid_counts_before_query_count_and_controls() {
        let sample = |key| sample_grid(&[1, 5], &[1, 2, 1, 3, 1, 4], [&[8., 24.], &[10., 20.], &[2., 6.]], key);
        let s = sample(3).unwrap();
        assert_eq!(s.amplitude, 15.);
        assert_eq!((s.frequency, s.slope), (15., 4.));
        assert_eq!(s.components, 3);
        assert!(sample(6).is_err());
    }
}
