//! The scalar maths the engine shares: decibels and gains, the lerps and smoothsteps, the
//! selects whose NaN behaviour callers rely on, the ordered sum and the continued fraction,
//! and the calls where the plain `std` method would not do the same arithmetic.
//!
//! The call sites use `std`'s `exp`, `ln`, `powf`, `sin_cos`, ...
//! [`exp_fitted`] is the exponential with its argument limited to the finite range.
//!
//! The organ's setup keeps [`cosf_alone`] and [`sin_alone`]: a cosine and a sine each
//! computed on their own, the form that code was compared with the trial in.

/// The cosine of `x`, computed on its own and never fused with a sine of the same value.
#[inline]
pub fn cosf_alone(x: f32) -> f32 {
    std::hint::black_box(x).cos()
}

/// The double-precision sine of `x`, computed on its own.
#[inline(never)]
pub fn sin_alone(x: f64) -> f64 {
    x.sin()
}

/// A call outside the domain its callers rely on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    #[error("argument outside the domain the callers rely on")]
    UnsupportedDomain,
}

/// The base-2 logarithm for a positive finite value; zero, negative and non-finite
/// inputs stay errors as the callers expect.
///
/// # Errors
///
/// [`DomainError::UnsupportedDomain`] for a value that is zero, negative, NaN or infinite.
pub fn log2_positive(value: f32) -> Result<f32, DomainError> {
    if !(value > 0. && value.is_finite()) {
        return Err(DomainError::UnsupportedDomain);
    }
    Ok(value.log2())
}

/// `base` to the power `exponent`, for positive normal bases and
/// finite exponents (the domain the callers use).
///
/// # Errors
///
/// [`DomainError::UnsupportedDomain`] for a base that is not a positive normal number, or an
/// exponent that is NaN or infinite.
pub fn positive_scalar(base: f32, exponent: f32) -> Result<f32, DomainError> {
    if !base.is_normal() || base <= 0. || !exponent.is_finite() {
        return Err(DomainError::UnsupportedDomain);
    }
    Ok(base.powf(exponent))
}

/// ln(10)/20 = 0.115129255, the dB-to-gain factor.
pub const DB_TO_LN: f32 = 0.115_129_255;
/// 20/ln(10) = 8.685889, the factor from a natural-log ratio to decibels.
pub const LN_TO_DB: f32 = 8.685_889;
/// [`DB_TO_LN`] in double.
pub const DB_TO_LN_F64: f64 = 0.115_129_254_649_702_29;

/// 10^(db/20), the amplitude ratio of a level in decibels (exactly 1 at 0 dB).
#[inline]
pub fn db_to_gain(db: f32) -> f32 {
    (db * DB_TO_LN).exp()
}

/// [`db_to_gain`] in double.
#[inline]
pub fn db_to_gain_f64(db: f64) -> f64 {
    (db * DB_TO_LN_F64).exp()
}

/// `x == 0 ? −1000 : log10f(x)·20`: 20 log10 x, with silence at −1000 dB.
#[inline]
pub fn gain_to_db(x: f32) -> f32 {
    if x == 0.0 { -1000.0 } else { x.log10() * 20.0 }
}

/// `lo <= v ? (v <= hi ? v : hi) : lo`: the clamp the prepares write, which
/// turns a NaN into `lo`.
#[inline]
pub fn clamp_nan_low(v: f32, lo: f32, hi: f32) -> f32 {
    let v = if lo <= v { v } else { lo };
    if v <= hi { v } else { hi }
}

/// The binary's two selects (`v < lo`, then `> hi`): a NaN passes through.
#[inline]
pub fn clamp_nan_kept(v: f32, lo: f32, hi: f32) -> f32 {
    let r = if v < lo { lo } else { v };
    if r > hi { hi } else { r }
}

/// `a > b ? a : b`: the second operand wins on NaN (the binary's select).
#[inline]
pub fn maxss(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}

/// `a < b ? a : b`: the second operand wins on NaN (the binary's select).
#[inline]
pub fn minss(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}

/// A coarse 1/x refined once: a first guess g, good to 1/512 steps of the
/// mantissa, then one Newton step, g·(2 − x·g), which squares its relative error
/// (to about 16 bits). The mode tuning uses it for 1/sin ω and 1/r because an exact
/// quotient lets a 65 Hz mode, retuned every 64 samples under a pitch glide,
/// drift 0.7 cent from the trial's over a second (W2 BritRock Dyna C2): the trial
/// computes these reciprocals this way. Positive normal `x` only (the callers'
/// domain).
#[inline]
pub fn coarse_reciprocal(x: f32) -> f32 {
    let g = reciprocal_guess(x);
    g * (-x).mul_add(g, 2.0)
}

/// The first guess at 1/x. With x = m·2^e and 1 ≤ m < 2: m is cut down to
/// 1/256 steps, and the guess is 1 over the middle of that step, rounded to
/// 1/512 steps (the floor in 1/1024 steps, then up to the next 1/512), divided by 2^e.
fn reciprocal_guess(x: f32) -> f32 {
    // x = m·2^e with 1 ≤ m < 2 (frexp gives the mantissa in [0.5, 1)).
    let (half_m, e) = libm::frexpf(x);
    let m = 2.0 * half_m;
    let step_middle = ((m * 256.0).floor() + 0.5) / 256.0;
    let in_512ths = ((1024.0 / step_middle).floor() / 2.0).ceil();
    libm::ldexpf(in_512ths / 512.0, 1 - e)
}

/// fma(1 − t, from, to·t): the linear interpolation between two values.
#[inline]
pub fn lerp(from: f32, to: f32, t: f32) -> f32 {
    (1.0 - t).mul_add(from, to * t)
}

/// The quintic smoothstep t³(6t² − 15t + 10), with no clamping: 0 at 0, 1 at 1
/// and zero slope and curvature at both.
#[inline]
pub fn smootherstep(t: f32) -> f32 {
    t * t * t * t.mul_add(t.mul_add(6.0, -15.0), 10.0)
}

/// [`smootherstep`] in double.
#[inline]
pub fn smootherstep_f64(t: f64) -> f64 {
    t * t * t * t.mul_add(t.mul_add(6.0, -15.0), 10.0)
}

/// The rising smoothstep: 0 below 0, 1 above 1, [`smootherstep`] between.
/// A NaN stays NaN.
#[inline]
pub fn smoothstep_rise(t: f32) -> f32 {
    smootherstep(t.clamp(0.0, 1.0))
}

/// The falling smoothstep: 1 below 0, 0 above 1, 1 − [`smootherstep`] between.
#[inline]
pub fn smoothstep_fall(t: f32) -> f32 {
    1.0 - smoothstep_rise(t)
}

/// [`smoothstep_rise`] in double.
#[inline]
pub fn smoothstep_rise_f64(t: f64) -> f64 {
    smootherstep_f64(t.clamp(0.0, 1.0))
}

/// [`smoothstep_fall`] in double.
#[inline]
pub fn smoothstep_fall_f64(t: f64) -> f64 {
    1.0 - smoothstep_rise_f64(t)
}

/// The sum of four partial sums, added pairwise: (l₀ + l₂) + (l₁ + l₃).
/// The order is part of the result: callers accumulate four independent
/// lanes and fold them this way.
#[inline]
pub fn lane_sum(l: [f32; 4]) -> f32 {
    (l[0] + l[2]) + (l[1] + l[3])
}

/// eˣ as the trial computes it: x = k·ln 2 + r with k = ⌊x/ln 2⌋ (ln 2 in
/// two parts so r stays exact), then
///   eʳ ≈ 1 + r·(1 + r·(1/2 + r·(1/6 + r·(1/24 + r·(1/120 + r/720)))))
/// with fitted coefficients, times 2ᵏ. x is limited to [−103.97, 88.72]: the
/// result reaches 0 below and overflows to infinity at the top, as the
/// trial's does (no decay argument comes near either end). Kept instead of `f32::exp` because
/// the mode decays r = e^(−d·dt) sit next to 1, where one float step is a
/// large share of a slow decay's 1 − r: with std's rounding a long-ringing
/// string drifts from the trial (Celtic Harp Dreamy: 0.10 → 0.41 audible).
#[inline]
pub fn exp_fitted(x: f32) -> f32 {
    const LN_2_PARTS: [f32; 2] = [0.6933594, -0.00021219444];
    let x = x.clamp(-103.972084, 88.72284);
    let k = (x * std::f32::consts::LOG2_E).floor();
    let r = (-k).mul_add(LN_2_PARTS[0], x);
    let r = (-k).mul_add(LN_2_PARTS[1], r);
    let p = 0.0017884895_f32.mul_add(r, 0.0080785705);
    let p = p.mul_add(r, 0.041731454);
    let p = p.mul_add(r, 0.16666095);
    let p = p.mul_add(r, 0.50000006);
    let e_r = r.mul_add(p.mul_add(r, 1.0), 1.0);
    libm::ldexpf(e_r, k as i32)
}

/// How [`continued_fraction`] takes the integer part of each step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rounding {
    /// Toward zero.
    Truncate,
    /// To the nearest, halves away from zero.
    Nearest,
}

/// The continued-fraction approximation `p / q` of `x` that is within 1e-5 of it (or exact),
/// as `(p, q)`, taking each step's integer part by `rounding`. The two roundings reach different
/// fractions for the same `x`, and a caller keeps the one its original used.
pub fn continued_fraction(x: f64, rounding: Rounding) -> (f64, f64) {
    let whole = |v: f64| match rounding {
        Rounding::Truncate => v.trunc(),
        Rounding::Nearest => v.round(),
    };
    let mut a = whole(x);
    let mut frac = x - a;
    let (mut h, mut k) = (a, 1.0f64);
    let (mut h_prev, mut k_prev) = (1.0f64, 0.0f64);
    while frac != 0.0 && (h / k - x).abs() >= 1e-5 {
        let inverse = 1.0 / frac;
        a = whole(inverse);
        frac = inverse - a;
        (h_prev, k_prev, h, k) = (h, k, a.mul_add(h, h_prev), a.mul_add(k, k_prev));
    }
    (h, k)
}

/// One end of the interval [`simplest_decimal`] searches.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct End {
    pub value: f64,
    /// Whether the value itself belongs to the interval.
    pub closed: bool,
}

/// The simplest decimal between `a` and `b` (either order), as the trial's
/// parameters settle on a value one control step spans: counted in units of
/// `resolution`, each end moved 1.5 units outward where it is closed and
/// inward where it is open, the first of the steps 10ᵏ, 10ᵏ/2, 10ᵏ/10,
/// 10ᵏ/20, 10ᵏ/100, … (10ᵏ the smallest power of ten not below the top end)
/// whose smallest multiple not below the low end lies in the interval.
///
/// The ends on either side of zero, or a closed end at zero, give 0; a
/// negative interval is the positive one mirrored; one narrower than
/// `resolution` gives its low end if closed, else its high end.
pub fn simplest_decimal(a: End, b: End, resolution: f64) -> f64 {
    if a.value * b.value < 0.0 || (a.value == 0.0 && a.closed) || (b.value == 0.0 && b.closed) {
        return 0.0;
    }
    let (lo, hi) = if b.value < a.value { (b, a) } else { (a, b) };
    if hi.value <= 0.0 && lo.value < 0.0 {
        let mirror = |e: End| End { value: -e.value, ..e };
        return -simplest_decimal(mirror(hi), mirror(lo), resolution);
    }
    if !(hi.value <= resolution * 1e18 && hi.value - lo.value >= resolution) {
        return if lo.closed { lo.value } else { hi.value };
    }
    // The ends in whole units, truncated.
    let per_unit = 1.0 / resolution;
    let low = lo.value.mul_add(per_unit, if lo.closed { -1.5 } else { 1.5 }).max(0.0) as u64;
    let high = hi.value.mul_add(per_unit, if hi.closed { 1.5 } else { -1.5 }).max(1.0) as u64;
    let mut decade = 1u64;
    while decade < high {
        decade *= 10;
    }
    if low <= decade && decade <= high {
        return resolution * decade as f64;
    }
    let (mut step, mut divisor, mut value) = (decade, 2, decade);
    while divisor <= step {
        step /= divisor;
        value = low.div_ceil(step) * step;
        if low <= value && value <= high {
            break;
        }
        divisor = if divisor == 2 { 5 } else { 2 };
    }
    resolution * value as f64
}

/// A dot product summed in a fixed order: the products of whole groups of four
/// rounded and added in order, the rest fused. The soundboard plate's conjugate gradient
/// stops at a residual one `f32` step from rounding noise, so its iteration count, and with
/// it the impulse (2.4 just-noticeable differences on one preset), depends on this order.
pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    debug_assert_eq!(a.len(), b.len());
    ordered_sum(0.0, a.iter().copied().zip(b.iter().copied()))
}

/// `init` plus the products of `pairs`, summed in a fixed order: the products of
/// the first `4⌊len/4⌋` pairs rounded and added in order, the rest fused one by one. A filter
/// or a conjugate gradient whose result depends on the rounding of its sums keeps it through
/// this one function.
#[inline]
pub fn ordered_sum(init: f32, pairs: impl ExactSizeIterator<Item = (f32, f32)>) -> f32 {
    let blocks = pairs.len() & !3;
    let mut pairs = pairs;
    let mut s = init;
    for (a, b) in pairs.by_ref().take(blocks) {
        s += a * b;
    }
    for (a, b) in pairs {
        s = a.mul_add(b, s);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reciprocal_is_the_trials() {
        // Two 1/(sin ω + 1e-10) values from the trial's mode tuning (W2
        // BritRock Dyna C2), where an exact quotient gives 115.85786 and
        // 57.928137.
        assert_eq!(coarse_reciprocal(0.008_631_266), 115.857_69);
        assert_eq!(coarse_reciprocal(0.017_262_768), 57.928_047);
        // The first guess is 1 over the middle of m's 1/256 step, in 512ths.
        assert_eq!(reciprocal_guess(1.0), 511.0 / 512.0);
        assert_eq!(reciprocal_guess(1.5), 341.0 / 512.0);
        assert_eq!(reciprocal_guess(6.0), 341.0 / 2048.0);
    }

    #[test]
    fn continued_fractions_reach_the_ratio() {
        for x in [1.5, 0.75, 2.0, std::f64::consts::PI, 1.498_307_077] {
            for rounding in [Rounding::Truncate, Rounding::Nearest] {
                let (p, q) = continued_fraction(x, rounding);
                assert!((p / q - x).abs() < 1e-5, "{x} {rounding:?}: {p}/{q}");
            }
        }
        // 3/4: truncating gives 3/4, rounding the 1 − 1/4 form −3/−4.
        assert_eq!(continued_fraction(0.75, Rounding::Truncate), (3.0, 4.0));
        assert_eq!(continued_fraction(0.75, Rounding::Nearest), (-3.0, -4.0));
    }

    #[test]
    fn log2_is_std_log2() {
        for i in 1..20_000 {
            let x = i as f32 * 0.003_7;
            assert_eq!(log2_positive(x).unwrap().to_bits(), x.log2().to_bits());
        }
        assert_eq!(log2_positive(0.), Err(DomainError::UnsupportedDomain));
    }

    #[test]
    fn positive_scalar_is_std_powf() {
        for i in 1..2_000 {
            let (b, e) = (i as f32 * 0.013, (i as f32 - 1000.) * 0.017);
            assert_eq!(positive_scalar(b, e).unwrap().to_bits(), b.powf(e).to_bits());
        }
        assert_eq!(positive_scalar(-1., 2.), Err(DomainError::UnsupportedDomain));
    }
}
