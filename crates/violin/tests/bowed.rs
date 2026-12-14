//! The bow and the string together: inside the force window the string
//! slips once a period (Helmholtz motion), so the note sounds at its pitch.

use violin::STRING_RATE;
use violin::bow::BowControl;
use violin::string::StringControl;
use violin::voice::{Bowed, Voice};

#[test]
fn bowed_string_slips_once_a_period() {
    // What the reference's controller holds on a steady A4 on the D string; it tunes
    // the string 24 cents sharp to make up for the end filters' delay.
    let (frequency, string_frequency) = (440.0, 446.27);
    let string = StringControl {
        touch: None,
        open_period: 0.003_374_87,
        period: 1.0 / string_frequency,
        bow_position: 0.085,
        contact: 1.0,
        resonance: 0.9849,
        loss_corner: 3571.0,
    };
    let bow = BowControl {
        touch: None,
        velocity: 0.652,
        force: 0.672,
        contact: 1.0,
        stick: 0.4636,
        force_level: 0.5,
        rosin: 0.0,
        noise: 0.5,
        frequency: string_frequency as f32,
        period_steps: (STRING_RATE / string_frequency) as f32,
        position: 0.085,
        hair: 0.13,
        peak: 0.558,
    };
    let mut voice = Voice::new(1);
    let rendered: Vec<f32> = (0..44_100).map(|_| voice.tick(Bowed::Yes, &string, &bow)[violin::STEPS - 1]).collect();
    let steady = &rendered[22_050..];
    assert!(steady.iter().all(|x| x.is_finite() && x.abs() < 10.0), "the loop stays bounded");

    // The autocorrelation at each lag, over the signal's power.
    let power: f64 = steady.iter().map(|x| *x as f64 * *x as f64).sum();
    let at = |lag: usize| -> f64 {
        steady.iter().zip(&steady[lag..]).map(|(a, b)| *a as f64 * *b as f64).sum::<f64>() / power
    };
    let period = 44_100.0 / frequency;
    let best = (40..400).max_by(|a, b| at(*a).total_cmp(&at(*b))).expect("a lag range");
    // A whole-sample lag resolves A4 to about 17 cents.
    let cents = 1200.0 * (period / best as f64).log2();
    assert!(cents.abs() < 20.0, "period {best} samples, expected {period:.1} ({cents:.0} cents)");
    assert!(at(best) > 0.9, "periodic: {:.2}", at(best));
}
