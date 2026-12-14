//! The organ through the API: its presets come from the library like any
//! instrument's, and its stream plays in host blocks of any length and
//! takes the controls its console declares while it plays. Skips without a library.
use omnicoustic::library::Library;
use omnicoustic::{Control, MidiMessage, Patch, Place, Player};

/// The organ's first preset set up, with the preset and its declared controls.
fn organ() -> Option<(Player, Patch, omnicoustic::Panel)> {
    let library = Library::open_default().ok()?;
    let name = library.organs().first().copied()?;
    let organ = library.instrument(name).expect("the library's organ loads");
    let patch = organ.patch(organ.preset_names()[0]).expect("its first preset reads");
    assert!(patch.organ().is_some() && patch.parameter("volume").is_ok());
    Some((organ.play(&patch, 48_000).expect("the preset sets up"), patch, organ.panel()))
}

fn player() -> Option<Player> {
    organ().map(|(player, ..)| player)
}

/// The declared control called `name`.
fn control(controls: &[Control], name: &str) -> Control {
    controls.iter().find(|c| c.name == name).cloned().unwrap_or_else(|| panic!("the console declares {name}"))
}

/// One second of middle C on the first manual, after `before`, rendered in
/// blocks of `block` frames.
fn second(player: &Player, block: usize, before: &[MidiMessage]) -> Vec<f32> {
    second_of(player, 60, block, before)
}

/// The same of another key.
fn second_of(player: &Player, key: u8, block: usize, before: &[MidiMessage]) -> Vec<f32> {
    let (controls, mut renderer) = player.stream();
    for message in before {
        controls.apply(*message, 0);
    }
    controls.apply(MidiMessage::NoteOn { channel: 1, key, velocity: 100 }, 0);
    let (mut left, mut right) = (vec![0.0; block], vec![0.0; block]);
    let mut out = Vec::new();
    while out.len() < 48_000 {
        renderer.render(&mut left, &mut right);
        out.extend_from_slice(&left);
    }
    out.truncate(48_000);
    out
}

fn peak(audio: &[f32]) -> f32 {
    audio.iter().fold(0.0, |peak, v| v.abs().max(peak))
}

#[test]
fn an_organ_streams_in_any_block_length() {
    let Some(player) = player() else { return };
    assert_eq!(player.keys().first().copied(), Some(36));
    let whole = second(&player, 512, &[]);
    assert!(peak(&whole) > 1e-3, "a held key sounds: peak {}", peak(&whole));
    // A block that is no multiple of the engine's takes what it needs of
    // each engine block, and the stream is the same.
    assert!(whole == second(&player, 500, &[]), "blocks of 500 frames give the same samples");
}

#[test]
fn the_console_switches_while_the_stream_plays() {
    let Some((player, mut patch, panel)) = organ() else { return };
    let controls = panel.controls(&patch);
    let (tutti, volume) = (control(&controls, "Tutti"), control(&controls, "Volume"));
    let plain = peak(&second(&player, 512, &[]));
    let all = peak(&second(&player, 512, &[MidiMessage::Control { id: tutti.id, value: 1.0 }]));
    assert!(all > 2.0 * plain, "every stop drawn is louder: {all} against {plain}");
    // The volume is the console's too: 20 dB down is a tenth of the level.
    let down = volume.value - 20.0;
    let quiet = peak(&second(&player, 512, &[MidiMessage::Control { id: volume.id, value: down }]));
    assert!((0.05..0.2).contains(&(quiet / plain)), "20 dB down: {quiet} against {plain}");
    // The patch keeps what the panel writes, and nothing else moves.
    assert_eq!((volume.place, tutti.on()), (Place::Parameter("volume"), false));
    panel.set(&mut patch, tutti.id, 1.0);
    panel.set(&mut patch, volume.id, down);
    let after = panel.controls(&patch);
    assert!(patch.organ().is_some_and(|preset| preset.registration.tutti && preset.volume_db == down));
    let moved: Vec<&Control> = after.iter().zip(&controls).filter(|(a, b)| a != b).map(|(a, _)| a).collect();
    assert_eq!(moved.len(), 2, "only the two controls set differ: {moved:?}");
}

#[test]
fn a_keyed_instrument_declares_no_controls() {
    let Ok(library) = Library::open_default() else { return };
    let inst = library.instrument(library.instruments()[0]).expect("the first instrument loads");
    let patch = inst.patch(inst.preset_names()[0]).expect("its first preset reads");
    assert!(inst.panel().controls(&patch).is_empty());
}

/// The live path's cost with every stop drawn and ten keys held, paced as
/// a device paces it: prints the block times against the real-time budget.
#[test]
#[ignore = "a measurement: run it in release and read what it prints"]
fn tutti_block_times() {
    let Some((player, patch, panel)) = organ() else { return };
    let (controls, mut renderer) = player.stream();
    let tutti = control(&panel.controls(&patch), "Tutti");
    controls.apply(MidiMessage::Control { id: tutti.id, value: 1.0 }, 0);
    for key in [36, 43, 48, 52, 55, 60, 64, 67, 72, 76] {
        controls.apply(MidiMessage::NoteOn { channel: 1, key, velocity: 100 }, 0);
    }
    let block = omnicoustic::LIVE_BLOCK;
    let budget = block as f64 / 48_000.0;
    let (mut left, mut right) = (vec![0.0; block], vec![0.0; block]);
    let begun = std::time::Instant::now();
    let mut times: Vec<f64> = (0..400)
        .map(|block| {
            // Each block starts when it is due, as a device asks for it.
            let due = begun + std::time::Duration::from_secs_f64(block as f64 * budget);
            while std::time::Instant::now() < due {
                std::hint::spin_loop();
            }
            let start = std::time::Instant::now();
            renderer.render(&mut left, &mut right);
            start.elapsed().as_secs_f64() / budget
        })
        .collect();
    times.sort_by(f64::total_cmp);
    println!("of the budget: median {:.2}, 99th {:.2}, worst {:.2}", times[200], times[396], times[399]);
}

#[test]
fn every_setting_of_an_organ_is_heard() {
    let Some((_, mut patch, _)) = organ() else { return };
    let library = Library::open_default().expect("opened above");
    let organ = library.instrument(library.organs()[0]).expect("loaded above");
    // The note played is the first manual's: its first stop drawn, with
    // the tremulant that stop reads switched on, is what the settings of
    // one stop, one tremulant and one keyboard are heard on.
    let preset = patch.organ_mut().expect("an organ's preset");
    let (slot, tremulant) = preset.keyboards[1]
        .slots
        .iter()
        .enumerate()
        .find_map(|(slot, s)| (s.drawn && s.stop.is_some()).then_some((slot, s.tremulant?)))
        .expect("a drawn stop under a tremulant");
    preset.registration.tremulants[tremulant as usize] = true;
    let reaches = |identifier: &str| {
        let part = |prefix: &str| identifier.strip_prefix(prefix).map(|rest| rest.starts_with('_'));
        let numbered = ["stop", "tremulant", "keyboard"].iter().any(|kind| identifier.starts_with(kind));
        !numbered
            || part(&format!("stop_1_{slot}")) == Some(true)
            || part(&format!("tremulant_{}", tremulant + 1)) == Some(true)
            || part("keyboard_1") == Some(true)
    };
    // A temperament leaves C where it is: the note is the D above middle C.
    let hear = |patch: &Patch| second_of(&organ.play(patch, 48_000).expect("the preset sets up"), 62, 512, &[]);
    let base = hear(&patch);
    let mut silent = Vec::new();
    let all = patch.parameters();
    assert!(all.len() > 100, "the stops' voicing is among the parameters: {}", all.len());
    for p in all.into_iter().filter(|p| reaches(p.identifier)) {
        let mut changed = patch.clone();
        // A switch is turned over; a choice or a knob goes most of the way to the end further off.
        let far = if p.value - p.min > p.max - p.value { p.min } else { p.max };
        let to = if p.max - p.min <= 1.0 && p.value.fract() == 0.0 && p.identifier.ends_with("switch") {
            1.0 - p.value
        } else if p.kind == omnicoustic::parameters::Kind::Integer {
            far
        } else {
            p.value + 0.7 * (far - p.value)
        };
        if changed.set(p.identifier, to).is_err() {
            silent.push(format!("{} refuses {to}", p.identifier));
        } else if hear(&changed) == base {
            silent.push(format!("{} at {to} (from {})", p.identifier, p.value));
        }
    }
    assert!(silent.is_empty(), "settings that changed nothing: {silent:?}");
}

#[test]
fn a_controller_plays_the_control_declared_for_it() {
    let Some((player, patch, panel)) = organ() else { return };
    let crescendo = control(&panel.controls(&patch), "Crescendo");
    assert_eq!((crescendo.controller, crescendo.at_controller(127)), (Some(1), 1.0));
    // The mod wheel, on any channel, is the crescendo pedal pressed as far.
    let by_wheel = second(&player, 512, &[MidiMessage::Controller { channel: 9, number: 1, value: 127 }]);
    let by_pedal = second(&player, 512, &[MidiMessage::Control { id: crescendo.id, value: 1.0 }]);
    assert!(by_wheel == by_pedal && by_wheel != second(&player, 512, &[]));
    // A controller nothing is declared for changes nothing.
    let other = second(&player, 512, &[MidiMessage::Controller { channel: 0, number: 7, value: 3 }]);
    assert!(other == second(&player, 512, &[]));
}
