//! The key latches (sustain, sostenuto, hold) over every short sequence of
//! plays. Needs the instrument library in `library/`.
use library::Library;
use organ::engine::keyboard::KeyState;
use organ::engine::setup::COMPASS;

const LIBRARY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../library");

#[derive(Debug, Clone, Copy)]
enum Play {
    KeyDown,
    KeyUp,
    Sustain(bool),
    Sostenuto(bool),
    Hold(bool),
    ReleaseAll,
}

const PLAYS: [Play; 9] = [
    Play::KeyDown,
    Play::KeyUp,
    Play::Sustain(true),
    Play::Sustain(false),
    Play::Sostenuto(true),
    Play::Sostenuto(false),
    Play::Hold(true),
    Play::Hold(false),
    Play::ReleaseAll,
];

fn play(keys: &mut KeyState, key: u32, p: Play) {
    let pedal = |down| if down { 1.0 } else { 0.0 };
    match p {
        Play::KeyDown => keys.note_on(0, key, 0),
        Play::KeyUp => keys.note_off(0, key, 0),
        Play::Sustain(down) => keys.set_sustain(pedal(down)),
        Play::Sostenuto(down) => keys.set_sostenuto(pedal(down)),
        Play::Hold(on) => keys.set_hold(on),
        Play::ReleaseAll => keys.release_all(),
    }
}

fn sounds(keys: &KeyState) -> bool {
    keys.sounding.iter().flatten().any(|k| k.on)
}

#[test]
fn no_play_leaves_a_key_sounding_once_key_and_latches_are_off() {
    let library = Library::open(LIBRARY).expect("library/ opens");
    let entry = &library.organ_presets()[0];
    let preset = library.organ_preset(entry).expect("the preset reads");
    let fresh = KeyState::new(&preset, 48_000.0);
    let key = COMPASS[0].0 + 12;
    const DEPTH: u32 = 5;
    for code in 0..PLAYS.len().pow(DEPTH) {
        let sequence: Vec<Play> = (0..DEPTH).map(|i| PLAYS[code / PLAYS.len().pow(i) % PLAYS.len()]).collect();
        let mut keys = fresh.clone();
        for &p in &sequence {
            let before = sounds(&keys);
            play(&mut keys, key, p);
            // Only a key going down starts a sound.
            assert!(before || !sounds(&keys) || matches!(p, Play::KeyDown), "{sequence:?}: {p:?} started a sound");
        }
        for p in [Play::KeyUp, Play::Sustain(false), Play::Sostenuto(false), Play::Hold(false)] {
            play(&mut keys, key, p);
        }
        assert!(!sounds(&keys), "{sequence:?} left a key sounding");
    }
}

/// Letting go of one keyboard leaves the others' keys sounding, and a key
/// latched on it by the sustain goes too.
#[test]
fn letting_go_of_a_keyboard_leaves_the_others() {
    let library = Library::open(LIBRARY).expect("library/ opens");
    let preset = library.organ_preset(&library.organ_presets()[0]).expect("the preset reads");
    let mut keys = KeyState::new(&preset, 48_000.0);
    let on = |keys: &KeyState, keyboard: usize| keys.sounding[keyboard].iter().any(|k| k.on);
    for keyboard in [1, 2] {
        keys.note_on(keyboard, COMPASS[keyboard].0 + 12, 0);
    }
    keys.set_sustain(1.0);
    keys.release_keyboard(1, 0);
    assert!(!on(&keys, 1) && on(&keys, 2), "the first manual is silent, the second sounds on");
    keys.release_keyboard(7, 0);
    assert!(on(&keys, 2), "a keyboard the organ lacks lets go of nothing");
}
