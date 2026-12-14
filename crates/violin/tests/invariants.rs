//! Implicit invariants of the violin: what its controllers, key switches and
//! settings assume of MIDI input, of a preset's parameters at the ends of
//! their declared ranges, and of the player's note and channel bookkeeping.
use library::{Library, ModelKind};
use proptest::prelude::*;
use violin::instrument::{Lines, Profile, Settings, Violin};
use violin::keys::{self, Page};
use violin::pluck::{Kind, Play};
use violin::preset::{Model, Preset};

fn library() -> Library {
    Library::open(concat!(env!("CARGO_MANIFEST_DIR"), "/../../library")).expect("library/ opens")
}

fn model_and_presets() -> (Model, Vec<Preset>) {
    let library = library();
    let entry = &library.violins()[0];
    let model: Model =
        library.model(entry, ModelKind::Violin, |m: &Model| &m.identity).expect("the violin model reads");
    let presets = library
        .violin_presets()
        .iter()
        .map(|p| library.preset_of(p, ModelKind::Violin, |p: &Preset| &p.identity.name).expect("a violin preset reads"))
        .collect();
    (model, presets)
}

/// One step of a played script.
#[derive(Debug, Clone)]
enum Act {
    Down { channel: u8, key: u8, velocity: u8 },
    Up { channel: u8, key: u8 },
    Bend { channel: u8, value: f32 },
    Expression(u8),
    Fine(u8, u8),
    Vibrato(u8),
    Sustain(bool),
    Panic,
    ReleaseAll,
    Run(usize),
}

fn apply(violin: &mut Violin, act: &Act, out: &mut Vec<[f32; 2]>) {
    match *act {
        Act::Down { channel, key, velocity } => violin.key_down(channel, key, velocity),
        Act::Up { channel, key } => violin.key_up(channel, key),
        Act::Bend { channel, value } => violin.bend(channel, value),
        Act::Expression(v) => violin.player().expression(v),
        Act::Fine(c, f) => violin.player().expression_fine(c, f),
        Act::Vibrato(v) => violin.player().vibrato(v),
        Act::Sustain(down) => violin.player().sustain(down),
        Act::Panic => violin.panic(),
        Act::ReleaseAll => violin.player().release_all(),
        Act::Run(n) => out.extend((0..n).map(|_| violin.tick())),
    }
}

fn acts() -> impl Strategy<Value = Act> {
    prop_oneof![
        6 => (0u8..=17, 0u8..=127, 0u8..=127).prop_map(|(channel, key, velocity)| Act::Down { channel, key, velocity }),
        5 => (0u8..=17, 0u8..=127).prop_map(|(channel, key)| Act::Up { channel, key }),
        2 => (0u8..=17, prop_oneof![Just(-1.0f32), Just(0.0), Just(1.0), Just(0.37), Just(-7.0), Just(7.0)])
            .prop_map(|(channel, value)| Act::Bend { channel, value }),
        2 => any::<u8>().prop_map(Act::Expression),
        1 => (any::<u8>(), any::<u8>()).prop_map(|(c, f)| Act::Fine(c, f)),
        1 => any::<u8>().prop_map(Act::Vibrato),
        1 => any::<bool>().prop_map(Act::Sustain),
        1 => Just(Act::Panic),
        1 => Just(Act::ReleaseAll),
        8 => (1usize..1500).prop_map(Act::Run),
    ]
}

// INVARIANT: any MIDI play (channels 0..=17 where 1..16 are valid; keys and
// velocities 0..=127; wheels outside -1..1; expression 0..=255 where
// 0..=127 is valid) on the violin in every profile / polyphony / way of
// playing / key-switch configuration neither panics nor yields a non-finite
// or runaway sample. Relied on at: instrument.rs:388 (`bend`, wheel index
// `channel - 1` guarded by `checked_sub` and `get_mut`), :405-411
// (`turn_to`: `wheels[clamp(channel, 1, 16) - 1]`), :416-435 (`down`
// holds at most KEYS_DOWN = 32), keys.rs:135-152 (`place`: `key - lowest`
// checked, `place < 12`), player.rs:487 (`note_on`'s note/range checks).
// Property over 60 random plays x 8 configurations (raise PROPTEST_CASES for more). PROPERTY-CHECKED.
fn configuration(pick: usize) -> Settings {
    let mut s = Settings::default();
    match pick % 8 {
        0 => {}
        1 => s.profile = Profile::Mpe,
        2 => s.lines = Lines::Double,
        3 => {
            s.lines = Lines::Hold;
            s.pair = 2;
        }
        4 => s.lines = Lines::Auto,
        5 => s.play = Play::Plucked(Kind::Pizzicato),
        6 => s.play = Play::Plucked(Kind::ColLegno),
        _ => {
            // Key switches on, the twelve keys under the range.
            s.keys.lowest = Some(36);
            s.keys.channel = None;
            s.profile = Profile::Mpe;
        }
    }
    s
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(60))]
    #[test]
    fn any_midi_play_stays_finite_and_bounded(plan in prop::collection::vec(acts(), 1..60), pick in 0usize..8, seed in any::<u32>()) {
        let mut violin = Violin::new(configuration(pick), seed);
        let mut out = Vec::new();
        for act in &plan {
            apply(&mut violin, act, &mut out);
        }
        // Let everything ring for a moment, too.
        out.extend((0..2000).map(|_| violin.tick()));
        for frame in &out {
            prop_assert!(frame[0].is_finite() && frame[1].is_finite(), "non-finite sample");
            prop_assert!(frame[0].abs() < 1e3 && frame[1].abs() < 1e3, "runaway sample {frame:?}");
        }
    }
}

// INVARIANT: the key-switch velocity remap keeps `u = x + (y - x)*r` in
// [0, 1] for r in [0, 1], x = v/127 (v in 0..=127) and y = (1 + 126x^2)/127,
// so `round(2u)` indexes the three-choice arrays of `Settings::key`
// (keys.rs:150-186) in range. Argument: x and y both lie in [0, 1] and u is
// their convex combination for r in [0, 1]. Exhaustive over the 128
// velocities x 12 places x both pages x r in {0, 1/64, ..., 1} (65 values);
// the parameter table declares r in 0..1 (preset.rs:663). PROVED.
#[test]
fn key_switch_velocity_choices_are_in_range_for_every_declared_remap() {
    for step in 0..=64 {
        let mut s = keys::Settings::default();
        s.remap = step as f32 / 64.0;
        for velocity in 0..=127u8 {
            let u = s.remapped(velocity);
            assert!((0.0..=1.0).contains(&u), "r {} v {velocity}: u {u}", s.remap);
            for page in [Page::First, Page::Second] {
                for place in 0..12 {
                    let _ = s.key(place, velocity, page);
                }
            }
        }
    }
}

// INVARIANT broken: a remap outside 0..1 (a hand-written preset, `remap: -5`)
// makes u leave [0, 1] and `round(2u)` reach 4: the three-element arrays
// panic (keys.rs:152-169). The parameter setter rejects it; a RON file
// does not (the library only checks finiteness). Who controls it: preset
// file. COUNTEREXAMPLE.
#[test]
#[ignore = "counterexample: keys.remap = -5 with velocity 77 indexes a 3-element array with 4 (a preset file is not range-checked)"]
fn key_switch_remap_outside_its_range_does_not_panic() {
    let mut s = keys::Settings::default();
    s.remap = -5.0;
    for velocity in 0..=127u8 {
        for place in 0..12 {
            let _ = s.key(place, velocity, Page::First);
        }
    }
}

// INVARIANT: `Settings::pair` (a held pair of strings) is 0, 1 or 2 (the
// preset's choice [G+D, D+A, A+E], preset.rs:360; instrument.rs:173 hands
// it to `Polyphony::Hold`, where player.rs:714 turns it into
// `Fingers::Pair(string)`, and the hand then uses strings `string` and
// `string + 1`). A preset file can carry any usize, so the invariant that
// matters is that a value past 2 does not index past the four strings.
// Exhaustive over pair in 0..=8 (and 1000, usize::MAX / 2) with two
// held notes in every pair-playing way. No panic was found: the hand clamps.
// PROPERTY-CHECKED.
#[test]
fn a_held_pair_of_any_value_plays() {
    for pair in (0..=8usize).chain([1000, usize::MAX / 2]) {
        for lines in [Lines::Hold, Lines::Double, Lines::Auto] {
            let mut s = Settings::default();
            s.lines = lines;
            s.pair = pair;
            let mut v = Violin::new(s, 7);
            v.key_down(1, 60, 90);
            v.key_down(1, 69, 90);
            let out: Vec<[f32; 2]> = (0..4000).map(|_| v.tick()).collect();
            assert!(out.iter().all(|f| f[0].is_finite() && f[1].is_finite()), "pair {pair} {lines:?}");
        }
    }
}

// INVARIANT: every scalar parameter of every factory violin preset, set to
// the end of its declared range (and the other end), gives a violin that
// plays a held note, a slur, a wide leap and the extremes of the range
// without panicking and with finite output. This is "parameter ranges vs
// what consumers assume": `Preset::set` accepts exactly the declared range
// (library/parameters/table.rs:134), the engine divides by, takes logs of
// and indexes with those numbers (notes.rs, controller.rs, string.rs,
// body.rs, room.rs). Exhaustive over the 115 parameters x 2 ends x the
// 12 shipped presets' defaults for everything else (one preset in the
// quick run: the first; all 12 with `--ignored`). PROPERTY-CHECKED.
fn play_a_phrase(settings: Settings, seed: u32) -> Result<f32, String> {
    let mut v = Violin::new(settings, seed);
    v.player().expression(100);
    let mut peak = 0f32;
    let mut run = |v: &mut Violin, n: usize| -> Result<(), String> {
        for t in 0..n {
            let f = v.tick();
            if !(f[0].is_finite() && f[1].is_finite()) {
                return Err(format!("non-finite output {f:?} at tick {t}"));
            }
            peak = peak.max(f[0].abs()).max(f[1].abs());
        }
        Ok(())
    };
    v.key_down(1, 69, 90);
    run(&mut v, 6000)?;
    v.key_down(1, 71, 70);
    run(&mut v, 4000)?;
    v.key_up(1, 69);
    v.key_down(1, 100, 127);
    v.bend(1, 1.0);
    run(&mut v, 4000)?;
    v.key_up(1, 71);
    v.key_up(1, 100);
    v.key_down(1, 55, 1);
    v.bend(1, -1.0);
    run(&mut v, 4000)?;
    v.key_up(1, 55);
    run(&mut v, 6000)?;
    Ok(peak)
}

fn sweep(preset: &Preset, model: &Model) -> Vec<String> {
    let mut findings = Vec::new();
    for p in preset.parameters() {
        if !(p.min.is_finite() && p.max.is_finite()) {
            continue;
        }
        for value in [p.min, p.max, 0.5 * (p.min + p.max)] {
            let mut edited = preset.clone();
            if edited.set(p.identifier, value).is_err() {
                continue;
            }
            let settings = edited.settings(model);
            let result = std::panic::catch_unwind(|| play_a_phrase(settings, 3));
            match result {
                Err(_) => findings.push(format!("{} = {value}: panic", p.identifier)),
                Ok(Err(e)) => findings.push(format!("{} = {value}: {e}", p.identifier)),
                Ok(Ok(peak)) if peak > 100.0 => findings.push(format!("{} = {value}: peak {peak}", p.identifier)),
                Ok(Ok(_)) => {}
            }
        }
    }
    findings
}

#[test]
fn the_ends_of_every_declared_parameter_range_play() {
    let (model, presets) = model_and_presets();
    let findings = sweep(&presets[0], &model);
    assert!(findings.is_empty(), "{} findings:\n{}", findings.len(), findings.join("\n"));
}

#[test]
#[ignore = "slow: the same sweep over all 12 violin presets"]
fn the_ends_of_every_declared_parameter_range_play_in_every_preset() {
    let (model, presets) = model_and_presets();
    let mut findings = Vec::new();
    for preset in &presets {
        findings.extend(sweep(preset, &model).into_iter().map(|f| format!("{}: {f}", preset.identity.name)));
    }
    assert!(findings.is_empty(), "{} findings:\n{}", findings.len(), findings.join("\n"));
}

// INVARIANT: `Violin::key_down` remembers at most KEYS_DOWN = 32 held keys
// (instrument.rs:423 `if self.down.len() < KEYS_DOWN`): key 33 and on are
// played but not tracked, so releasing them afterwards neither finds them
// in `down` nor panics, and the player's own stack still ends empty. 60
// distinct keys down, all up, ring out: silent. PROPERTY-CHECKED.
#[test]
fn more_keys_than_the_key_list_holds_still_end_silent() {
    for profile in [Profile::Standard, Profile::Mpe] {
        let mut s = Settings::default();
        s.profile = profile;
        let mut v = Violin::new(s, 1);
        for k in 40..100u8 {
            v.key_down(1 + (k % 16), k, 100);
            for _ in 0..50 {
                v.tick();
            }
        }
        for k in 40..100u8 {
            v.key_up(1 + (k % 16), k);
        }
        let out: Vec<[f32; 2]> = (0..6 * 44_100).map(|_| v.tick()).collect();
        assert!(out.iter().all(|f| f[0].is_finite() && f[1].is_finite()));
        assert!(!v.sounding(), "{profile:?}: still sounding after every key was released");
    }
}
