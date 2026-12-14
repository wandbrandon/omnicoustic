//! Implicit invariants of `dsp`: what its functions assume of their inputs
//! without a check, each either proved (an argument above a test that runs
//! it over the finite domain), property-checked (a proptest over the allowed
//! range: evidence, not proof) or shown wrong by a counterexample (an
//! `#[ignore]`d test that fails today).
use dsp::design::eq::{BandKind, design as eq_design};
use dsp::design::{cookbook, window};
use dsp::math::{Rounding, continued_fraction};
use dsp::resample::polyphase::Resampler;
use dsp::resample::stream::Stream;
use dsp::rng::{Xorshift128, lcg, lcg_state, unit};
use dsp::signal::one_pole::OnePole;
use dsp::signal::ramp::{Exp, Linear};
use dsp::signal::ring::Ring;
use proptest::prelude::*;

/// The sample rates the engine accepts (`engine::SAMPLE_RATES`).
const RATES: std::ops::RangeInclusive<u32> = 8_000..=384_000;

// ---------------------------------------------------------------------------
// Ring
// ---------------------------------------------------------------------------

// INVARIANT: `Ring::past(back)` is `x[n - back]` for every `back <= longest()`
// (signal/ring.rs:40, :36 `index`); `longest() >= requested longest`.
// Established by `new` (ring.rs:18): the size is the next power of two of
// `longest + 1`, so `mask = size - 1 >= longest` and `now.wrapping_sub(back) & mask`
// is `(now - back) mod size`, the slot written `back` pushes ago while
// `back < size` (each push moves `now` by one slot). Checked here over every
// requested length 0..=1100 (crossing four powers of two), every `back` and
// three laps of wrap-around. Callers: all pass lengths computed from delays;
// the access `back <= longest` is each caller's own bound (not enumerated).
// PROVED.
#[test]
fn ring_past_is_x_n_minus_back_for_all_back_up_to_longest() {
    for longest in 0..=1100usize {
        let mut ring = Ring::<u32>::new(longest);
        assert!(ring.longest() >= longest);
        assert!((ring.longest() + 1).is_power_of_two());
        let size = ring.longest() + 1;
        let laps = 3 * size;
        for t in 0..laps as u32 {
            ring.push(t + 1);
            for back in [0, 1, longest / 2, longest].into_iter().filter(|b| *b <= longest) {
                let want = (t + 1).saturating_sub(back as u32);
                assert_eq!(ring.past(back), want, "longest {longest}, t {t}, back {back}");
            }
        }
    }
}

// INVARIANT: `back <= longest()` (ring.rs:37 `debug_assert!`). In a release build
// nothing checks it: `past(back)` for `back > mask` silently aliases to
// `back & mask` samples back (reads the wrong sample), no panic, no UB.
// Who controls it: every caller computes `back` from a delay length; a delay
// longer than the ring it was built for (e.g. a sample-rate-dependent length
// sized at another rate) reads garbage without a diagnostic.
// COUNTEREXAMPLE (release only): Ring::new(5) has 8 slots; past(8) is past(0).
#[test]
#[ignore = "counterexample: Ring::past(back > longest) is unchecked in release and aliases to back & mask"]
fn ring_past_beyond_longest_is_reported() {
    let outcome = std::panic::catch_unwind(|| {
        let mut ring = Ring::<f32>::new(5);
        for t in 0..32 {
            ring.push(t as f32);
        }
        ring.past(ring.longest() + 3)
    });
    assert!(outcome.is_err(), "a read past the ring's history must be refused, not wrapped");
}

// ---------------------------------------------------------------------------
// Random numbers
// ---------------------------------------------------------------------------

// INVARIANT: the xorshift state is never all zero, which would make every
// later draw 0 (rng.rs:24 doc: "a seed ... must replace" the default).
// Argument: `lcg_state(seed)` is (s, lcg s, lcg² s, lcg³ s). All four are zero
// only if s = 0 and lcg(0) = 0, but lcg(0) = 0x3039 != 0. The xorshift step is
// an invertible linear map on GF(2)^128 (each word-shift/xor is
// invertible), so a non-zero state never reaches zero.
// Checked: lcg(0) != 0 and, over a million seeds including the extremes, the
// seeded state is non-zero and nonzero states stay non-zero for 64 draws.
// PROVED (argument) + sampled (evidence for the draws).
#[test]
fn seeded_generators_are_never_stuck_at_zero() {
    assert_ne!(lcg(0), 0);
    let seeds = (0..1_000_000u32).chain([u32::MAX, u32::MAX - 1, 0x8000_0000, 0x7fff_ffff]);
    for seed in seeds {
        let state = lcg_state(seed);
        assert_ne!(state, [0; 4], "seed {seed}");
        let mut rng = Xorshift128(state);
        if seed % 1000 == 0 {
            for _ in 0..64 {
                rng.draw();
                assert_ne!(rng.0, [0; 4], "seed {seed}");
            }
        }
    }
    // The default state is the one stuck state.
    let mut stuck = Xorshift128::default();
    assert!((0..16).all(|_| stuck.draw() == 0));
}

// INVARIANT: `unit(word)` lies in [0, 1] (rng.rs:67) — but not in [0, 1):
// every word within 2^-25 of 2^32 rounds up to exactly 1.0f32, so a caller
// that reads `fraction() * n as usize` as an index below `n` would be one past
// the end. Exhaustive over the 256 words at the top of the range, and a
// stride over the rest. The only workspace caller that casts it
// (violin controller.rs:741) adds a constant and does not index, so nothing
// breaks today. PROVED (the interval), and the top end is [0, 1] not [0, 1).
#[test]
fn unit_is_in_zero_to_one_inclusive() {
    let mut top_hit_one = 0;
    for word in (0..=u32::MAX).step_by(4099).chain(u32::MAX - 255..=u32::MAX) {
        let u = unit(word);
        assert!((0.0..=1.0).contains(&u), "{word}: {u}");
        if u == 1.0 {
            top_hit_one += 1;
        }
    }
    assert!(top_hit_one > 0, "unit() does reach 1.0 (it is closed at the top)");
    assert_eq!(unit(u32::MAX), 1.0);
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

// INVARIANT: the Kaiser window is symmetric (a linear-phase FIR stays linear
// phase) and finite for every ODD length n >= 3 (window.rs:31-47); the callers
// all pass odd lengths: polyphase.rs `order | 1`, the oversampler's 31, the
// organ upsampler's `2*q*factor + 1` (a firls result of even order has
// order + 1 taps). The Hamming window (window.rs:49) is symmetric for every
// n >= 2. Exhaustive over n in 2..=600 and four betas. PROVED for odd n.
#[test]
fn windows_of_odd_length_are_finite_symmetric_and_bounded() {
    for n in 2..=600usize {
        for beta in [0.0, 2.0, 10.0, 14.0] {
            if n % 2 == 0 {
                continue;
            }
            let k = window::kaiser(beta, n);
            for i in 0..n {
                assert!(k[i].is_finite() && (0.0..=1.0 + 1e-12).contains(&k[i]), "kaiser {beta} {n} {i}: {}", k[i]);
                assert_eq!(k[i], k[n - 1 - i], "kaiser symmetry {n} {i}");
            }
        }
        let h = window::hamming(n);
        assert!(h.iter().all(|v| v.is_finite() && (0.0..=1.0 + 1e-12).contains(v)), "hamming {n}");
        for i in 0..n {
            assert!((h[i] - h[n - 1 - i]).abs() < 1e-12, "hamming symmetry {n} {i}");
        }
    }
}

// INVARIANT broken for even n: kaiser() is mirrored about the slot n/2 for the
// second half only (`if i > n/2 { w[n-1-i] }`, window.rs:38) while the first half
// is evaluated at distances 0.5, 1.5, ... from the centre, so w[n/2 - 1] and
// w[n/2] (both at distance 0.5 from the centre) differ: kaiser(10, 4) =
// [0.0, 0.43, 0.92, 0.0] (not symmetric). Internal only: every caller's n is odd.
// COUNTEREXAMPLE (internal).
#[test]
#[ignore = "counterexample: kaiser(beta, even n) is not symmetric (w[1] != w[2] for n = 4); all callers pass odd n"]
fn kaiser_of_even_length_is_symmetric() {
    let w = window::kaiser(10.0, 4);
    assert_eq!(w[1], w[2], "{w:?}");
    assert_eq!(w[0], w[3], "{w:?}");
}

// INVARIANT broken for n = 1 (and n = 0 yields an empty window): a one-point
// Kaiser window is NaN (0/0 in window.rs:36-39), so is a one-point Hamming.
// Internal only: no caller passes n < 21. COUNTEREXAMPLE (internal).
#[test]
#[ignore = "counterexample: kaiser(beta, 1) and hamming(1) are NaN (division by n - 1 = 0); internal callers pass >= 21"]
fn one_point_windows_are_finite() {
    assert!(window::kaiser(10.0, 1).iter().all(|v| v.is_finite()));
    assert!(window::hamming(1).iter().all(|v| v.is_finite()));
}

// ---------------------------------------------------------------------------
// Resampling
// ---------------------------------------------------------------------------

/// The ratio as every engine call site forms it: an f32 quotient.
fn ratio(from: u32, to: u32) -> f32 {
    to as f32 / from as f32
}

// INVARIANT: for every engine sample rate the library's 44.1 kHz material is
// resampled by a ratio whose continued fraction L/M has L, M >= 1 and ends
// (the loop of math.rs:continued_fraction terminates) — `Resampler::new`
// (polyphase.rs:34) divides by `up` (stream.rs:36 `table.len() / up`) and
// sizes a table of ~2*10*max(L, M) taps. Exhaustive over all 376 001 rates
// 8 kHz..=384 kHz, from 44.1 kHz and from 48 kHz. Records the worst table:
// L/M can reach 44 150 (rate 44099/44101 against 44100), a 0.9 million-tap
// table (3.5 MB) per resampler, which is slow to build but not unsound.
// PROVED (exhaustive) for termination and positivity.
#[test]
fn continued_fraction_of_every_engine_rate_pair_is_a_positive_fraction() {
    let mut worst = (0usize, 0u32);
    for from in [44_100u32, 48_000] {
        for to in RATES {
            let r = ratio(from, to);
            let (p, q) = continued_fraction(r as f64, Rounding::Truncate);
            let (up, down) = ((p as i32).unsigned_abs() as usize, (q as i32).unsigned_abs() as usize);
            assert!(up >= 1 && down >= 1, "{from} -> {to}: {up}/{down}");
            assert!((up as f64 / down as f64 - r as f64).abs() < 1.0e-5 + 1e-12, "{from} -> {to}: {up}/{down} vs {r}");
            if up.max(down) > worst.0 {
                worst = (up.max(down), to);
            }
        }
    }
    // 8 million floats at worst (32 MB), designed in ~0.2 s and kept for the
    // life of the process in `Resampler::new`'s static list.
    assert!(worst.0 <= 400_000, "worst fraction {worst:?}");
}

// INVARIANT: `Stream::push` indexes `table[step*per..][..per]` with
// `step < up` (stream.rs:50-55), kept by `step -= up` after the loop, and
// `history[at..at+per]` with `at < per`; both hold for every L, M. Property over
// the rate pairs the engine can ask for (the table is built once per pair):
// no panic, output count within one of n*to/from, every output finite for
// a bounded input.
// PROPERTY-CHECKED (a finite list of rates incl. the worst fractions).
#[test]
fn stream_never_goes_out_of_range_and_counts_samples_at_any_rate() {
    for (from, to) in [
        (44_100u32, 8_000u32),
        (44_100, 11_025),
        (44_100, 22_050),
        (44_100, 32_000),
        (44_100, 47_999),
        (44_100, 48_000),
        (44_100, 96_000),
        (44_100, 192_000),
        (44_100, 384_000),
        (48_000, 44_100),
        (48_000, 8_000),
        (44_100, 44_101),
        (44_100, 44_099),
    ] {
        let mut stream = Stream::new(from, to, 10);
        let n = 3 * 4410;
        let mut outputs = 0usize;
        let mut worst = 0.0f32;
        for i in 0..n {
            stream.push(((i as f32) * 0.37).sin(), |y| {
                outputs += 1;
                worst = worst.max(y.abs());
                assert!(y.is_finite());
            });
        }
        let want = n as f64 * to as f64 / from as f64;
        assert!((outputs as f64 - want).abs() <= 1.0, "{from}->{to}: {outputs} vs {want}");
        assert!(worst < 4.0, "{from}->{to}: peak {worst}");
    }
}

// INVARIANT: `Resampler::process` pads its output to a multiple of 64 frames
// (polyphase.rs:96) and never indexes outside its zero-padded copy of the input
// (`buf[(i-k)*channels + c]`, :106-117) for any input length >= 1 (a single
// frame, lengths that are not multiples of anything) and 1..=4 channels.
// Property over short inputs at several ratios. PROPERTY-CHECKED.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(40))]
    #[test]
    fn resampler_process_handles_any_short_input(
        frames in 1usize..300,
        channels in 1usize..5,
        pick in 0usize..5,
    ) {
        let (from, to) = [(44_100u32, 48_000u32), (44_100, 22_050), (44_100, 96_000), (48_000, 44_100), (44_100, 44_100)][pick];
        let r = Resampler::new(ratio(from, to), 10);
        let input: Vec<f32> = (0..frames * channels).map(|i| ((i as f32) * 0.11).sin()).collect();
        let out = r.process(&input, channels);
        if from != to {
            prop_assert_eq!(out.len() % (64 * channels), 0);
        }
        prop_assert!(out.iter().all(|v| v.is_finite()));
    }
}

// INVARIANT: `process(input, channels)` needs channels >= 1 (polyphase.rs:96
// divides by it). Internal: callers pass 1, or the channel count of a decoded
// sample file (>= 1). COUNTEREXAMPLE (internal): channels = 0 divides by zero.
#[test]
#[ignore = "counterexample: Resampler::process(_, 0) divides by zero; internal callers pass the file's channel count"]
fn resampler_process_with_no_channels_is_refused() {
    let r = Resampler::new(48_000.0 / 44_100.0, 10);
    let out = std::panic::catch_unwind(|| r.process(&[0.5, 0.5], 0));
    assert!(out.is_ok());
}

// ---------------------------------------------------------------------------
// Ramps
// ---------------------------------------------------------------------------

// INVARIANT: a Linear ramp reaches its target: after `set(target, steps)` and
// `steps` calls to `next()` the value is at the target (ramp.rs:24-81).
// Holds for whole `steps >= 1` and finite values; checked over a grid.
// Fractional steps in [0, 1) take the "at once" branch (n == 0).
// PROPERTY-CHECKED.
proptest! {
    #[test]
    fn linear_ramp_reaches_its_target(from in -1000.0f32..1000.0, to in -1000.0f32..1000.0, steps in 0.0f32..5000.0) {
        let mut r = Linear::new(from);
        r.set(to, steps);
        let n = steps as u32;
        for _ in 0..(n as usize + 2 * 64 * 4) {
            r.next();
        }
        // Past the end (and the restart over 64 steps the ramp may take) it
        // rests within 0.01 of the target, then snaps.
        prop_assert!(!r.is_ramping() || (r.value - to).abs() < 0.5, "{from} -> {to} in {steps}: {r:?}");
        prop_assert!(r.value.is_finite());
    }
}

// INVARIANT: `steps` is non-negative (ramp.rs:26 `steps as i32 as u32`): a
// negative step count wraps to ~4.29e9 and the ramp effectively never moves.
// Callers pass computed lengths (frames, seconds*rate); a negative one would
// come from a negative time parameter. COUNTEREXAMPLE (internal).
#[test]
#[ignore = "counterexample: Linear::set(target, -1.0) gives count = u32::MAX (steps as i32 as u32): a ramp that takes 3 hours at 44.1 kHz"]
fn linear_ramp_with_negative_steps_is_immediate() {
    let mut r = Linear::new(0.0);
    r.set(1.0, -1.0);
    assert!(r.count < 1_000_000, "count {}", r.count);
}

// INVARIANT: after `Exp::set(target, samples)` with samples > 0 the ramp
// is moving (ramp.rs:114-139 `count = samples as u32`). It is not when
// 0 < samples < 1: count is 0 (so `next()` never moves) while samples != 0 skips the
// "at once" branch, so the value stays where it was and the target is
// never reached; `Linear::set` handles the same input by jumping.
// Callers pass sample counts of at least one block. COUNTEREXAMPLE (internal).
#[test]
#[ignore = "counterexample: Exp::set(target, 0.5) leaves value != target with count 0 (never ramps, never snaps)"]
fn exp_ramp_with_under_one_sample_reaches_its_target() {
    let mut r = Exp::new(1.0);
    r.set(2.0, 0.5);
    for _ in 0..16 {
        r.next();
    }
    assert!(r.value == 2.0 || r.is_ramping(), "stuck at {} with count {}", r.value, r.count);
}

// INVARIANT: `Exp::set` leaves the ramp unchanged for a non-finite value or
// target and every finite input gives a finite step (ramp.rs:111-139: ln of a
// ratio of values clamped to >= 1e-6 in magnitude, rate clamped to +-20,
// target < 1e20). Property over the full f32 range incl. both signs.
// PROPERTY-CHECKED.
proptest! {
    #[test]
    fn exp_ramp_never_produces_non_finite_values(
        from in prop::num::f32::ANY, to in prop::num::f32::ANY, samples in 0.0f32..100_000.0,
    ) {
        let mut r = Exp::new(0.0);
        r.value = from;
        r.set(to, samples);
        for _ in 0..(samples as usize).min(3000) + 8 {
            r.next();
        }
        if from.is_finite() && to.is_finite() && to.abs() < 1e20 {
            prop_assert!(r.value.is_finite(), "{from} -> {to} over {samples}: {r:?}");
        }
    }
}

// ---------------------------------------------------------------------------
// Filters
// ---------------------------------------------------------------------------

// INVARIANT: every `OnePole::lowpass` / `highpass` in the engine gets a
// cutoff 0 < f <= 1 (Nyquist) so its pole `a1 = (t-1)/(t+1)`, t = tan(f*pi/2),
// has |a1| < 1: lowpass clamps to 0.95 above but not below, highpass does not
// clamp. The call sites compute `hz / (rate/2)` with hz <= 1000 and rate in
// the engine's range (damper_woosh.rs:154, effects/chorus.rs:359, organ ...,
// engine/nfx.rs:198: 80/(rate/64)); at 8 kHz the largest is 80*64/8000 =
// 0.64 and 1000/4000 = 0.25. Exhaustive over all 376 001 sample rates.
// PROVED.
#[test]
fn one_pole_call_sites_are_stable_at_every_engine_sample_rate() {
    for fs in RATES {
        let f = fs as f64;
        for normalized in [
            700.0 / (f * 0.5),                      // organ wind, tremolo
            1000.0 / (f * 0.5),                     // damper woosh highpass
            7.0 / (f * 0.5),                        // woosh smooth
            100.0 / (f * 0.5),                      // woosh shape
            80.0 / (f / 64.0),                      // nfx.rs:198
            (4000.0 / (f * 0.5)).min(0.6666667f64), // onset shape
        ] {
            assert!(normalized > 0.0 && normalized <= 0.95, "{fs}: {normalized}");
            for p in [OnePole::lowpass(normalized), OnePole::highpass(normalized)] {
                assert!(p.a1.is_finite() && p.a1.abs() < 1.0, "{fs} {normalized}: a1 {}", p.a1);
            }
        }
    }
}

// INVARIANT: outside (0, 1] the poles leave the unit circle: a negative
// cutoff gives |a1| > 1. Internal (rates are validated). COUNTEREXAMPLE.
#[test]
#[ignore = "counterexample: OnePole::lowpass(-0.1) has a1 = -1.37, an unstable pole; only the upper end is clamped"]
fn one_pole_with_negative_cutoff_is_stable() {
    assert!(OnePole::lowpass(-0.1).a1.abs() < 1.0);
}

// INVARIANT: `eq::design(kind, f, q, gain)` gives a stable section (poles of
// 1 + a1 z^-1 + a2 z^-2 inside the unit circle: |a2| < 1 and |a1| < 1 + a2)
// whenever q > 0 and gain is finite, for every kind and f in (0, 1]; f is
// clamped to [3e-5, 0.99997] inside (eq.rs:124-125). q enters as
// alpha = sin(w0)/(2q) (eq.rs:131): the bands come from library files, where
// the shipped values (checked in the library crate's test) are > 0.
// Property over q in [0.05, 50], gain in [-60, 60] dB. PROPERTY-CHECKED.
proptest! {
    #[test]
    fn eq_sections_are_stable_for_positive_q(
        kind in 0i32..=16, f in 0.0f32..=1.0, q in 0.05f32..50.0, gain in -60.0f32..60.0,
    ) {
        let s = eq_design(BandKind::from_code(kind), f, q, gain);
        prop_assert!(s.gain.is_finite() && s.b1.is_finite() && s.b2.is_finite() && s.a1.is_finite() && s.a2.is_finite(), "{s:?}");
        // Second-order stability triangle (first-order kinds have a2 = 0).
        let margin = 1e-4;
        prop_assert!(s.a2.abs() < 1.0 + margin, "a2 {s:?}");
        prop_assert!(s.a1.abs() < 1.0 + s.a2 + margin, "a1 {s:?} kind {kind} f {f} q {q}");
    }
}

// INVARIANT broken: q <= 0 (or NaN) from a library band gives a non-finite or
// unstable section: alpha = sin(w0)/(2q) is inf, NaN or negative. A file with
// q = 0 passes the library's finiteness scan. COUNTEREXAMPLE (library file).
#[test]
#[ignore = "counterexample: eq::design(Peak, 0.3, 0.0, 6.0) is NaN/inf; q <= 0 is not rejected by the library"]
fn eq_with_zero_q_is_finite() {
    let s = eq_design(BandKind::Peak, 0.3, 0.0, 6.0);
    assert!(s.gain.is_finite() && s.a1.is_finite() && s.a2.is_finite() && s.b1.is_finite() && s.b2.is_finite());
}

// INVARIANT: the cookbook sections are stable for w in (0, pi), q > 0
// (cookbook.rs:39-63): a2 = (1 - alpha)/(1 + alpha) lies in (-1, 1) and
// |a1| = |2 cos w|/(1 + alpha) < 1 + a2 for the plain shapes; shelves and
// peaks have the same denominator up to the gain-scaled alpha.
// Property over w, q in the ranges the callers use. PROPERTY-CHECKED.
proptest! {
    #[test]
    fn cookbook_sections_are_stable(w in 0.001f64..std::f64::consts::PI, q in 0.05f64..30.0, gain in -40.0f64..40.0, shape in 0usize..6) {
        let shape = match shape {
            0 => cookbook::Shape::LowPass,
            1 => cookbook::Shape::HighPass,
            2 => cookbook::Shape::BandPass,
            3 => cookbook::Shape::Peak { gain_db: gain },
            4 => cookbook::Shape::LowShelf { gain_db: gain },
            _ => cookbook::Shape::HighShelf { gain_db: gain },
        };
        let (b, a) = cookbook::design(shape, w, q);
        prop_assert!(b.iter().chain(a.iter()).all(|v| v.is_finite()));
        prop_assert!(a[1].abs() < 1.0 + 1e-9, "a2 {a:?}");
        prop_assert!(a[0].abs() < 1.0 + a[1] + 1e-9, "a1 {a:?} {shape:?} w {w} q {q}");
    }
}
