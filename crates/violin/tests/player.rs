//! The player: which notes start, slurred or detached, and what the
//! controllers become.

use violin::player::{Attack, Breath, Curve, PedalKeys, Player, Polyphony, Settings, Stroke};

/// Ticks in `ms` milliseconds.
fn ticks(ms: f64) -> usize {
    (ms * 44.1) as usize
}

/// Runs `n` ticks and returns the strokes of the notes that started.
fn run(player: &mut Player, n: usize) -> Vec<(u8, Stroke)> {
    (0..n).filter_map(|_| player.tick().start).map(|start| (start.note, start.stroke)).collect()
}

#[test]
fn an_overlapping_key_is_slurred_and_a_later_one_detached() {
    let mut player = Player::new(Settings::default());
    player.note_on(69, 80);
    assert_eq!(run(&mut player, ticks(200.0)), [(69, Stroke::Detached)]);
    player.note_on(71, 80);
    assert_eq!(run(&mut player, ticks(50.0)), [(71, Stroke::Slurred)]);
    player.note_off(69);
    player.note_off(71);
    assert!(!player.tick().key_held);
    run(&mut player, ticks(100.0));
    player.note_on(72, 80);
    assert_eq!(run(&mut player, 1), [(72, Stroke::Detached)]);
}

#[test]
fn a_key_within_18_ms_of_the_release_is_slurred() {
    let mut player = Player::new(Settings::default());
    player.note_on(69, 80);
    run(&mut player, ticks(100.0));
    player.note_off(69);
    run(&mut player, ticks(10.0));
    player.note_on(71, 80);
    assert_eq!(run(&mut player, 1), [(71, Stroke::Slurred)]);
    player.note_off(71);
    run(&mut player, ticks(30.0));
    player.note_on(72, 80);
    assert_eq!(run(&mut player, 1), [(72, Stroke::Detached)]);
}

#[test]
fn lifting_the_sounding_key_returns_to_the_key_still_held() {
    let mut player = Player::new(Settings::default());
    player.note_on(69, 80);
    run(&mut player, ticks(100.0));
    player.note_on(71, 80);
    run(&mut player, ticks(100.0));
    player.note_off(71);
    let frame = player.tick();
    let start = frame.start.expect("the held A starts again");
    assert_eq!((start.note, start.velocity, start.stroke), (69, 95.0, Stroke::Slurred));
    assert!(frame.key_held);
    player.note_off(69);
    assert!(!player.tick().key_held);
}

#[test]
fn notes_outside_the_range_are_not_played() {
    let mut player = Player::new(Settings::default());
    player.note_on(54, 80);
    player.note_on(102, 80);
    let frame = player.tick();
    assert!(frame.start.is_none() && !frame.key_held);
}

#[test]
fn expression_reaches_the_bow_on_the_next_48th_tick() {
    let mut player = Player::new(Settings::default());
    run(&mut player, 10);
    player.expression(80);
    let speeds: Vec<f32> = (10..49).map(|_| player.tick().speed).collect();
    assert!(speeds[..38].iter().all(|&speed| speed == 0.0), "{speeds:?}");
    assert!((speeds[38] - 74.803).abs() < 1e-3, "{}", speeds[38]);
}

#[test]
fn the_wheel_ramps_and_is_smoothed() {
    let mut player = Player::new(Settings::default());
    player.bend(1.0);
    let bends: Vec<f32> = (0..ticks(200.0)).map(|_| player.tick().bend).collect();
    assert!(bends.windows(2).all(|pair| pair[1] >= pair[0]), "the bend only rises");
    assert!(bends[ticks(12.0)] > 0.1 && bends[ticks(12.0)] < 0.6, "{}", bends[ticks(12.0)]);
    assert!((bends[bends.len() - 1] - 1.0).abs() < 1e-3);
}

#[test]
fn two_keys_inside_the_chord_window_start_together_as_a_double_stop() {
    let mut player = Player::new(Settings { polyphony: Polyphony::Double, ..Settings::default() });
    player.note_on(62, 80);
    assert!(player.tick().start.is_none(), "the first note waits for the window");
    for _ in 0..200 {
        player.tick();
    }
    player.note_on(69, 80);
    let starts: Vec<_> = (0..400).filter_map(|n| player.tick().start.map(|start| (n, start))).collect();
    let [(tick, start)] = starts[..] else { panic!("one start, got {starts:?}") };
    // 12 ms after the first key: tick 530 of the phrase.
    assert_eq!(201 + tick, 530);
    assert_eq!((start.note, start.stops, start.stroke), (69, (69, Some(62)), Stroke::Detached));
}

#[test]
fn auto_slurs_a_late_second_key_and_pairs_an_early_one() {
    let mut player = Player::new(Settings { polyphony: Polyphony::Auto, ..Settings::default() });
    player.note_on(62, 80);
    run(&mut player, ticks(100.0));
    player.note_on(69, 80);
    let start = player.tick().start.expect("the second key starts at once");
    assert_eq!((start.stops, start.stroke), ((69, None), Stroke::Slurred));
}

#[test]
fn the_pedal_holds_the_bow_on_after_the_key_until_it_is_up() {
    let mut player = Player::new(Settings::default());
    player.note_on(69, 80);
    run(&mut player, ticks(50.0));
    player.sustain(true);
    run(&mut player, ticks(50.0));
    player.note_off(69);
    let frame = player.tick();
    assert!(!frame.key_held && frame.latched && frame.bow_stays);
    player.sustain(false);
    let frame = player.tick();
    assert!(!frame.latched && !frame.bow_stays);
    // A pedal pressed after the release holds nothing.
    player.sustain(true);
    assert!(!player.tick().latched);
}

#[test]
fn with_a_breath_controller_the_expression_starts_and_stops_the_bow() {
    // The reference's expression never falls under 3 of 127, where a breath does
    // not end; this one reaches 0.
    let expression = Curve { low: 0.0, ..Curve::EXPRESSION };
    let mut player = Player::new(Settings { breath: Some(Breath::default()), expression, ..Settings::default() });
    // A key alone chooses the note; the bow waits for the breath.
    player.note_on(69, 80);
    assert!(run(&mut player, ticks(100.0)).len() == 1 && !player.tick().key_held);

    // The breath comes: the bow starts 20 ms on, and the note's attack is
    // twice the expression (52.8 at controller value 64).
    player.expression(64);
    let frames: Vec<_> = (0..ticks(30.0)).map(|_| player.tick()).collect();
    let at = frames.iter().position(|frame| frame.key_held).expect("the breath starts the bow");
    assert!((ticks(19.0)..ticks(23.0)).contains(&at), "started after {at} ticks");
    let start = frames[at].start.expect("the note starts with the bow");
    let attack = start.attack(Attack::Soft, frames[at].speed);
    assert!((attack - 2.0 * frames[at].speed).abs() < 0.01 && attack > 100.0, "attack {attack}");

    // The breath ends with the key still down: the bow stops, and the
    // next breath starts the note again.
    player.expression(0);
    run(&mut player, ticks(5.0));
    assert!(!player.tick().key_held);
    player.expression(90);
    assert_eq!(run(&mut player, ticks(30.0)), [(69, Stroke::Detached)]);
    assert!(player.tick().key_held);

    // A key slurred to while the breath lasts takes its velocity as its
    // attack.
    player.note_on(72, 60);
    let frame = player.tick();
    let start = frame.start.expect("the slurred note starts at once");
    assert_eq!((start.stroke, start.attack(Attack::Soft, frame.speed)), (Stroke::Slurred, 60.0));
}

#[test]
fn only_its_own_channels_keys_are_heard() {
    let player = Player::new(Settings { channel: Some(3), ..Settings::default() });
    assert!(player.hears(3) && !player.hears(1));
    assert!(Player::new(Settings::default()).hears(9));
}

#[test]
fn the_hand_turns_the_bow_over_and_back() {
    let mut player = Player::new(Settings::default());
    assert_eq!(player.tick().turn, 1.0);
    player.turn_bow(true);
    let over = player.tick().turn;
    assert!((-1.04..=-0.9).contains(&over), "turned over to {over}");
    player.turn_bow(false);
    assert_eq!(player.tick().turn, 1.0);
}

#[test]
fn the_hand_changes_the_bow_on_a_held_note_only() {
    let mut player = Player::new(Settings::default());
    player.change_bow(100);
    assert!(player.tick().start.is_none(), "no note, no new bow");
    player.expression(90);
    player.note_on(69, 80);
    run(&mut player, ticks(100.0));
    player.change_bow(100);
    let starts = run(&mut player, ticks(10.0));
    assert_eq!(starts, [(69, Stroke::Detached)]);
}

#[test]
fn under_the_pedal_keys_can_turn_the_bow() {
    let mut player = Player::new(Settings { pedal_keys: PedalKeys::Tremolo, ..Settings::default() });
    player.expression(90);
    player.note_on(69, 80);
    player.note_off(69);
    assert_eq!(player.tick().turn, 1.0, "without the pedal a key up leaves the bow");
    player.sustain(true);
    player.note_on(71, 80);
    player.note_off(71);
    assert!(player.tick().turn < -0.9);
    player.note_on(69, 80);
    assert_eq!(player.tick().turn, 1.0);
}

#[test]
fn a_marked_note_takes_a_new_bow_where_it_would_be_slurred() {
    let mut player = Player::new(Settings::default());
    player.note_on(69, 80);
    run(&mut player, ticks(100.0));
    player.bow_each_note(true);
    player.note_on(71, 80);
    assert_eq!(run(&mut player, ticks(10.0)), [(71, Stroke::Restopped)]);
    player.bow_each_note(false);
    player.note_on(72, 80);
    assert_eq!(run(&mut player, ticks(10.0)), [(72, Stroke::Slurred)]);
}

#[test]
fn panic_lets_every_key_go_and_rests_the_controllers() {
    let mut player = Player::new(Settings::default());
    player.expression(120);
    player.vibrato(100);
    player.bend(0.8);
    player.sustain(true);
    player.note_on(69, 80);
    run(&mut player, ticks(200.0));
    player.panic();
    let frames: Vec<_> = (0..ticks(300.0)).map(|_| player.tick()).collect();
    let last = frames.last().expect("frames");
    assert!(!last.key_held && !last.latched && !last.bow_stays);
    assert!(last.vibrato <= 0.01, "the vibrato is at {}", last.vibrato);
    assert!(last.bend.abs() < 1e-3, "the wheel is at {}", last.bend);
    let middle = 127.0 * Curve::EXPRESSION.level_at(63.5) as f32;
    assert!((last.speed - middle).abs() < 0.01, "the expression is at {}", last.speed);
}

#[test]
fn a_fine_breath_reads_the_expression_lowered() {
    let breath = Breath { fine: Some(1.0), ..Breath::default() };
    let mut fine = Player::new(Settings { breath: Some(breath), ..Settings::default() });
    let mut plain = Player::new(Settings::default());
    fine.expression_fine(64, 0);
    plain.expression_fine(64, 0);
    let level = |player: &mut Player| (0..ticks(50.0)).map(|_| player.tick().speed).last().expect("ticks");
    // Lowered by (0.031 − 0.009)·127 = 2.794 before the curve.
    let expected = 127.0 * Curve::EXPRESSION.level_at(64.0 - 2.794) as f32;
    assert!((level(&mut fine) - expected).abs() < 0.01);
    assert!((level(&mut plain) - 127.0 * Curve::EXPRESSION.level(64) as f32).abs() < 0.01);
}
