//! Property tests of bugs the history fixed, over the organ's public API. Needs the instrument library in `library/`, as the
//! organ's other tests do.
use library::Library;
use organ::engine::keyboard::KeyState;
use organ::engine::setup::COMPASS;
use proptest::prelude::*;
use std::sync::OnceLock;

const LIBRARY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../library");

/// The first factory preset's keys at rest, read once.
fn fresh() -> &'static KeyState {
    static FRESH: OnceLock<KeyState> = OnceLock::new();
    FRESH.get_or_init(|| {
        let library = Library::open(LIBRARY).expect("library/ opens");
        let preset = library.organ_preset(&library.organ_presets()[0]).expect("the preset reads");
        KeyState::new(&preset, 48_000.0)
    })
}

#[derive(Debug, Clone, Copy)]
enum Play {
    Down { keyboard: usize, key: u32 },
    Up { keyboard: usize, key: u32 },
    Sustain(bool),
    Sostenuto(bool),
    Hold(bool),
    ReleaseAll,
    ReleaseKeyboard(usize),
}

const KEYBOARDS: usize = 3;
const KEYS: u32 = 4;

fn any_play() -> impl Strategy<Value = Play> {
    prop_oneof![
        4 => (0..KEYBOARDS, 0..KEYS).prop_map(|(keyboard, key)| Play::Down { keyboard, key }),
        4 => (0..KEYBOARDS, 0..KEYS).prop_map(|(keyboard, key)| Play::Up { keyboard, key }),
        1 => any::<bool>().prop_map(Play::Sustain),
        1 => any::<bool>().prop_map(Play::Sostenuto),
        1 => any::<bool>().prop_map(Play::Hold),
        1 => Just(Play::ReleaseAll),
        1 => (0usize..KEYBOARDS + 4).prop_map(Play::ReleaseKeyboard),
    ]
}

/// The key `key` of `keyboard`, a compass's low end up a fifth.
fn pitch(keyboard: usize, key: u32) -> u32 {
    COMPASS[keyboard].0 + 7 + 2 * key
}

fn play(keys: &mut KeyState, p: Play) {
    let pedal = |down| if down { 1.0 } else { 0.0 };
    match p {
        Play::Down { keyboard, key } => keys.note_on(keyboard, pitch(keyboard, key), 0),
        Play::Up { keyboard, key } => keys.note_off(keyboard, pitch(keyboard, key), 0),
        Play::Sustain(down) => keys.set_sustain(pedal(down)),
        Play::Sostenuto(down) => keys.set_sostenuto(pedal(down)),
        Play::Hold(on) => keys.set_hold(on),
        Play::ReleaseAll => keys.release_all(),
        Play::ReleaseKeyboard(keyboard) => keys.release_keyboard(keyboard, 0),
    }
}

fn on(keys: &KeyState, keyboard: usize) -> Vec<bool> {
    keys.sounding[keyboard].iter().map(|k| k.on).collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// 797778c: whatever was played, on any keyboards, once every key is up and the sustain, sostenuto and hold are off nothing sounds
    /// (the key latches have no stuck state), and only a key going down starts a sound.
    #[test]
    fn no_play_leaves_a_key_sounding_once_keys_and_latches_are_off(plays in proptest::collection::vec(any_play(), 0..40)) {
        let mut keys = fresh().clone();
        for &p in &plays {
            let before: Vec<Vec<bool>> = (0..KEYBOARDS).map(|k| on(&keys, k)).collect();
            play(&mut keys, p);
            if !matches!(p, Play::Down { .. }) {
                for (k, was) in before.iter().enumerate() {
                    let now = on(&keys, k);
                    prop_assert!(now.iter().zip(was).all(|(n, w)| !n || *w), "{p:?} started a sound on keyboard {k}");
                }
            }
        }
        for keyboard in 0..KEYBOARDS {
            for key in 0..KEYS {
                play(&mut keys, Play::Up { keyboard, key });
            }
        }
        for p in [Play::Sustain(false), Play::Sostenuto(false), Play::Hold(false)] {
            play(&mut keys, p);
        }
        for keyboard in 0..KEYBOARDS {
            prop_assert!(!on(&keys, keyboard).contains(&true), "keyboard {keyboard} left sounding after {plays:?}");
        }
    }

    /// 797778c: letting go of one keyboard silences it, latched keys included, and leaves every other keyboard as it was;
    /// a keyboard the organ lacks lets go of nothing.
    #[test]
    fn letting_go_of_a_keyboard_leaves_the_others(
        plays in proptest::collection::vec(any_play(), 0..30),
        keyboard in 0usize..KEYBOARDS + 4,
    ) {
        let mut keys = fresh().clone();
        for &p in &plays {
            play(&mut keys, p);
        }
        let before: Vec<Vec<bool>> = (0..KEYBOARDS).map(|k| on(&keys, k)).collect();
        keys.release_keyboard(keyboard, 0);
        for (k, was) in before.iter().enumerate() {
            let now = on(&keys, k);
            if k == keyboard {
                prop_assert!(!now.contains(&true), "keyboard {k} still sounds");
            } else {
                prop_assert_eq!(&now, was, "keyboard {} changed", k);
            }
        }
    }
}
