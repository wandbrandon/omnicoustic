//! Property tests of bugs the history fixed, over physics' public API.
use physics::lifecycle::{MIN_RELEASE_VELOCITY, ResponseKind, attenuation_db, response};
use physics::mode_bank::{BankError, ModeBank};
use physics::tuning::{Error as TuningError, Scale};
use proptest::prelude::*;

/// Every f32 that may reach a table lookup: finite, huge, infinite and NaN.
fn any_input() -> impl Strategy<Value = f32> {
    prop_oneof![
        6 => -0.5f32..1.5,
        1 => Just(f32::NAN),
        1 => Just(f32::INFINITY),
        1 => Just(f32::NEG_INFINITY),
        1 => any::<f32>(),
        1 => Just(0.0f32),
        1 => Just(1.0f32),
    ]
}

fn any_kind() -> impl Strategy<Value = ResponseKind> {
    prop_oneof![
        Just(ResponseKind::NoteOn),
        Just(ResponseKind::NoteOff),
        Just(ResponseKind::Sustain),
        Just(ResponseKind::Aftertouch),
    ]
}

proptest! {
    /// a7ed559 (NaN through unordered compares): a response lookup never panics; NaN stays NaN, every other input lands in the table's range.
    #[test]
    fn a_response_lookup_keeps_nan_and_stays_in_range(
        table in proptest::collection::vec(0.0f32..=1.0, 129),
        value in any_input(),
        kind in any_kind(),
    ) {
        let table: [f32; 129] = table.try_into().expect("129 entries");
        let y = response(&table, value, kind);
        if value.is_nan() {
            prop_assert!(y.is_nan(), "{kind:?} of NaN gave {y}");
        } else {
            let lo = if kind == ResponseKind::NoteOff { MIN_RELEASE_VELOCITY } else { 0.0 };
            prop_assert!(y >= lo && y <= 1.0, "{kind:?} of {value} gave {y}");
            if kind == ResponseKind::NoteOn && value == 0.0 {
                prop_assert_eq!(y, 0.0);
            }
        }
    }

    /// a7ed559: an identity table answers more for a harder strike (note-on and note-off values never fall as the input rises).
    #[test]
    fn the_identity_response_never_falls(a in 0.0f32..=1.0, b in 0.0f32..=1.0, kind in any_kind()) {
        let identity: [f32; 129] = std::array::from_fn(|i| i as f32 / 128.0);
        let (lo, hi) = (a.min(b), a.max(b));
        prop_assert!(response(&identity, lo, kind) <= response(&identity, hi, kind));
    }

    /// a7ed559: the damper's attenuation lies in 0..=90 dB for any finite damping and time, is 90 with no modes, and keeps a NaN time.
    #[test]
    fn the_damper_attenuation_is_bounded_and_keeps_nan(
        time in 0.0f32..100.0,
        damping in proptest::option::of(0.0f32..1e4),
    ) {
        let a = attenuation_db(time, damping);
        prop_assert!((0.0..=90.0).contains(&a), "{a}");
        prop_assert_eq!(attenuation_db(time, None), 90.0);
        if damping.is_some() {
            prop_assert!(attenuation_db(f32::NAN, damping).is_nan());
        }
    }

    /// 0f75fe0: a scale is built exactly from cents that are present and finite, a keyboard map that is present, and slots that name a degree;
    /// once built it answers any key without a panic.
    #[test]
    fn a_scale_is_refused_not_panicked_on(
        cents in proptest::collection::vec(
            prop_oneof![8 => -2400.0f32..2400.0, 1 => Just(f32::NAN), 1 => Just(f32::INFINITY)],
            0..14,
        ),
        mapping in proptest::collection::vec(-2i32..16, 0..14),
        base_key in -200i32..200,
        reverse in any::<bool>(),
        keys in proptest::collection::vec(-5000i32..5000, 8),
    ) {
        let result = Scale::new(&cents, &mapping, base_key, reverse);
        let expected = if cents.is_empty() || mapping.is_empty() || cents.iter().any(|c| !c.is_finite()) {
            Some(TuningError::InvalidScale)
        } else if mapping.iter().any(|&slot| slot < 0 || slot as usize >= cents.len()) {
            Some(TuningError::UnmappedDegree)
        } else {
            None
        };
        match (result, expected) {
            (Ok(scale), None) => {
                for key in keys {
                    prop_assert!(scale.cents(key).is_finite());
                    prop_assert!((0..cents.len() as i32).contains(&scale.degree(key)));
                }
            }
            (Err(e), Some(want)) => prop_assert_eq!(e, want),
            (got, want) => prop_assert!(false, "{got:?} against {want:?}"),
        }
    }
}

/// 0f75fe0, the original failing input: no cents at all, which `cents.last().unwrap()` would have met.
#[test]
fn a_scale_without_cents_is_refused() {
    assert!(matches!(Scale::new(&[], &[0], 60, false), Err(TuningError::InvalidScale)));
}

/// The coefficients of `modes` modes at radius `r` and rising frequency, in the bank's layout (one pair per mode).
fn coefficients(modes: usize, r: f32) -> Vec<f32> {
    (0..modes)
        .flat_map(|m| {
            let w = 0.01 + 0.013 * m as f32;
            [-(r * r), 2.0 * r * w.cos()]
        })
        .collect()
}

proptest! {
    /// e4d3557: the mode bank advances exactly the samples it renders, so pieces of any length (of any mode count) give what one render gives.
    #[test]
    fn free_modes_rendered_in_pieces_match_one_render(
        modes in 1usize..30,
        radius in 0.9f32..0.99999,
        pieces in proptest::collection::vec(1usize..130, 1..12),
    ) {
        let total = pieces.iter().sum::<usize>();
        let feedback = coefficients(modes, radius);
        let start = |m: usize| 0.01 * (m as f32 + 1.0);
        let render = |lengths: &[usize]| {
            let mut old = vec![0f32; modes];
            let mut current: Vec<f32> = (0..modes).map(start).collect();
            let mut out = vec![0f32; total];
            let mut at = 0;
            for &n in lengths {
                let mut bank = ModeBank {
                    feedback: &feedback,
                    excitation: &[],
                    old: &mut old,
                    current: &mut current,
                    layout_shift: 0,
                };
                bank.render_free(0..modes, &mut out[at..at + n]).expect("a valid bank");
                at += n;
            }
            (out, old, current)
        };
        // Each call flushes states of 1e-18 and below, so pieces may differ there and no more.
        let (whole, cut) = (render(&[total]), render(&pieces));
        for (w, p) in whole.0.iter().zip(&cut.0).chain(whole.1.iter().zip(&cut.1)).chain(whole.2.iter().zip(&cut.2)) {
            prop_assert!((w - p).abs() <= 1e-12 + 1e-6 * w.abs(), "{w} against {p}");
        }
    }

    /// e4d3557: a driven bank in pieces of any length matches one block, the drive's last sample carried between them.
    #[test]
    fn driven_modes_rendered_in_pieces_match_one_render(
        modes in 1usize..14,
        radius in 0.9f32..0.9999,
        drive in proptest::collection::vec(-1.0f32..1.0, 1..200),
        cuts in proptest::collection::vec(1usize..70, 1..8),
    ) {
        let feedback = coefficients(modes, radius);
        let excitation: Vec<f32> = (0..modes).flat_map(|m| [0.1 + 0.01 * m as f32, -0.05]).collect();
        let render = |lengths: &[usize]| {
            let mut old = vec![0f32; modes];
            let mut current = vec![0f32; modes];
            let mut out = vec![0f32; drive.len()];
            let (mut at, mut previous, mut i) = (0, 0.0f32, 0);
            while at < drive.len() {
                let n = lengths[i % lengths.len()].min(drive.len() - at);
                let mut bank = ModeBank {
                    feedback: &feedback,
                    excitation: &excitation,
                    old: &mut old,
                    current: &mut current,
                    layout_shift: 0,
                };
                previous = bank
                    .render_driven(0..modes, &drive[at..at + n], previous, &mut out[at..at + n])
                    .expect("a valid bank");
                at += n;
                i += 1;
            }
            (out, old, current)
        };
        let (whole, pieces) = (render(&[drive.len()]), render(&cuts));
        for (w, p) in whole.0.iter().zip(&pieces.0) {
            prop_assert!((w - p).abs() <= 1e-5 * (1.0 + w.abs()), "{w} against {p}");
        }
    }

    /// 0f75fe0: coefficients that do not reach the last mode are an error and leave the state as it was.
    #[test]
    fn short_coefficients_fail_before_the_state_changes(
        modes in 1usize..12,
        have in 0usize..10,
        samples in 1usize..40,
    ) {
        prop_assume!(have < 2 * modes);
        let feedback = vec![0.5f32; have];
        let (mut old, mut current) = (vec![3.0f32; modes], vec![4.0f32; modes]);
        let mut bank = ModeBank {
            feedback: &feedback,
            excitation: &[],
            old: &mut old,
            current: &mut current,
            layout_shift: 0,
        };
        let mut out = vec![0f32; samples];
        prop_assert!(matches!(bank.render_free(0..modes, &mut out), Err(BankError::CoefficientLengths)));
        prop_assert!(old.iter().all(|&v| v == 3.0) && current.iter().all(|&v| v == 4.0));
    }
}
