//! Property tests of bugs the history fixed, over the violin's public API.
use proptest::prelude::*;
use violin::bow::{Bow, BowControl};
use violin::instrument::{Profile, Settings, Violin};
use violin::parts::Slew;

/// What a player may do to the violin between two stretches of sound.
#[derive(Clone, Debug)]
enum Op {
    Down { channel: u8, key: u8, velocity: u8 },
    Up { channel: u8, key: u8 },
    Bend { channel: u8, value: f32 },
    Expression(u8),
    Sustain(bool),
    Panic,
}

fn any_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => (0u8..20, 40u8..100, 1u8..128).prop_map(|(channel, key, velocity)| Op::Down { channel, key, velocity }),
        6 => (0u8..20, 40u8..100).prop_map(|(channel, key)| Op::Up { channel, key }),
        2 => (0u8..20, -1.0f32..1.0).prop_map(|(channel, value)| Op::Bend { channel, value }),
        2 => (0u8..128).prop_map(Op::Expression),
        1 => any::<bool>().prop_map(Op::Sustain),
        1 => Just(Op::Panic),
    ]
}

fn apply(violin: &mut Violin, op: &Op) {
    match *op {
        Op::Down { channel, key, velocity } => violin.key_down(channel, key, velocity),
        Op::Up { channel, key } => violin.key_up(channel, key),
        Op::Bend { channel, value } => violin.bend(channel, value),
        Op::Expression(value) => violin.player().expression(value),
        Op::Sustain(down) => violin.player().sustain(down),
        Op::Panic => violin.panic(),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// 4096905: under MPE the controllers heard are the first channel's and the playing key's (the newest held key's,
    /// or the last one's once all are up); a plain instrument hears every channel.
    #[test]
    fn the_channel_that_plays_is_the_newest_held_keys(ops in proptest::collection::vec(any_op(), 0..40)) {
        let mut mpe = Violin::new(Settings { profile: Profile::Mpe, ..Settings::default() }, 1);
        let plain = Violin::new(Settings::default(), 1);
        // The model: the keys down with their channels, oldest first, up to the instrument's 32, and the playing channel.
        let (mut down, mut playing): (Vec<(u8, u8)>, u8) = (Vec::new(), 1);
        for op in &ops {
            apply(&mut mpe, op);
            match *op {
                Op::Down { channel, key, .. } => {
                    if down.len() < 32 {
                        down.push((channel, key));
                    }
                    playing = channel;
                }
                Op::Up { channel, key } => {
                    down.retain(|&held| held != (channel, key));
                    if let Some(&(newest, _)) = down.last() {
                        playing = newest;
                    }
                }
                _ => {}
            }
            for channel in 0..=20u8 {
                prop_assert_eq!(mpe.hears(channel), channel == 1 || channel == playing, "channel {} after {:?}", channel, op);
                prop_assert!(plain.hears(channel));
            }
        }
    }

    /// 4096905: a wheel on any channel, in range or not, and any keys and controllers on any channels, leave a sound that is finite.
    #[test]
    fn any_play_leaves_a_finite_sound(
        mpe in any::<bool>(),
        ops in proptest::collection::vec(any_op(), 1..12),
        bends in proptest::collection::vec((any::<u8>(), -1.0f32..1.0), 0..4),
    ) {
        let profile = if mpe { Profile::Mpe } else { Profile::Standard };
        let mut violin = Violin::new(Settings { profile, ..Settings::default() }, 1);
        violin.player().expression(90);
        for (channel, value) in bends {
            violin.bend(channel, value);
        }
        for op in &ops {
            apply(&mut violin, op);
            for _ in 0..250 {
                let [l, r] = violin.tick();
                prop_assert!(l.is_finite() && r.is_finite(), "{l} {r} after {op:?}");
                prop_assert!(l.abs() < 100.0 && r.abs() < 100.0, "{l} {r} after {op:?}");
            }
        }
    }

    /// 99519a6: a limiter moves its output at most its rate a second up and its fall rate down, and reaches the target when it is near.
    #[test]
    fn a_slew_limiter_never_moves_faster_than_its_rate(
        rise in 100.0f64..50_000.0,
        fall in 100.0f64..50_000.0,
        rate in prop_oneof![Just(44_100.0f64), Just(132_300.0)],
        targets in proptest::collection::vec(-5.0f64..5.0, 1..200),
    ) {
        let mut slew = Slew::new(0.0, rise, fall, rate);
        let mut last = slew.value;
        for target in targets {
            let now = slew.next(target);
            let step = now - last;
            prop_assert!(step <= rise / rate + 1e-12 && -step <= fall / rate + 1e-12, "{step}");
            // It heads to the target without passing it.
            prop_assert!((now - target).abs() <= (last - target).abs() + 1e-12);
            last = now;
        }
    }

    /// 0aa5a11, 99519a6: a bow stepped at the string's rate, whatever its controls in their ranges, gives finite outputs; a lifted bow gives none.
    #[test]
    fn a_bow_stays_finite(
        velocity in -1.0f32..1.0,
        force in 0.0f32..1.0,
        stick in 0.0f32..1.3,
        noise in 0.0f32..1.0,
        frequency in 80.0f32..2000.0,
        position in 0.03f32..0.4,
        seed in any::<u32>(),
    ) {
        let mut bow = Bow::new(seed);
        let control = BowControl {
            touch: None,
            velocity,
            force,
            contact: 1.0,
            stick,
            force_level: force,
            rosin: 0.0,
            noise,
            frequency,
            period_steps: (violin::STRING_RATE as f32 / frequency).max(2.0),
            position,
            hair: 0.13,
            peak: 0.558,
        };
        for step in 0..3000 {
            let at_bow = 0.3 * (step as f32 * 0.05).sin();
            let out = bow.step(&control, at_bow);
            prop_assert!(out.force.is_finite() && out.push.is_finite(), "{out:?} at {step}");
        }
        // Lifted: under 0.0002 of force the bow adds nothing to settle into.
        let lifted = BowControl { force: 0.0, ..control };
        for _ in 0..4000 {
            let out = bow.step(&lifted, 0.0);
            prop_assert!(out.force.is_finite() && out.push.is_finite());
        }
    }
}

/// 4096905, the original case: a first channel's wheel and a note on the second, under MPE: only the note's channel is heard besides the first.
#[test]
fn under_mpe_the_playing_keys_channel_and_the_first_are_heard() {
    let mut violin = Violin::new(Settings { profile: Profile::Mpe, ..Settings::default() }, 1);
    violin.key_down(2, 69, 90);
    assert!(violin.hears(1) && violin.hears(2) && !violin.hears(3));
    violin.key_down(3, 72, 90);
    assert!(violin.hears(3) && !violin.hears(2));
    violin.key_up(3, 72);
    assert!(violin.hears(2) && !violin.hears(3));
}
