//! Property tests of bugs the history fixed, over the library's public API.
use library::tables::{KeyedCurve, KeyedTable, MAX_PARTIALS};
use library::{Boundary, Curve, CurveError};
use proptest::prelude::*;

/// Floats of every kind a damaged file may hold, finite ones most often.
fn any_float() -> impl Strategy<Value = f32> {
    prop_oneof![
        8 => -1e4f32..1e4,
        1 => Just(f32::NAN),
        1 => Just(f32::INFINITY),
        1 => Just(f32::NEG_INFINITY),
    ]
}

proptest! {
    /// 918d899, d42030f: Curve::new accepts exactly finite, sorted knots with whole rows of finite values, and says which check failed.
    #[test]
    fn a_curve_is_accepted_exactly_when_it_is_checked_well(
        knots in proptest::collection::vec(any_float(), 0..6),
        values in proptest::collection::vec(any_float(), 0..14),
    ) {
        let finite = knots.iter().chain(&values).all(|v| v.is_finite());
        let rows = knots.len().max(1);
        let whole = values.len() % rows == 0;
        let sorted = knots.windows(2).all(|p| p[1] >= p[0]);
        let expected = if !finite {
            Err(CurveError::NonFinite)
        } else if !whole {
            Err(CurveError::InvalidShape)
        } else if !sorted {
            Err(CurveError::UnsortedKnots)
        } else {
            Ok(())
        };
        prop_assert_eq!(Curve::new(knots, values).map(|_| ()), expected);
    }

    /// 918d899: a curve read from RON is checked as Curve::new checks it, so a damaged file is an error, never a curve the engine indexes.
    #[test]
    fn a_curve_read_from_a_file_is_checked(
        knots in proptest::collection::vec(-100.0f32..100.0, 0..6),
        values in proptest::collection::vec(-100.0f32..100.0, 0..14),
    ) {
        let text = format!("(knots: {knots:?}, values: {values:?})");
        let read: Result<Curve, _> = ron::from_str(&text);
        prop_assert_eq!(read.is_ok(), Curve::new(knots, values).is_ok());
    }

    /// d42030f: at() never panics, refuses a query that is not finite, and for a checked scalar curve answers any finite query.
    #[test]
    fn a_scalar_lookup_answers_every_finite_query(
        mut knots in proptest::collection::vec(-100.0f32..100.0, 1..8),
        x in any_float(),
        boundary in prop_oneof![Just(Boundary::ZeroOutside), Just(Boundary::Extrapolate), Just(Boundary::Clamp)],
        seed in proptest::collection::vec(-100.0f32..100.0, 8),
    ) {
        knots.sort_by(f32::total_cmp);
        let values = seed[..knots.len()].to_vec();
        let (lo, hi) = (
            values.iter().copied().fold(f32::INFINITY, f32::min),
            values.iter().copied().fold(f32::NEG_INFINITY, f32::max),
        );
        let curve = Curve::new(knots.clone(), values).expect("sorted finite knots, one value each");
        match curve.at(x, boundary) {
            Err(e) => {
                prop_assert!(!x.is_finite(), "a finite query was refused: {e}");
                prop_assert_eq!(e, CurveError::NonFinite);
            }
            Ok(y) => {
                prop_assert!(x.is_finite());
                prop_assert!(y.is_finite());
                match boundary {
                    Boundary::Clamp => prop_assert!(y >= lo - 1e-3 && y <= hi + 1e-3, "{y} outside {lo}..{hi}"),
                    Boundary::ZeroOutside if knots.len() > 1 && (x < knots[0] || x > knots[knots.len() - 1]) => {
                        prop_assert_eq!(y, 0.0);
                    }
                    _ => {}
                }
            }
        }
    }

    /// 918d899 (per-partial tables bounded): a table whose last knot passes the largest partial count is an error and allocates no row;
    /// every other table adds in without a panic, at any pitch.
    #[test]
    fn a_per_partial_table_is_bounded_not_allocated(
        last_knots in proptest::collection::vec(
            prop_oneof![0.0f32..64.0, 60_000.0f32..70_000.0, Just(1e9f32), Just(3.0e38f32)],
            1..4,
        ),
        pitch in 0.0f32..127.0,
    ) {
        let entries: Vec<KeyedCurve> = last_knots
            .iter()
            .enumerate()
            .map(|(i, &last)| KeyedCurve {
                key: 30.0 + 20.0 * i as f32,
                curve: Curve::new(vec![0.0, last], vec![1.0, 2.0]).expect("two ascending knots"),
            })
            .collect();
        let mut out = Vec::new();
        let result = KeyedTable { entries }.add_at(pitch, &mut out);
        if last_knots.iter().any(|&k| !(k < MAX_PARTIALS as f32)) {
            prop_assert_eq!(result, Err(CurveError::TooManyPartials));
        } else {
            prop_assert_eq!(result, Ok(()));
            prop_assert!(out.len() <= MAX_PARTIALS as usize);
        }
    }
}

/// 918d899, the original failing input: a knot at 3e38 would have asked for a row per partial up to it.
#[test]
fn a_knot_far_past_any_partial_count_is_refused() {
    let table = KeyedTable {
        entries: vec![KeyedCurve { key: 60.0, curve: Curve::new(vec![0.0, 3.0e38], vec![0.0, 1.0]).unwrap() }],
    };
    assert_eq!(table.add_at(60.0, &mut Vec::new()), Err(CurveError::TooManyPartials));
}

/// The first factory preset, read once (one small file; the instruments' samples are not read).
fn a_preset() -> &'static library::Preset {
    static PRESET: std::sync::OnceLock<library::Preset> = std::sync::OnceLock::new();
    PRESET.get_or_init(|| {
        let library =
            library::Library::open(concat!(env!("CARGO_MANIFEST_DIR"), "/../../library")).expect("library/ opens");
        library.preset(&library.presets()[0]).expect("the first preset reads")
    })
}

proptest! {
    /// 918d899 (host state is checked as it is read): setting a parameter takes exactly the finite values inside its range
    /// (whole ones for a choice or a switch), reads back as set, and a refused value leaves the preset as it was.
    #[test]
    fn a_parameter_takes_what_its_range_allows(
        pick in any::<prop::sample::Index>(),
        value in prop_oneof![
            4 => -100.0f32..100.0,
            2 => (-60i32..60).prop_map(|v| v as f32),
            1 => Just(f32::NAN),
            1 => Just(f32::INFINITY),
            1 => Just(f32::NEG_INFINITY),
            1 => any::<f32>(),
        ],
    ) {
        let mut preset = a_preset().clone();
        let parameters = preset.parameters();
        let parameter = &parameters[pick.index(parameters.len())];
        let in_range = value.is_finite() && value >= parameter.min && value <= parameter.max;
        let whole = parameter.kind == library::parameters::Kind::Continuous || (value.fract() == 0.0 && value >= 0.0);
        let before = preset.clone();
        let result = preset.set(parameter.identifier, value).map(|_| ());
        match result {
            Ok(()) => {
                prop_assert!(in_range && whole, "{} took {value}", parameter.identifier);
                prop_assert_eq!(preset.get(parameter.identifier), Ok(value));
            }
            Err(library::ParameterError::OutOfRange { .. }) => {
                prop_assert!(!in_range);
                prop_assert_eq!(preset, before);
            }
            Err(library::ParameterError::NotWhole { .. }) => {
                prop_assert!(in_range && !whole);
                prop_assert_eq!(preset, before);
            }
            Err(other) => prop_assert!(false, "{other:?}"),
        }
    }

    /// 918d899: an identifier that is not a parameter is an error, and changes nothing.
    #[test]
    fn an_unknown_identifier_is_refused(name in "[a-z_]{1,12}", value in -10.0f32..10.0) {
        let mut preset = a_preset().clone();
        let known = preset.parameters().iter().any(|p| p.identifier == name);
        prop_assume!(!known);
        prop_assert!(matches!(preset.get(&name), Err(library::ParameterError::Unknown(_))));
        prop_assert!(matches!(preset.set(&name, value), Err(library::ParameterError::Unknown(_))));
        prop_assert_eq!(&preset, a_preset());
    }
}
