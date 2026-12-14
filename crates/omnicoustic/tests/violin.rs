//! The violin through the API: its presets come from the library like any
//! instrument's, a player is the engine itself at the engine's rate and
//! the same sound at another, its stream plays in host blocks of any
//! length, and it takes the controls it declares and the controllers
//! while it plays. Skips without a library.
use omnicoustic::library::Library;
use omnicoustic::{Control, Instrument, MidiMessage, Patch, Player, Reverb, Score};
use violin::instrument::Violin;

fn violin() -> Option<Instrument> {
    let library = Library::open_default().ok()?;
    library.instruments().contains(&"violin").then(|| library.instrument("violin").expect("the violin loads"))
}

/// The preset `name` set up at `rate`.
fn player(violin: &Instrument, name: &str, rate: u32) -> (Player, Patch) {
    let patch = violin.patch(name).expect("the preset reads");
    (violin.play(&patch, rate).expect("the preset sets up"), patch)
}

/// A phrase: A4, then B4 slurred from it, then a detached D5.
fn phrase() -> Score {
    let notes = [(0.1, 0.5, 69, 90), (0.55, 0.4, 71, 80), (1.1, 0.4, 74, 100)];
    notes.into_iter().fold(Score::new(120.0).tail(0.5), |score, (start, length, key, velocity)| {
        score.note_at(start, length, key, velocity).expect("a note inside the keyboard")
    })
}

fn level_db(audio: &[f32]) -> f32 {
    10.0 * (audio.iter().map(|v| v * v).sum::<f32>() / audio.len() as f32).log10()
}

/// The declared control called `name`.
fn control(controls: &[Control], name: &str) -> Control {
    controls.iter().find(|c| c.name == name).cloned().unwrap_or_else(|| panic!("the violin declares {name}"))
}

/// `seconds` of a stream at 48 kHz in blocks of `block` frames, with
/// `messages` sent at their frames (each inside the block it falls in).
fn streamed(player: &Player, block: usize, seconds: f32, messages: &[(usize, MidiMessage)]) -> Vec<f32> {
    let (controls, mut renderer) = player.stream();
    let frames = (seconds * 48_000.0) as usize;
    let (mut left, mut right) = (vec![0.0; block], vec![0.0; block]);
    let mut out = Vec::new();
    let mut next = 0;
    while out.len() < frames {
        while let Some((frame, message)) = messages.get(next).filter(|(frame, _)| *frame < out.len() + block) {
            controls.apply(*message, frame.saturating_sub(out.len()) as u32);
            next += 1;
        }
        renderer.render(&mut left, &mut right);
        out.extend_from_slice(&left);
    }
    out.truncate(frames);
    out
}

fn on(key: u8) -> MidiMessage {
    MidiMessage::NoteOn { channel: 0, key, velocity: 90 }
}

#[test]
fn the_library_holds_a_violin_with_its_presets() {
    let Some(violin) = violin() else { return };
    let names = violin.preset_names();
    assert!(names.contains(&"Violin") && names.contains(&"Violin Plain"), "{names:?}");
    for name in names {
        let (player, patch) = player(&violin, name, 44_100);
        assert!(patch.violin().is_some() && patch.parameter("bow_pressure").is_ok(), "{name}");
        assert_eq!(player.keys().first().copied(), Some(55), "{name}: the open G is its lowest key");
        // Every preset's room is one the library has.
        assert!(!matches!(player.reverb(), Reverb::Unavailable(_)), "{name}: {:?}", player.reverb());
        let audio = player.render(&phrase());
        assert!(audio.left.iter().chain(&audio.right).all(|v| v.is_finite()), "{name}");
        assert!(level_db(&audio.left) > -50.0, "{name} sounds: {:.1} dB", level_db(&audio.left));
    }
}

#[test]
fn a_player_at_the_engines_rate_is_the_engine() {
    let Some(violin) = violin() else { return };
    let (player, patch) = player(&violin, "Violin Plain", 44_100);
    let audio = player.render(&phrase());
    // The same keys on the engine itself, at the frames the score gives.
    let preset = patch.violin().expect("a violin's patch");
    let mut engine = Violin::new(preset.settings, 1);
    engine.player().expression((127.0 * preset.expression).round() as u8);
    engine.player().vibrato((127.0 * preset.vibrato).round() as u8);
    let seconds = [(0.1, 69, 90), (0.55, 71, 80), (0.6, 69, 0), (0.95, 71, 0), (1.1, 74, 100), (1.5, 74, 0)];
    let mut keys = seconds.map(|(at, key, velocity)| ((at * 44_100.0f64).round() as usize, key, velocity)).into_iter();
    let mut next = keys.next();
    for (frame, &sample) in audio.left.iter().enumerate() {
        while let Some((_, key, velocity)) = next.filter(|(at, ..)| *at <= frame) {
            if velocity > 0 {
                engine.key_down(1, key, velocity);
            } else {
                engine.key_up(1, key);
            }
            next = keys.next();
        }
        let [left, _] = engine.tick();
        assert_eq!(sample, left, "frame {frame}");
    }
}

#[test]
fn another_rate_plays_the_same_sound() {
    let Some(violin) = violin() else { return };
    let levels = [44_100, 48_000, 96_000].map(|rate| {
        let audio = player(&violin, "Violin Plain", rate).0.render(&phrase());
        assert_eq!(audio.left.len(), (2.0 * f64::from(rate)) as usize, "{rate}");
        level_db(&audio.left)
    });
    assert!((levels[1] - levels[0]).abs() < 0.1 && (levels[2] - levels[0]).abs() < 0.1, "{levels:?}");
}

#[test]
fn a_violin_streams_in_any_block_length() {
    let Some(violin) = violin() else { return };
    let (player, _) = player(&violin, "Violin", 48_000);
    let notes = [(1000, on(69)), (30_000, MidiMessage::NoteOff { channel: 0, key: 69, velocity: 0 })];
    let whole = streamed(&player, 512, 1.0, &notes);
    assert!(level_db(&whole) > -45.0, "a held key sounds: {:.1} dB", level_db(&whole));
    // A block that is no multiple of the engine's takes what it needs of
    // each engine block, and the stream is the same.
    let odd = streamed(&player, 100, 1.0, &notes);
    let first = whole.iter().zip(&odd).position(|(a, b)| a != b);
    let worst = whole.iter().zip(&odd).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert_eq!(first, None, "the streams part at frame {first:?}, by {worst} at most");
}

#[test]
fn the_expression_and_the_vibrato_play_from_their_controllers_and_controls() {
    let Some(violin) = violin() else { return };
    let (player, patch) = player(&violin, "Violin Plain", 48_000);
    let controls = violin.panel().controls(&patch);
    let expression = control(&controls, "Expression");
    assert_eq!((expression.controller, expression.value), (Some(11), 0.5));
    let held = |before: MidiMessage| level_db(&streamed(&player, 512, 1.0, &[(0, before), (1000, on(69))])[24_000..]);
    let soft = held(MidiMessage::Control { id: expression.id, value: 0.15 });
    let loud = held(MidiMessage::Control { id: expression.id, value: 1.0 });
    assert!(loud > soft + 12.0, "the control: {soft:.1} dB soft, {loud:.1} dB loud");
    // The controller plays the same control, and a breath controller's too.
    for number in [11, 2] {
        let by_controller = held(MidiMessage::Controller { channel: 0, number, value: 127 });
        assert!((by_controller - loud).abs() < 0.5, "controller {number}: {by_controller:.1} dB against {loud:.1}");
    }
    // The preset keeps where the hand left it.
    let mut patch = patch;
    violin.panel().set(&mut patch, expression.id, 0.8);
    assert_eq!(patch.violin().expect("a violin's patch").expression, 0.8);
}

#[test]
fn a_body_is_chosen_while_it_plays_and_kept_in_the_preset() {
    let Some(violin) = violin() else { return };
    let (player, mut patch) = player(&violin, "Violin Plain", 48_000);
    let panel = violin.panel();
    let controls = panel.controls(&patch);
    assert!(control(&controls, "Plain").on() && !control(&controls, "Classic").on());
    let classic = control(&controls, "Classic");
    let held = |before: &[(usize, MidiMessage)]| {
        let mut messages = before.to_vec();
        messages.push((1000, on(57)));
        streamed(&player, 512, 1.0, &messages)[24_000..].to_vec()
    };
    let plain = held(&[]);
    let resonant = held(&[(0, MidiMessage::Control { id: classic.id, value: 1.0 })]);
    assert!((level_db(&resonant) - level_db(&plain)).abs() > 1.0, "the body changes the sound");
    panel.set(&mut patch, classic.id, 1.0);
    assert_eq!(patch.violin().expect("a violin's patch").body, "Classic");
    let controls = panel.controls(&patch);
    assert!(control(&controls, "Classic").on() && !control(&controls, "Plain").on());
    // A violin is never without a body.
    panel.set(&mut patch, classic.id, 0.0);
    assert_eq!(patch.violin().expect("a violin's patch").body, "Classic");
}

#[test]
fn under_mpe_the_newest_keys_channel_bows() {
    let Some(violin) = violin() else { return };
    let (player, _) = player(&violin, "Violin MPE", 48_000);
    let key = MidiMessage::NoteOn { channel: 3, key: 69, velocity: 90 };
    let held = |pressure: MidiMessage| level_db(&streamed(&player, 512, 1.0, &[(0, key), (2000, pressure)])[24_000..]);
    let rest = held(MidiMessage::Unplayed);
    let pressed = held(MidiMessage::Pressure { channel: 3, value: 127 });
    let other = held(MidiMessage::Pressure { channel: 5, value: 127 });
    assert!(pressed > rest + 3.0, "its own pressure: {rest:.1} dB to {pressed:.1} dB");
    assert!((other - rest).abs() < 0.5, "another channel's pressure: {rest:.1} dB to {other:.1} dB");
}

#[test]
fn a_saved_preset_reads_back() {
    let Some(violin) = violin() else { return };
    let mut patch = violin.patch("Violin").expect("the preset reads");
    patch.set("bow_pressure", 0.7).expect("inside its range");
    patch.set("play_mode", 1.0).expect("one of its values");
    let saved = violin.saved(&patch.to_ron().expect("a preset writes")).expect("its own RON reads");
    assert_eq!(saved, patch);
    assert!(violin.saved("(name: \"x\")").is_err());
}
