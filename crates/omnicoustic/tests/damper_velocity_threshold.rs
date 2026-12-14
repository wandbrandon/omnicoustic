//! Opt-in check of the Damper Velocity Threshold against the 9.2.5 trial's
//! renders (2026-10-30), on the instrument library.
//! Under the full sustain pedal, C4 and E4 are struck at velocity 100 and
//! released; at 1.5 s C4 is pressed again at velocity 20. With the threshold
//! on at 0.6 the soft press damps C4 instead of striking it: the trial's
//! level over 1.75–2.0 s falls from −35.0 to −40.7 dB, and with the
//! threshold off nothing changes.
use omnicoustic::library::Library;
use omnicoustic::{Audio, Score};

fn level_db(a: &Audio, from: f64, to: f64) -> f64 {
    let (s, e) = ((from * a.sample_rate as f64) as usize, (to * a.sample_rate as f64) as usize);
    let sum: f64 = a.left[s..e].iter().chain(&a.right[s..e]).map(|x| (*x as f64).powi(2)).sum();
    10.0 * (sum / (2 * (e - s)) as f64).log10()
}

#[test]
#[ignore = "renders the Steinway D three times"]
fn soft_press_under_the_pedal_damps_the_key() {
    let inst = Library::open_default().unwrap().find("NY Steinway D Classical").unwrap();
    let score = Score::new(120.0)
        .pedal_at(0.0, 3.5)
        .note_at(0.1, 0.4, 60, 100)
        .unwrap()
        .note_at(0.1, 0.4, 64, 100)
        .unwrap()
        .note_at(1.5, 0.2, 60, 20)
        .unwrap()
        .tail(1.0);
    let base = inst.preset("NY Steinway D Classical").unwrap();
    assert_eq!(base.dampers.velocity_threshold, None, "factory presets leave it off");
    let render = |p: &omnicoustic::Preset| inst.player(p, 48_000).unwrap().render(&score);
    let plain = render(&base);

    let mut on = base.clone();
    on.dampers.velocity_threshold = Some(0.6);
    let damped = render(&on);
    // The same by the parameter, as a knob sets it.
    assert_eq!(base.parameter("damper_velocity_threshold").unwrap().value, 0.0, "off reads as 0");
    let mut knob = base.clone();
    knob.set("damper_velocity_threshold", 0.6).unwrap();
    assert_eq!(render(&knob).left, damped.left);
    // Before the engine block that holds the soft press the renders are the same.
    let before = (1.5 * 48_000.0) as usize / 256 * 256;
    assert_eq!(plain.left[..before], damped.left[..before]);
    let drop = level_db(&plain, 1.75, 2.0) - level_db(&damped, 1.75, 2.0);
    assert!((4.7..6.7).contains(&drop), "the soft press damps C4 by {drop:.1} dB (trial 5.7)");

    // Switched off again it changes nothing.
    let mut off = on.clone();
    off.dampers.velocity_threshold = None;
    assert_eq!(render(&off).left, plain.left);
}
