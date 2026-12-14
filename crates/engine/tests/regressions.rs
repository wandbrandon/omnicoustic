//! Property tests of bugs the history fixed, over the engine's public API.
use engine::{
    Config, Error, Event, HarpSetup, PedalInput, SAMPLE_RATES, SendError, VoiceBank, VoicePhase, VoiceTemplate, new,
};
use proptest::prelude::*;
use std::sync::Arc;

const SR: u32 = 48_000;

/// One free resonator: y[n] = A r^(n-1) sin(nω) (initial state from
/// excitation mode 0 with zero phase), standard feedback layout.
fn sine(freq: f32, amplitude: f32, r: f32) -> VoiceTemplate {
    let w = std::f32::consts::TAU * freq / SR as f32;
    VoiceTemplate {
        feedback: vec![-r * r, 2. * w.cos() * r],
        excitation: vec![0., 0.],
        old: vec![0.],
        current: vec![amplitude * w.sin()],
        layout_shift: 0,
        driven: false,
        floor: 0.0,
        reference_damping: None,
        voice_gain: 1.0,
        strike: 1.0,
        glide: None,
        onset: None,
        plane_delay: None,
        flight: 0,
        lift: 1e10,
        planes: Vec::new(),
        plane_groups: Vec::new(),
        pickup: None,
        quadratic: (0.0, 0.0),
        send_weights: (1.0, 1.0),
        release_offsets: (0.0, 0.0),
        bands: physics::note_on::BandFactors::default(),
        celeste_eq: None,
        spectrum_eq: None,
        string_gain: (1.0, 1.0),
        string_eq: None,
        attack_samples: 0,
        bounce_attack_samples: 0,
        spatap: None,
        percussion: Vec::new(),
        percussion_gain: 1.0,
        second_pan: 0.0,
        start_delay: 0,
        damping_time: None,
        onset_player: None,
        max_modes: 0,
        damper_noise_db: 0.0,
        string_event: None,
        mode_hz: Vec::new(),
        mode_index: Vec::new(),
        base_rows: 0,
        reference_hz: 0.,
        damper_drop: None,
        blooming: None,
    }
}

fn engine_with(keys: &[u8], max_voices: usize) -> (engine::EngineHandle, engine::AudioEngine) {
    let (h, e) = new(Config {
        sample_rate: SR,
        max_voices,
        polyphony: max_voices,
        max_modes: 4,
        max_block: 512,
        queue_capacity: 64,
        threads: 0,
        ..Default::default()
    });
    let mut bank = VoiceBank::new(1.);
    for &k in keys {
        let f = 440. * 2f32.powf((k as f32 - 69.) / 12.);
        bank.insert(k, 100, sine(f, 0.5, 0.99999));
    }
    h.set_bank(Arc::new(bank)).expect("the new engine's queue takes its bank");
    (h, e)
}

/// All `frames` frames rendered in calls of the given lengths (cycled), joined.
fn render(e: &mut engine::AudioEngine, frames: usize, lengths: &[usize]) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames);
    let mut i = 0;
    while out.len() < frames {
        let n = lengths[i % lengths.len()].min(frames - out.len());
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        e.process(&mut l, &mut r);
        assert_eq!(l, r);
        out.extend_from_slice(&l);
        i += 1;
    }
    out
}

proptest! {
    /// 0f75fe0: an engine configuration is refused outside 8 to 384 kHz and without voices or frames, and built otherwise.
    #[test]
    fn a_config_is_refused_exactly_when_it_cannot_run(
        rate in prop_oneof![0u32..20_000, 380_000u32..400_000, any::<u32>()],
        voices in 0usize..4,
        block in 0usize..4,
    ) {
        let built = Config::new(rate, voices, block);
        if !SAMPLE_RATES.contains(&rate) {
            prop_assert!(matches!(built, Err(Error::SampleRate(r)) if r == rate));
        } else if voices == 0 || block == 0 {
            prop_assert!(matches!(built, Err(Error::Empty)));
        } else {
            let config = built.expect("a rate in range with voices and frames");
            prop_assert_eq!((config.sample_rate, config.max_voices, config.max_block), (rate, voices, block));
        }
    }

    /// 918d899: a key or velocity past 127 is refused, at the handle, so the engine never indexes its 128 keys with it.
    #[test]
    fn the_handle_refuses_keys_and_velocities_past_127(key in any::<u8>(), velocity in any::<u8>()) {
        let (h, _engine) = new(Config { max_block: 64, queue_capacity: 8, threads: 1, ..Default::default() });
        let on = h.note_on(key, velocity);
        let off = h.note_off(key);
        if key > 127 || velocity > 127 {
            prop_assert_eq!(on, Err(SendError::OutOfRange));
        } else {
            prop_assert_eq!(on, Ok(()));
        }
        prop_assert_eq!(off, if key > 127 { Err(SendError::OutOfRange) } else { Ok(()) });
    }

    /// e4d3557: host calls of any length play the same signal as 64-frame calls (the engine's blocks lie on the absolute grid).
    #[test]
    fn calls_of_any_length_play_the_same_signal(
        lengths in proptest::collection::vec(prop_oneof![4 => 1usize..300, 1 => Just(64usize), 1 => Just(512usize)], 1..12),
        keys in proptest::collection::vec(40u8..90, 1..4),
        sustain in any::<bool>(),
    ) {
        let play = |lengths: &[usize]| {
            let (h, mut e) = engine_with(&keys, 8);
            if sustain {
                h.pedal(PedalInput::Cc64, 1.0).unwrap();
            }
            for &k in &keys {
                h.note_on(k, 100).unwrap();
            }
            render(&mut e, 4096, lengths)
        };
        let (whole, cut) = (play(&[64]), play(&lengths));
        prop_assert!(whole.iter().any(|v| v.abs() > 0.01), "the notes sounded");
        for (t, (a, b)) in whole.iter().zip(&cut).enumerate() {
            prop_assert!(a.is_finite() && b.is_finite());
            prop_assert!((a - b).abs() <= 1e-4 + 1e-4 * a.abs(), "t {t}: {b} against {a}");
        }
    }

    /// 39e56d7: a re-strike under the sustain pedal does not detach the older voice from it: the loud voice rings on
    /// while the pedal is down after a later, quieter strike and the key's release (without the pedal it would die away).
    #[test]
    fn a_restrike_leaves_the_older_voice_on_the_pedal(loud in 90u8..127, quiet in 10u8..35, wait in 1500usize..4000) {
        let late_peak = |pedal: bool| {
            let (h, mut e) = engine_with(&[60], 8);
            let peak = |x: &[f32]| x.iter().fold(0f32, |m, v| m.max(v.abs()));
            if pedal {
                h.pedal(PedalInput::Cc64, 1.0).unwrap();
            }
            h.note_on(60, loud).unwrap();
            let first = peak(&render(&mut e, wait, &[256]));
            h.note_on(60, quiet).unwrap();
            render(&mut e, 256, &[256]);
            h.note_off(60).unwrap();
            render(&mut e, 256, &[256]);
            let tail = render(&mut e, 24_000, &[256]);
            (first, peak(&tail[19_200..]), e.voice_phases())
        };
        let (first, late, phases) = late_peak(true);
        let (_, undamped_late, _) = late_peak(false);
        prop_assert!(undamped_late < 0.1 * first, "without the pedal {first} is still {undamped_late}");
        prop_assert!(late > 0.4 * first, "the loud voice's {first} fell to {late}");
        prop_assert!(phases.iter().all(|&(k, p)| k == 60 && p != VoicePhase::Sounding), "{phases:?}");
    }
}

proptest! {
    /// 0f75fe0: a harp network whose tables do not cover the 128 keys and every string (a string index past the description's,
    /// or a string no key plays) is refused when it is set, never panicked on later; nothing else the check covers is refused by it.
    #[test]
    fn a_harp_network_that_does_not_cover_the_keys_is_refused(
        strings_len in prop_oneof![Just(128usize), 0usize..140],
        sends_len in prop_oneof![Just(128usize), 0usize..140],
        dampers_len in prop_oneof![Just(128usize), 0usize..140],
        played in proptest::collection::vec((0usize..128, 0usize..6), 0..4),
    ) {
        let mut strings = vec![None; strings_len];
        for (key, string) in played {
            if let Some(slot) = strings.get_mut(key) {
                *slot = Some(string);
            }
        }
        let setup = HarpSetup {
            description: Default::default(),
            damper_curve: (vec![0.0, 1.0], vec![0.0, 1.0]),
            strings: strings.clone(),
            sends: vec![[0.0; 3]; sends_len],
            has_damper: vec![false; dampers_len],
            floor_held: false,
            guitar: None,
            hand_noises: None,
            reverb: None,
            woosh: None,
        };
        let (_h, mut engine) = new(Config { max_block: 64, queue_capacity: 8, threads: 1, ..Default::default() });
        let result = engine.set_harp(setup);
        // The description has no strings, so any key that plays one is a string past its end.
        let covered = strings_len == 128 && sends_len == 128 && dampers_len == 128 && strings.iter().all(Option::is_none);
        if !covered {
            prop_assert!(matches!(result, Err(Error::HarpKeys)), "{result:?}");
        } else {
            prop_assert!(!matches!(result, Err(Error::HarpKeys)), "{result:?}");
        }
    }
}

/// 918d899, the original failing input: a key of 128 on a note-on, which would have indexed the 128 keys past their end.
#[test]
fn a_note_on_for_key_128_is_refused() {
    let (h, _engine) = new(Config { max_block: 64, queue_capacity: 8, threads: 1, ..Default::default() });
    assert_eq!(h.send(Event::NoteOn { key: 128, velocity: 64, channel: 0, offset: 0 }), Err(SendError::OutOfRange));
    assert_eq!(h.send(Event::NoteOff { key: 255, velocity: 0, offset: 0 }), Err(SendError::OutOfRange));
}
