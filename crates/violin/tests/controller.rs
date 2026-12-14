//! The bow controller against values read from the reference while it held an A4 on
//! the D string at expression 80.

use violin::controller::{Controller, Input, NoteStart, STRINGS, Settings, StringState, Tremolo};
use violin::player::Stroke;

/// The speed input at expression 0 and at expression 80.
const REST: f32 = 3.048;
const HELD: f32 = 74.803;

fn input(speed: f32, settled_cycles: u32) -> Input {
    let mut strings = [StringState::default(); STRINGS];
    strings[1] =
        StringState { gate: 1.0, settled_cycles, frequency: 446.70, period: 0.002_238_63, ratio: 0.6633, glide: 0.0 };
    Input { speed, key_held: true, bow_stays: false, turn: 1.0, bow_position: 0.11, held_position: 0.084_447, strings }
}

fn started() -> Controller {
    let mut controller = Controller::new(Settings::default(), 1);
    for _ in 0..4410 {
        controller.rest(REST);
    }
    controller.note_start(NoteStart { note: 69, attack: 50.92, stroke: Stroke::Detached }, REST);
    controller
}

#[test]
fn steady_note_holds_the_recorded_values() {
    let mut controller = started();
    for n in 0..66_150 {
        // The expression rises over 0.1 s; the bow settles soon after.
        let rise = (n as f32 / 4410.0).min(1.0);
        controller.tick(&input(REST + (HELD - REST) * rise, if n < 3000 { 0 } else { 5 }));
    }
    let close = |ours: f32, theirs: f32| (ours - theirs).abs() < 2e-4 * theirs.abs();
    let drive = controller.strings()[1];
    assert!(close(controller.speed(), 72.957_75), "speed {}", controller.speed());
    assert!(close(controller.velocity().abs(), 27.169_056), "velocity {}", controller.velocity());
    assert!(close(drive.velocity.abs(), 0.652_052), "string velocity {}", drive.velocity);
    assert!(close(drive.force, 0.672_279), "force {}", drive.force);
    assert!(close(drive.friction, 0.584_999), "friction {}", drive.friction);
    assert!(close(drive.stick(), 0.463_612), "stick {}", drive.stick());
    assert!(close(controller.bow_position() as f32, 0.101_565), "bow position {}", controller.bow_position());
    assert_eq!(drive.contact, 1.0);
    assert!(controller.is_moving());
}

#[test]
fn each_detached_note_changes_bow() {
    let mut controller = started();
    let mut signs = Vec::new();
    for note in 0..3 {
        if note > 0 {
            controller.note_start(NoteStart { note: 69, attack: 50.92, stroke: Stroke::Detached }, HELD);
        }
        for _ in 0..22_050 {
            controller.tick(&input(HELD, 5));
        }
        signs.push(controller.velocity().signum());
    }
    assert_eq!(signs[0], -signs[1]);
    assert_eq!(signs[1], -signs[2]);
}

#[test]
fn a_short_slur_keeps_the_bow() {
    let mut controller = started();
    for _ in 0..22_050 {
        controller.tick(&input(HELD, 5));
    }
    let before = controller.velocity().signum();
    controller.note_start(NoteStart { note: 71, attack: 50.92, stroke: Stroke::Slurred }, HELD);
    for _ in 0..22_050 {
        controller.tick(&input(HELD, 5));
    }
    assert_eq!(controller.velocity().signum(), before);
}

#[test]
fn a_detached_note_starts_the_tremolo_with_a_whole_stroke() {
    // Four strokes a second: a stroke is 250 ms, comes up to 12 ms late
    // and takes some 30 ms to turn the bow. Wherever the wave stood, a new
    // note's first stroke is whole.
    let tremolo = Tremolo { rate: 2.0, group: 4, accent: false };
    let mut controller = Controller::new(Settings { tremolo: Some(tremolo), ..Settings::default() }, 1);
    for wait in [3000, 4410, 7000, 9000] {
        for _ in 0..wait {
            controller.tick(&input(HELD, 5));
        }
        controller.note_start(NoteStart { note: 69, attack: 50.92, stroke: Stroke::Detached }, HELD);
        let signs: Vec<bool> = (0..15_000)
            .map(|_| {
                controller.tick(&input(HELD, 5));
                controller.velocity() > 0.0
            })
            .collect();
        // After the stroke before has died away, the bow keeps one
        // direction until the first stroke is over.
        let first = signs[2205];
        let turn = signs[2205..].iter().position(|&sign| sign != first).expect("the bow turns") + 2205;
        assert!((12_000..13_200).contains(&turn), "after {wait} ticks the first stroke ends at tick {turn}");
    }
}
