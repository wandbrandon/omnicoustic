//! The whole violin played from the keys.

use violin::instrument::{Settings, Violin};

/// The root mean square of `x`.
fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

#[test]
fn a_bowed_note_sounds_while_held_and_rings_out_after() {
    let mut violin = Violin::new(Settings::default(), 1);
    violin.player().expression(80);
    let (mut bridge, mut left, mut right) = (Vec::new(), Vec::new(), Vec::new());
    for tick in 0..4 * 44_100 {
        match tick {
            4410 => violin.player().note_on(69, 80),
            66_150 => violin.player().note_off(69),
            _ => {}
        }
        let [l, r] = violin.tick();
        left.push(l);
        right.push(r);
        bridge.push(violin.fed().bridge[violin::STEPS - 1]);
    }
    assert_eq!(rms(&bridge[..4410]), 0.0, "silent before the key");
    let held = rms(&bridge[44_100..66_150]);
    assert!(held > 0.5, "the held note's level: {held}");
    let ringing = rms(&bridge[66_150 + 2205..66_150 + 4410]);
    assert!(ringing > 0.001 && ringing < 0.5 * held, "50 ms after the release: {ringing} of {held}");
    assert!(!violin.sounding(), "the string has rung out 2.5 s after the release");

    // The output: nothing before the key, both sides alike in level but
    // not the same signal, and well under full scale.
    assert_eq!(rms(&left[..4410]), 0.0, "silent before the key");
    let (l, r) = (rms(&left[44_100..66_150]), rms(&right[44_100..66_150]));
    assert!(l > 0.01 && l < 0.3, "the held note's output level: {l}");
    assert!((l / r).log2().abs() < 0.3, "left {l}, right {r}");
    assert_ne!(left[44_100..66_150], right[44_100..66_150]);
}
