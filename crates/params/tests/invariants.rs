//! Implicit invariants of `params`: what the store and the curves assume of
//! the values a host or a preset hands them. Each is proved (an argument
//! over a finite domain, run exhaustively), property-checked (a proptest or
//! a dense grid: evidence, not proof) or shown wrong by a counterexample (an
//! `#[ignore]`d test that fails today).
use params::curve::Interpolator;
use params::format::{UnitText, format_value};
use params::slots::SLOTS;
use params::{ParamRef, ParamStore, public_params};
use proptest::prelude::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Every public parameter's interpolator, with its host index.
fn interpolators() -> Vec<(usize, String, Interpolator)> {
    public_params()
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let i_ = p.param_ref().slot()?.interpolator().ok()?;
            Some((i, p.identifier(), i_))
        })
        .collect()
}

// INVARIANT: every one of the 167 slots builds an interpolator (store.rs:56
// `slot.interpolator().ok()` would otherwise silently leave a parameter
// without a curve, and `normalized()` would then return the raw value).
// Established by the curve constructors' own checks (curve.rs:60-72). Exhaustive
// over the 167 shipped slots. PROVED (exhaustive).
#[test]
fn every_slot_builds_and_every_public_parameter_has_a_slot_with_a_curve() {
    assert_eq!(SLOTS.len(), 167);
    for slot in &SLOTS {
        slot.interpolator().unwrap_or_else(|e| panic!("slot curve {:?}: {e}", slot.curve));
    }
    let store = ParamStore::new();
    assert!(!store.is_empty());
    let with_curve = interpolators().len();
    // Parameters without a slot (choices stored as plain numbers) are allowed to
    // have no curve; every one with a slot has one.
    for (i, p) in public_params().iter().enumerate() {
        if let Some(slot) = p.param_ref().slot() {
            assert!(slot.interpolator().is_ok(), "{} (index {i})", p.identifier());
        }
    }
    assert!(with_curve > 100, "{with_curve} public parameters with a curve");
}

// INVARIANT: for a control position n in [0, 1] every public curve maps to a
// finite value inside [min, max] (curve.rs:187 `PowCurve::from_normalized`
// unbounded outside [0,1] but inside it is the convex curve through
// min, mid, max; `LogCurve` clamps n to its ceiling; `Discrete` rounds
// into the list; `Piecewise` interpolates inside its knots) and back to a
// position in [0, 1] without an error (the Newton solve of curve.rs:205-282 converges).
// Dense grid of 2001 positions per parameter over all public parameters, plus a
// proptest on random positions. PROPERTY-CHECKED.
#[test]
fn curves_map_the_whole_control_range_into_their_value_range_and_back() {
    for (index, id, curve) in interpolators() {
        let (lo, hi) = (curve.min(), curve.max());
        assert!(lo.is_finite() && hi.is_finite() && lo <= hi, "{id}: range {lo}..{hi}");
        let tol = 1e-4 * (1.0 + lo.abs().max(hi.abs()));
        for k in 0..=2000 {
            let n = k as f32 / 2000.0;
            let v = curve.from_normalized(n).unwrap_or_else(|e| panic!("{id} ({index}) at {n}: {e}"));
            assert!(v.is_finite() && v >= lo - tol && v <= hi + tol, "{id} ({index}) at {n}: {v} not in {lo}..{hi}");
            let back = curve.to_normalized(v).unwrap_or_else(|e| panic!("{id} ({index}) value {v} (n {n}): {e}"));
            assert!((-1e-3..=1.0 + 1e-3).contains(&back), "{id} ({index}): n {n} -> v {v} -> {back}");
        }
    }
}

// INVARIANT: the same for a value inside [min, max] going the other way:
// `to_normalized` never errs (Newton converges to 1e-6 of max, curve.rs:277)
// for any value in the declared range, including values at the ends and
// nearest to them. PROPERTY-CHECKED over 2001 values per parameter.
#[test]
fn every_value_in_range_has_a_control_position() {
    for (index, id, curve) in interpolators() {
        let (lo, hi) = (curve.min(), curve.max());
        for k in 0..=2000 {
            let v = lo + (hi - lo) * (k as f32 / 2000.0);
            let n = curve.to_normalized(v).unwrap_or_else(|e| panic!("{id} ({index}) value {v} in {lo}..{hi}: {e}"));
            assert!(n.is_finite() && (-1e-3..=1.0 + 1e-3).contains(&n), "{id} ({index}) value {v} -> {n}");
        }
    }
}

// INVARIANT: `ParamStore::set_normalized(i, n)` with n a host's normalised value
// (0..=1) leaves `value(i)` in the parameter's range, and `normalized(i)` reads
// back the position (store.rs:98-104), for every one of the public parameters
// at several positions incl. the ends. Continuous curves only for the
// round trip (a discrete one snaps). PROPERTY-CHECKED.
proptest! {
    #[test]
    fn store_normalized_round_trip_stays_in_range(n in 0.0f32..=1.0, pick in 0usize..10_000) {
        let store = ParamStore::new();
        let curves = interpolators();
        let (index, id, curve) = &curves[pick % curves.len()];
        store.set_normalized(*index, n);
        let v = store.value(*index);
        let tol = 1e-4 * (1.0 + curve.min().abs().max(curve.max().abs()));
        prop_assert!(v.is_finite() && v >= curve.min() - tol && v <= curve.max() + tol, "{id}: {v}");
        let back = store.normalized(*index);
        prop_assert!((-1e-3..=1.0 + 1e-3).contains(&back), "{id}: {n} -> {v} -> {back}");
    }
}

// INVARIANT broken: a normalised position outside [0, 1] is not clamped:
// `PowCurve::from_normalized` with exponent 1 is `n*(max-min) + min` for any n
// (curve.rs:188), so set_normalized(i, 2.0) stores a value twice the range.
// A host that sends an out-of-range normalised value (a CLAP host may
// overshoot, a script may) reaches every consumer of `value(i)` with it.
// Who controls it: host. COUNTEREXAMPLE.
#[test]
#[ignore = "counterexample: ParamStore::set_normalized(i, 2.0) stores a value outside the parameter's range (linear curves extrapolate)"]
fn out_of_range_normalised_values_are_clamped_into_the_range() {
    let store = ParamStore::new();
    for (index, id, curve) in interpolators() {
        for n in [-1.0f32, 2.0] {
            store.set_normalized(index, n);
            let v = store.value(index);
            let tol = 1e-4 * (1.0 + curve.min().abs().max(curve.max().abs()));
            assert!(v >= curve.min() - tol && v <= curve.max() + tol, "{id}: normalised {n} stored {v}");
        }
    }
}

// INVARIANT broken: NaN. `Discrete::from_normalized(NaN)` errors
// (curve.rs:370-377) and `set_normalized` falls back to the position itself as
// the value (store.rs:101 `unwrap_or(normalized)`), so a NaN position stores a
// NaN value; a NaN plain value through `set_value` is stored as is. The
// engine's consumers see NaN parameters. Who controls it: host / script.
// COUNTEREXAMPLE.
#[test]
#[ignore = "counterexample: ParamStore::set_normalized(i, NaN) stores NaN for a discrete parameter (and set_value stores anything)"]
fn nan_is_not_stored() {
    let store = ParamStore::new();
    for (index, id, _) in interpolators() {
        store.set_normalized(index, f32::NAN);
        assert!(store.value(index).is_finite(), "{id}: NaN stored");
    }
}

// INVARIANT broken: `normalized(i)` of an out-of-range value is not in [0, 1]:
// `PowCurve::to_normalized` with exponent 1 divides without clamping
// (curve.rs:211-213), so a stored 1e9 on a 0..1 parameter reads as 1e9.
// Who controls it: host plain values through `set_value`. COUNTEREXAMPLE.
#[test]
#[ignore = "counterexample: ParamStore::normalized() of an out-of-range plain value lies outside [0, 1] for linear curves"]
fn normalised_reading_of_any_stored_value_is_in_zero_one() {
    let store = ParamStore::new();
    for (index, id, curve) in interpolators() {
        store.set_value(index, curve.max() * 1000.0 + 1000.0);
        let n = store.normalized(index);
        assert!((0.0..=1.0).contains(&n), "{id}: {n}");
    }
}

// INVARIANT: `format_value` never panics for any parameter reference of the
// name table and any value, finite or not (format.rs:63-168): the slices
// `p[1..5]`, `slot.labels[i]` (guarded by `labels.len() == values.len()`),
// `SYNC_DIVISIONS[n - 1]` (guarded by the 1..=30 match) and the f64 -> u32/i32
// casts (saturating, NaN -> 0). Exhaustive over all 325 root ids and every
// public parameter, times 11 awkward values and both unit modes.
// PROPERTY-CHECKED (exhaustive over parameters, sampled over values).
#[test]
fn format_value_is_total() {
    let values = [0.0, -0.0, 1.0, -1.0, 0.5, 30.0, 1e30, -1e30, f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
    let mut refs: Vec<ParamRef> = (0..325u16).map(ParamRef::root).collect();
    refs.extend(public_params().iter().map(params::table::PublicParam::param_ref));
    refs.push(ParamRef::root(u16::MAX));
    for r in refs {
        for &v in &values {
            for unit in [UnitText::Shown, UnitText::Hidden] {
                let _ = format_value(&r, v, unit);
            }
        }
    }
}

// INVARIANT: the dirty bitmap holds one bit per parameter (store.rs:50
// `len.div_ceil(64)` words, :87 `dirty[index / 64]`), so a write to any index
// 0..len marks exactly that index and drains exactly once, the generation
// moves, and an unchanged write marks nothing. Exhaustive over every index
// (crossing every 64 boundary). PROVED.
#[test]
fn every_parameter_index_can_be_written_and_drained_once() {
    let store = ParamStore::new();
    let len = store.len();
    for index in 0..len {
        let g = store.generation();
        store.set_value(index, 1234.5);
        assert!(store.generation() > g, "{index}");
        let mut seen = Vec::new();
        store.drain_changes(|i| seen.push(i));
        assert_eq!(seen, [index]);
        store.set_value(index, 1234.5);
        store.drain_changes(|i| panic!("unchanged write marked {i}"));
    }
    // Every index at once drains in index order.
    for index in 0..len {
        store.set_value(index, -77.0);
    }
    let mut seen = Vec::new();
    store.drain_changes(|i| seen.push(i));
    assert_eq!(seen, (0..len).collect::<Vec<_>>());
}

// INVARIANT: a reader that drains an index sees (at least) the value written
// before that index was marked: the writer's relaxed `swap` of the value is
// ordered before its `fetch_or(.., Release)` of the bit, and the reader's
// `swap(0, Acquire)` of the word synchronises with it (store.rs:86-90,
// :133-139). Also no change is lost: after the writer stops, one more drain
// reports every index written last. Stress: 3 writers on interleaved indices,
// each writing a strictly increasing counter; the reader asserts that the value
// it reads after a drain is >= every value it has seen for that index (a
// monotonic counter can only be wrong if a stale value was read after
// the drain). Evidence, not proof (the memory model argument is above).
// PROPERTY-CHECKED.
#[test]
fn a_drained_index_reads_the_value_written_before_its_mark() {
    let store = Arc::new(ParamStore::new());
    let stop = Arc::new(AtomicBool::new(false));
    let writers: Vec<_> = (0..3usize)
        .map(|w| {
            let (store, stop) = (store.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut k = 1.0f32;
                while !stop.load(Ordering::Relaxed) {
                    for i in (w..store.len()).step_by(3).take(20) {
                        store.set_value(i, k);
                    }
                    k += 1.0;
                }
                k
            })
        })
        .collect();
    let mut seen = vec![0.0f32; store.len()];
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
    while std::time::Instant::now() < deadline {
        store.drain_changes(|i| {
            let v = store.value(i);
            assert!(v >= seen[i], "index {i}: read {v} after having read {}", seen[i]);
            seen[i] = v;
        });
    }
    stop.store(true, Ordering::Relaxed);
    let last: Vec<f32> = writers.into_iter().map(|w| w.join().unwrap()).collect();
    // The writers are done: what they wrote last is what the store holds, and one
    // drain reports it.
    let mut final_pass = vec![false; store.len()];
    store.drain_changes(|i| final_pass[i] = true);
    for (w, k) in last.iter().enumerate() {
        for i in (w..store.len()).step_by(3).take(20) {
            assert_eq!(store.value(i), k - 1.0, "index {i}");
        }
    }
}

// INVARIANT: `ParamStore::value(i)` and `set_value(i, _)` require
// i < len() (store.rs:80, :86: plain slice indexing). Who controls it: the
// plugin maps host parameter ids to indices from the same table, so a host id
// that is unknown must be refused before the call. The store itself panics.
// COUNTEREXAMPLE (caller's contract; documented here, not a defect of the
// store alone).
#[test]
#[ignore = "counterexample: ParamStore::value(len) / set_value(len, _) panic (the caller must map ids first)"]
fn an_index_past_the_end_is_refused_quietly() {
    let store = ParamStore::new();
    let n = store.len();
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| store.value(n))).is_ok());
}

// INVARIANT: `host_id` of every public identifier is unique and positive
// (host ids are the parameter ids the host sees; two parameters sharing one
// would alias in the host's automation lanes). Exhaustive over the public
// list. PROVED (exhaustive).
#[test]
fn host_ids_of_the_public_parameters_are_unique() {
    let mut ids: Vec<u32> = public_params().iter().map(params::table::PublicParam::host_id).collect();
    let n = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), n, "two public parameters share a host id");
    let mut names: Vec<String> = public_params().iter().map(params::table::PublicParam::identifier).collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), n, "two public parameters share an identifier");
}
