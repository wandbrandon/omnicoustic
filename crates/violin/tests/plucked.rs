//! Plucked and struck strings: a key plucks its string, which rings at the
//! note's pitch and dies away once the key is up.

use violin::STRING_RATE;
use violin::bow::BowControl;
use violin::instrument::{Settings, Violin};
use violin::pluck::{Kind, Play, Strike};
use violin::string::StringControl;
use violin::voice::{Bowed, Voice};

/// The left channel of A4 held for half a second and let ring, `seconds`
/// long.
fn a4(kind: Kind, seconds: f64) -> Vec<f32> {
    let settings = Settings { play: Play::Plucked(kind), ..Settings::default() };
    let mut violin = Violin::new(settings, 1);
    violin.player().note_on(69, 100);
    (0..(seconds * 44_100.0) as usize)
        .map(|n| {
            if n == 22_050 {
                violin.player().note_off(69);
            }
            violin.tick()[0]
        })
        .collect()
}

fn level(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

#[test]
fn a_pluck_rings_at_its_pitch_and_is_damped_at_the_key_up() {
    let out = a4(Kind::Pizzicato, 1.0);
    assert!(out.iter().all(|x| x.is_finite()), "first bad sample at {:?}", out.iter().position(|x| !x.is_finite()));
    // It sounds within 10 ms and has fallen by the key-up, faster after.
    assert!(level(&out[..441]) > 1e-4, "the start is at {}", level(&out[..441]));
    let (early, late, damped) = (level(&out[2205..6615]), level(&out[15_435..19_845]), level(&out[30_870..35_280]));
    assert!(late < early && damped < 0.1 * late, "levels {early}, {late}, {damped}");
    // 100 periods of A4 are 10 022.7 samples: the ring repeats there,
    // within the half per cent an open string is tuned sharp.
    let ring = &out[4410..22_050];
    let alike = |lag: usize| ring.iter().zip(&ring[lag..]).map(|(a, b)| a * b).sum::<f32>();
    let best = (9900..10_150).max_by(|&a, &b| alike(a).total_cmp(&alike(b))).expect("a lag range");
    assert!((9950..=10_035).contains(&best), "100 periods take {best} samples");
}

#[test]
fn the_wood_of_the_bow_strikes_softer_than_a_finger() {
    let (finger, wood) = (a4(Kind::Pizzicato, 0.3), a4(Kind::ColLegno, 0.3));
    assert!(level(&wood) < 0.6 * level(&finger), "col legno {} against pizzicato {}", level(&wood), level(&finger));
}

#[test]
fn a_string_that_ran_under_the_bow_takes_a_pluck_softly() {
    // A voice that has not stopped since it was bowed passes from the bow
    // to the pluck in 10 ms, so a pluck in that time lands softened; a
    // voice that starts afresh takes it whole.
    let string = StringControl {
        touch: None,
        open_period: 1.0 / 294.0,
        period: 1.0 / 440.0,
        bow_position: 0.18,
        contact: 0.0,
        resonance: 0.99,
        loss_corner: 5000.0,
    };
    let lifted = BowControl {
        touch: None,
        velocity: 0.0,
        force: 0.0,
        contact: 0.0,
        stick: 0.5,
        force_level: 0.5,
        rosin: 0.0,
        noise: 0.5,
        frequency: 440.0,
        period_steps: (STRING_RATE / 440.0) as f32,
        position: 0.18,
        hair: 0.13,
        peak: 0.558,
    };
    let pluck = |voice: &mut Voice| {
        voice.strike(Kind::Pizzicato, Strike::new(100.0, 0.5, false));
        let out: Vec<f32> = (0..441).flat_map(|_| voice.tick_plucked(true, true, &string)).collect();
        level(&out)
    };
    let fresh = pluck(&mut Voice::new(1));
    let mut bowed = Voice::new(1);
    for _ in 0..441 {
        bowed.tick(Bowed::Yes, &string, &lifted);
    }
    let after_the_bow = pluck(&mut bowed);
    assert!(after_the_bow < 0.8 * fresh, "{after_the_bow} after the bow, {fresh} afresh");
}
