//! The string alone: struck once and left free, it rings at its period.

use violin::STRING_RATE;
use violin::string::{BowedString, Drive, FingerSide, StringControl, Touch};

/// The lag (in steps, to a fraction) of the autocorrelation's peak near `expected`.
fn period(x: &[f32], expected: f64) -> f64 {
    let score = |lag: usize| -> f64 { x.iter().zip(&x[lag..]).map(|(a, b)| *a as f64 * *b as f64).sum() };
    let (low, high) = ((expected * 0.8) as usize, (expected * 1.2) as usize);
    let best = (low..high).max_by(|a, b| score(*a).total_cmp(&score(*b))).expect("a lag range");
    // The vertex of the parabola through the peak and its neighbours.
    let (l, m, r) = (score(best - 1), score(best), score(best + 1));
    best as f64 + 0.5 * (l - r) / (l - 2.0 * m + r)
}

/// The period, in steps, a string struck once rings at when it is asked
/// for `frequency` with its open note at `open`.
fn rung(frequency: f64, open: f64, side: FingerSide) -> f64 {
    let control = StringControl {
        touch: None,
        open_period: 1.0 / open,
        period: 1.0 / frequency,
        bow_position: 0.11,
        contact: 0.0,
        resonance: 0.998,
        loss_corner: 21_500.0,
    };
    let mut string = BowedString::new(1);
    string.set_finger_side(side);
    // Let the slow values settle, then strike.
    for _ in 0..20_000 {
        string.step(&control, Drive::Bow { force: 0.0, push: 0.0 });
    }
    string.step(&control, Drive::Bow { force: 1.0, push: 0.0 });
    let ring: Vec<f32> =
        (0..40_000).map(|_| string.step(&control, Drive::Bow { force: 0.0, push: 0.0 }).at_bow).collect();
    period(&ring[2000..], STRING_RATE / frequency.max(open))
}

#[test]
fn free_string_rings_at_its_period() {
    for side in [FingerSide::One, FingerSide::Three] {
        for frequency in [196.0, 440.0, 1318.5] {
            let (expected, measured) = (STRING_RATE / frequency, rung(frequency, 196.0, side));
            let cents = 1200.0 * (expected / measured).log2();
            assert!(
                cents.abs() < 3.0,
                "{frequency} Hz, {side:?}: period {measured:.2} steps, expected {expected:.2} ({cents:.1} cents)"
            );
        }
    }
}

#[test]
fn a_string_is_never_longer_than_it_is_open() {
    // Asked for 20 cents under its open note, it rings at the open note.
    let (open, asked) = (196.0, 196.0 * (-20.0f64 / 1200.0).exp2());
    let measured = rung(asked, open, FingerSide::Three);
    let cents = 1200.0 * (STRING_RATE / open / measured).log2();
    assert!(cents.abs() < 3.0, "{cents:.1} cents off the open note");
}

/// How alike a plucked string's wave is to itself half a period on, −1..1.
fn half_period_likeness(touch: Option<Touch>) -> f64 {
    let frequency = 220.0;
    let control = StringControl {
        touch,
        open_period: 1.0 / 196.0,
        period: 1.0 / frequency,
        bow_position: 0.18,
        contact: 0.0,
        resonance: 0.998,
        loss_corner: 21_500.0,
    };
    let mut string = BowedString::new(1);
    for _ in 0..20_000 {
        string.step(&control, Drive::Pluck(0.0));
    }
    string.step(&control, Drive::Pluck(1.0));
    let ring: Vec<f32> = (0..60_000).map(|_| string.step(&control, Drive::Pluck(0.0)).at_bow).collect();
    let (ring, half) = (&ring[20_000..], (0.5 * STRING_RATE / frequency) as usize);
    let dot = |lag: usize| -> f64 { ring.iter().zip(&ring[lag..]).map(|(a, b)| f64::from(*a) * f64::from(*b)).sum() };
    dot(half) / dot(0)
}

#[test]
fn a_finger_on_the_middle_of_a_plucked_string_brings_out_the_octave() {
    // The second path, half a period long under the finger, feeds the
    // even harmonics: the wave repeats after half a period.
    let (free, touched) = (half_period_likeness(None), half_period_likeness(Some(Touch::on_node(2))));
    assert!(touched > free + 0.5, "likeness {touched:.2} touched, {free:.2} free");
}
