//! The key switches on the instrument: which settings they change, and
//! when.

use violin::chain::Mute;
use violin::controller::{Lift, Pace, Speed, Trembling};
use violin::instrument::{Lines, Settings, Violin};
use violin::keys::{self, BowKey, Page};
use violin::pluck::{Kind, Play};

/// A violin whose key switches start at key 36.
fn violin(keys: keys::Settings) -> Violin {
    Violin::new(Settings { keys: keys::Settings { lowest: Some(36), ..keys }, ..Settings::default() }, 1)
}

#[test]
fn a_setting_for_the_next_note_waits_for_it() {
    let mut violin = violin(keys::Settings::default());
    violin.key_down(1, 36, 100);
    violin.key_up(1, 36);
    violin.key_down(1, 46, 100);
    assert_eq!(violin.settings().play, Play::Bow, "no note yet");
    assert_eq!(violin.settings().chain.mute, Mute::Off);
    // The last press of a key wins.
    violin.key_down(1, 36, 127);
    violin.key_down(1, 69, 80);
    assert_eq!(violin.settings().play, Play::Plucked(Kind::ColLegno));
    assert_eq!(violin.settings().chain.mute, Mute::On);
}

#[test]
fn a_held_key_holds_its_setting() {
    let mut violin = violin(keys::Settings::default());
    violin.key_down(1, 40, 100);
    assert_eq!(violin.settings().controller.lift, Lift::OnString);
    violin.key_up(1, 40);
    assert_eq!(violin.settings().controller.lift, Lift::Lifted);
    // The tremolo's key: slow under velocity 64, fast from it.
    violin.key_down(1, 44, 63);
    assert_eq!(violin.settings().tremolo.speed, Some(Speed::Slow));
    violin.key_up(1, 44);
    violin.key_down(1, 44, 64);
    assert_eq!(violin.settings().tremolo.speed, Some(Speed::Fast));
    violin.key_up(1, 44);
    assert_eq!(violin.settings().tremolo.speed, None);
    // Harmonic 2 or 3.
    violin.key_down(1, 42, 100);
    assert_eq!(violin.settings().touch.map(|touch| touch.node), Some(1.0 / 3.0));
    violin.key_up(1, 42);
    assert_eq!(violin.settings().touch, None);
}

#[test]
fn the_page_key_brings_the_second_page_up_while_it_is_down() {
    let mut violin = violin(keys::Settings::default());
    violin.key_down(1, 47, 100);
    violin.key_down(1, 38, 100);
    violin.key_up(1, 47);
    violin.key_down(1, 38, 127);
    violin.key_down(1, 69, 80);
    assert_eq!(violin.settings().lines, Lines::Double, "the third key of the second page");
    assert_eq!(violin.settings().controller.gesture, violin::controller::Gesture::Bowing, "and of the first");
    // The second page by setting.
    let mut violin = self::violin(keys::Settings { page: Page::Second, ..keys::Settings::default() });
    violin.key_down(1, 46, 100);
    violin.key_down(1, 69, 80);
    assert_eq!(violin.settings().pair, 2);
}

#[test]
fn the_micro_tuning_keys_switch_the_pitch_classes() {
    let keys = keys::Settings { lowest: Some(36), micro: true, ..keys::Settings::default() };
    let mut violin = Violin::new(Settings { keys, ..Settings::default() }, 1);
    violin.key_down(1, 45, 100);
    assert!(violin.settings().notes.micro.on[9], "A is tuned");
    violin.key_up(1, 45);
    violin.key_down(1, 45, 20);
    assert!(!violin.settings().notes.micro.on[9], "and not");
    // Switched off and on again, the keys start from twelve switches off;
    // not the first time they are switched on.
    let mut tuned = Settings { keys, ..Settings::default() };
    tuned.notes.micro.on[2] = true;
    let off = Settings { keys: keys::Settings { micro: false, ..keys }, ..tuned };
    let mut violin = Violin::new(off, 1);
    violin.set_settings(tuned);
    assert!(violin.settings().notes.micro.on[2]);
    violin.set_settings(off);
    violin.set_settings(tuned);
    assert!(!violin.settings().notes.micro.on[2]);
}

#[test]
fn the_bow_key_marks_the_next_notes_for_a_new_bow() {
    let mut violin = violin(keys::Settings { bow: BowKey::NextNote, ..keys::Settings::default() });
    violin.player().expression(90);
    violin.key_down(1, 69, 80);
    for _ in 0..4410 {
        violin.tick();
    }
    assert!(violin.sounding());
    // The switch itself is no note.
    violin.key_down(1, 37, 100);
    violin.key_up(1, 69);
    assert!(!violin.player().tick().key_held);
}

#[test]
fn the_tremolo_keeps_the_beat_or_its_own_speed() {
    let strokes =
        |speed, pace| Trembling { speed: Some(speed), pace, ..Trembling::default() }.tremolo().map(|t| 2.0 * t.rate);
    // By the beat at 120 a minute, at least 8 strokes a second: 4 strokes
    // a beat, 6 when fast; in Hz 8 and 12.
    assert_eq!(strokes(Speed::Slow, Pace::Beat), Some(8.0));
    assert_eq!(strokes(Speed::Fast, Pace::Beat), Some(12.0));
    assert_eq!(strokes(Speed::Slow, Pace::Hz), Some(8.0));
    assert_eq!(strokes(Speed::Fast, Pace::Hz), Some(12.0));
    assert_eq!(Trembling::default().tremolo(), None);
}
