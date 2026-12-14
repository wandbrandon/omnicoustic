//! Property tests of bugs the history fixed, over dsp's public API.
use dsp::math::{
    End, Rounding, clamp_nan_kept, clamp_nan_low, continued_fraction, log2_positive, maxss, minss, positive_scalar,
    simplest_decimal,
};
use dsp::numeric::complex::Complex64 as C;
use dsp::numeric::polynomial::{Error as PolyError, roots};
use proptest::prelude::*;

/// The coefficients, highest degree first, of the monic polynomial with the given roots.
fn from_roots(rs: &[C]) -> Vec<C> {
    let mut c = vec![C::new(1.0, 0.0)];
    for &r in rs {
        let mut next = vec![C::new(0.0, 0.0); c.len() + 1];
        for (i, &ci) in c.iter().enumerate() {
            next[i] += ci;
            next[i + 1] -= ci * r;
        }
        c = next;
    }
    c
}

/// Roots well apart: radii 0.4..1.8 at angles spread evenly round the circle, each moved a little.
fn separated_roots() -> impl Strategy<Value = Vec<C>> {
    (1usize..9, proptest::collection::vec((0.4f64..1.8, -0.15f64..0.15), 8), 0.0f64..std::f64::consts::TAU).prop_map(
        |(n, jitter, turn)| {
            (0..n)
                .map(|i| {
                    let (radius, wobble) = jitter[i];
                    let angle = turn + std::f64::consts::TAU * i as f64 / n as f64 + wobble;
                    C::from_polar(radius, angle)
                })
                .collect()
        },
    )
}

proptest! {
    /// 10b06f8 (the polynomial roots): a polynomial of degree n gives n roots, each one the polynomial's, whatever zero coefficients lead.
    #[test]
    fn roots_recover_the_roots_a_polynomial_was_built_from(rs in separated_roots(), zeros in 0usize..4) {
        let mut coefficients = vec![C::new(0.0, 0.0); zeros];
        coefficients.extend(from_roots(&rs));
        let found = roots(&coefficients).expect("a nonzero polynomial has roots");
        prop_assert_eq!(found.len(), rs.len());
        let mut left = rs.clone();
        for f in found {
            let (at, nearest) = left
                .iter()
                .enumerate()
                .map(|(i, r)| (i, (r - f).norm()))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .expect("a root left to match");
            prop_assert!(nearest < 1e-6, "root {f} is {nearest} from the nearest of {left:?}");
            left.swap_remove(at);
        }
    }

    /// 10b06f8: leading zero coefficients change nothing, and no coefficients but zeros are an error rather than a panic.
    #[test]
    fn leading_zeros_do_not_change_the_roots(rs in separated_roots(), zeros in 1usize..4) {
        let plain = from_roots(&rs);
        let mut padded = vec![C::new(0.0, 0.0); zeros];
        padded.extend(&plain);
        prop_assert_eq!(roots(&plain), roots(&padded));
        prop_assert_eq!(roots(&vec![C::new(0.0, 0.0); zeros]), Err(PolyError::AllTermsDiscarded));
    }

    /// e0b9b8a: the simplest decimal does not depend on the order of the ends, mirrors for negative ones and stays by the interval.
    #[test]
    fn simplest_decimal_is_symmetric_mirrored_and_near_its_interval(
        a in 1e-3f64..1e4,
        b in 1e-3f64..1e4,
        closed_a in any::<bool>(),
        closed_b in any::<bool>(),
        resolution in prop_oneof![Just(1e-6f64), Just(1e-3), Just(0.01), Just(1.0)],
    ) {
        let (ea, eb) = (End { value: a, closed: closed_a }, End { value: b, closed: closed_b });
        let value = simplest_decimal(ea, eb, resolution);
        prop_assert_eq!(value, simplest_decimal(eb, ea, resolution));
        let mirror = |e: End| End { value: -e.value, ..e };
        prop_assert_eq!(-value, simplest_decimal(mirror(ea), mirror(eb), resolution));
        let (lo, hi) = (a.min(b), a.max(b));
        prop_assert!(value >= lo - 2.0 * resolution && value <= hi + 2.0 * resolution, "{value} outside {lo}..{hi}");
    }

    /// e0b9b8a: ends on either side of zero give zero.
    #[test]
    fn simplest_decimal_across_zero_is_zero(a in 1e-3f64..1e3, b in 1e-3f64..1e3, closed in any::<bool>()) {
        let value = simplest_decimal(End { value: -a, closed }, End { value: b, closed }, 1e-3);
        prop_assert_eq!(value, 0.0);
    }

    /// d42030f (documented domains): log2_positive is an error exactly for zero, negative and non-finite values.
    #[test]
    fn log2_is_refused_outside_its_domain(bits in any::<u32>()) {
        let x = f32::from_bits(bits);
        prop_assert_eq!(log2_positive(x).is_ok(), x > 0.0 && x.is_finite());
    }

    /// d42030f: positive_scalar is an error exactly for a base that is not a positive normal number or a non-finite exponent.
    #[test]
    fn pow_is_refused_outside_its_domain(base in any::<u32>(), exponent in any::<u32>()) {
        let (b, e) = (f32::from_bits(base), f32::from_bits(exponent));
        prop_assert_eq!(positive_scalar(b, e).is_ok(), b.is_normal() && b > 0.0 && e.is_finite());
    }

    /// a7ed559, 6dac8c7 (NaN through unordered compares): maxss and minss give their second operand on NaN and std's max and min otherwise.
    #[test]
    fn selects_take_the_second_operand_on_nan(a in any::<f32>(), b in any::<f32>()) {
        if a.is_nan() || b.is_nan() {
            prop_assert_eq!(maxss(a, b).to_bits(), b.to_bits());
            prop_assert_eq!(minss(a, b).to_bits(), b.to_bits());
        } else {
            prop_assert_eq!(maxss(a, b), a.max(b));
            prop_assert_eq!(minss(a, b), a.min(b));
        }
    }

    /// a7ed559: the two clamps differ only on NaN, which one turns to the low end and the other keeps.
    #[test]
    fn clamps_differ_only_on_nan(v in any::<f32>(), lo in -1e6f32..1e6, width in 0.0f32..1e6) {
        let hi = lo + width;
        if v.is_nan() {
            prop_assert_eq!(clamp_nan_low(v, lo, hi), lo);
            prop_assert!(clamp_nan_kept(v, lo, hi).is_nan());
        } else {
            prop_assert_eq!(clamp_nan_low(v, lo, hi), v.clamp(lo, hi));
            prop_assert_eq!(clamp_nan_kept(v, lo, hi), v.clamp(lo, hi));
        }
    }

    /// The sample-rate ratios a host may ask for (the resampler's fraction): both roundings end within 1e-5 of the ratio.
    #[test]
    fn continued_fractions_reach_their_ratio(ratio in 0.1f64..10.0, nearest in any::<bool>()) {
        let rounding = if nearest { Rounding::Nearest } else { Rounding::Truncate };
        let (p, q) = continued_fraction(ratio, rounding);
        prop_assert!(q != 0.0);
        prop_assert!((p / q - ratio).abs() < 1e-5, "{p}/{q} for {ratio}");
    }
}

/// e0b9b8a, the original failing input's shape: the ends of a step of 0.5 either side of a decade settle on the decade.
#[test]
fn an_interval_holding_a_power_of_ten_gives_it() {
    let end = |value| End { value, closed: true };
    assert_eq!(simplest_decimal(end(9.0), end(11.0), 1.0), 10.0);
    assert_eq!(simplest_decimal(end(-1.0), end(1.0), 1.0), 0.0);
}
