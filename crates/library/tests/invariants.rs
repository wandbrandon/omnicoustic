//! Implicit invariants of the library's data that the code above it indexes
//! with: every instrument of the shipped `library/` is read and checked
//! against what `prepare` and `engine` assume of it (keys inside 0..=127,
//! ascending grids, equaliser bands a filter can be designed from).
use library::{EqBand, KeyedCurve, KeyedTable, Library};
use proptest::prelude::*;

fn shipped() -> Library {
    Library::open(concat!(env!("CARGO_MANIFEST_DIR"), "/../../library")).expect("library/ opens")
}

fn check_bands(owner: &str, bands: &[EqBand], violations: &mut Vec<String>) {
    for (i, b) in bands.iter().enumerate() {
        let code = b.kind;
        let ok = b.frequency > 0.0 && b.q > 0.0 && code.fract() == 0.0 && (0.0..=16.0).contains(&code);
        if !ok {
            violations.push(format!("{owner}: band {i} {b:?}"));
        }
    }
}

// INVARIANT: the data every shipped instrument gives the key tables is
// indexable: `Keys::grid` strictly increasing and every grid, playable and
// per-key entry inside the MIDI range 0..=127 (the engine masks keys with
// `& 127` in bank.rs:206-258 and indexes `keys[key]` of 128 elements; a key
// 128 or above in a file would alias onto key 0..), `partials` (one per
// internal key from key 1) at most 127 entries, and every equaliser band
// designable: frequency > 0, q > 0 (alpha = sin(w0)/(2q) in
// `dsp::design::eq::design`), a kind code that is a whole number in 0..=16
// (`BandKind::from_stored` truncates, so 16.5 would silently become 16).
// Library files are authored by the converter, so this is a check of the
// shipped data, not of a parser: a hand-written RON with q = 0 passes the
// parser's finiteness check (`dsp`'s `eq_with_zero_q_is_finite` shows what
// that does). Exhaustive over every instrument of the repository's library.
// PROVED (exhaustive over the shipped data).
#[test]
fn every_shipped_instrument_has_indexable_keys_and_designable_equalisers() {
    let library = shipped();
    let mut violations = Vec::new();
    let mut checked = 0;
    for entry in library.instruments() {
        let Ok(i) = library.instrument(entry) else { panic!("{}: unreadable", entry.folder) };
        checked += 1;
        let who = entry.folder.as_str();
        if !i.keys.grid.windows(2).all(|w| w[0] < w[1]) {
            violations.push(format!("{who}: grid not strictly increasing"));
        }
        for (name, keys) in [("grid", &i.keys.grid), ("playable", &i.keys.playable)] {
            if let Some(k) = keys.iter().find(|k| **k > 127) {
                violations.push(format!("{who}: {name} key {k} above 127"));
            }
        }
        if i.keys.partials.len() > 127 {
            violations.push(format!("{who}: {} partial rows", i.keys.partials.len()));
        }
        check_bands(&format!("{who} celeste"), &i.celeste.equalizer, &mut violations);
        check_bands(&format!("{who} woosh"), &i.woosh.equalizer, &mut violations);
        check_bands(&format!("{who} guitar"), &i.guitar.string_equalizer, &mut violations);
        for table in [
            &i.hammer.voicing,
            &i.bloom.row_db,
            &i.celeste.row_db,
            &i.guitar.hammer_on.row_db,
            &i.guitar.pull_off.row_db,
        ] {
            let keys: Vec<f32> = table.entries.iter().map(|e| e.key).collect();
            if !keys.windows(2).all(|w| w[0] <= w[1]) {
                violations.push(format!("{who}: a keyed table's keys are not ascending: {keys:?}"));
            }
        }
        for table in [&i.percussion.knock, &i.percussion.onset] {
            if let Some(k) = table.keys.iter().find(|k| **k > 127) {
                violations.push(format!("{who}: percussion key {k}"));
            }
        }
    }
    assert!(checked >= 50, "only {checked} instruments checked");
    assert!(
        violations.is_empty(),
        "{} violations, first: {:#?}",
        violations.len(),
        &violations[..violations.len().min(10)]
    );
}

fn entry(key: f32, knots: Vec<f32>, values: Vec<f32>) -> Option<KeyedCurve> {
    Some(KeyedCurve { key, curve: library::Curve::new(knots, values).ok()? })
}

// INVARIANT: `KeyedTable::add_at(pitch, out)` never indexes past its
// entries, whatever the keys (sorted or not, equal, infinite, NaN) and
// whatever the pitch (tables.rs:62-83): the bracketing loop
// `while table[j + 1].key < pitch` runs only in the branch where
// `table[n-1].key > pitch` or the comparison is false for it, and it stops at the
// first `table[j+1].key >= pitch` or an unordered (NaN) one, so j + 1 <= n - 1.
// It errs, not panics, on a knot past 65 536 partials. Property over random
// tables of 1..6 entries with arbitrary f32 keys and pitches (finite, NaN,
// infinite). PROPERTY-CHECKED (the argument above proves the index).
proptest! {
    #[test]
    fn keyed_table_lookup_never_panics(
        keys in prop::collection::vec(prop::num::f32::ANY, 1..6),
        pitch in prop::num::f32::ANY,
        last_knot in 0u32..80_000,
    ) {
        let entries: Vec<KeyedCurve> = keys
            .iter()
            .filter_map(|&k| entry(k, vec![0.0, last_knot as f32], vec![1.0, 2.0]))
            .collect();
        let table = KeyedTable { entries };
        let mut out = Vec::new();
        match table.add_at(pitch, &mut out) {
            Ok(()) => prop_assert!(out.len() <= 80_001),
            Err(e) => prop_assert!(last_knot >= 65_536, "{e}"),
        }
    }
}
