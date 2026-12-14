use engine::{
    Config, Event, FIRST_UNDAMPED_KEY, KeyParams, OutputConfig, PedalInput, VoiceBank, VoicePhase, VoiceTemplate, new,
};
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

fn run(e: &mut engine::AudioEngine, frames: usize) -> Vec<f32> {
    let mut out = Vec::new();
    let mut l = vec![0.; 256];
    let mut r = vec![0.; 256];
    while out.len() < frames {
        e.process(&mut l, &mut r);
        assert_eq!(l, r);
        out.extend_from_slice(&l);
    }
    out.truncate(frames);
    out
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

#[test]
fn note_on_renders_the_template_resonator() {
    let (h, mut e) = engine_with(&[69], 8);
    h.note_on(69, 100).unwrap();
    let out = run(&mut e, 512);
    let w = std::f32::consts::TAU * 440. / SR as f32;
    for n in 0..64 {
        let expected = 0.5 * 0.99999f32.powi(n as i32 - 1) * (n as f32 * w).sin();
        assert!((out[n] - expected).abs() < 1e-4, "{n}: {} vs {expected}", out[n]);
    }
    assert_eq!(e.active_voices(), 1);
}

#[test]
fn velocity_scales_between_layers_and_unknown_keys_are_silent() {
    let (h, mut e) = engine_with(&[69], 8);
    h.note_on(69, 50).unwrap();
    h.note_on(70, 100).unwrap();
    let out = run(&mut e, 256);
    let peak = out.iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!((peak - 0.25).abs() < 0.01, "{peak}");
    assert_eq!(e.active_voices(), 1);
}

#[test]
fn damper_shortens_decay_and_sustain_defers_it() {
    let (h, mut e) = engine_with(&[60], 8);
    h.note_on(60, 100).unwrap();
    run(&mut e, 2048);
    h.pedal(PedalInput::Cc64, 1.).unwrap();
    h.note_off(60).unwrap();
    run(&mut e, 256);
    assert_eq!(e.voice_phases(), vec![(60, VoicePhase::Sustained)]);
    let held = rms(&run(&mut e, 4800));
    h.pedal(PedalInput::Cc64, 0.).unwrap();
    run(&mut e, 256);
    assert_eq!(e.voice_phases(), vec![(60, VoicePhase::Released)]);
    let damped = rms(&run(&mut e, 48_000)[43_200..]);
    assert!(damped < held * 0.05, "held {held} damped {damped}");
}

#[test]
fn top_keys_have_no_damper() {
    let (h, mut e) = engine_with(&[FIRST_UNDAMPED_KEY], 8);
    h.note_on(FIRST_UNDAMPED_KEY, 100).unwrap();
    let before = rms(&run(&mut e, 4800));
    h.note_off(FIRST_UNDAMPED_KEY).unwrap();
    let after = rms(&run(&mut e, 4800));
    assert!(after > before * 0.9, "{before} {after}");
}

#[test]
fn restrike_starts_a_new_voice_and_releases_the_old_one() {
    let (h, mut e) = engine_with(&[64], 8);
    h.note_on(64, 100).unwrap();
    run(&mut e, 1000);
    h.note_off(64).unwrap();
    run(&mut e, 1000);
    h.note_on(64, 100).unwrap();
    run(&mut e, 256);
    let mut phases = e.voice_phases();
    phases.sort_by_key(|(_, p)| *p as u8);
    assert_eq!(phases, vec![(64, VoicePhase::Sounding), (64, VoicePhase::Released)]);
}

#[test]
fn restruck_voice_keeps_the_pedal() {
    let (h, mut e) = engine_with(&[60], 8);
    h.pedal(PedalInput::Cc64, 1.).unwrap();
    h.note_on(60, 100).unwrap();
    run(&mut e, 2048);
    h.note_on(60, 30).unwrap();
    run(&mut e, 256);
    h.note_off(60).unwrap();
    run(&mut e, 256);
    // The older, louder voice stays held by the pedal (only its re-strike
    // damping applies), so after the key is up it still rings with the
    // newer, quieter strike.
    let tail = run(&mut e, 24_000);
    let peak = tail[19_200..].iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!(peak > 0.4, "{peak}");
}

#[test]
fn damper_takes_the_string_down_90_db_in_the_damping_time() {
    let (h, mut e) = new(Config {
        sample_rate: SR,
        max_voices: 4,
        polyphony: 4,
        max_modes: 4,
        max_block: 512,
        queue_capacity: 64,
        threads: 0,
        ..Default::default()
    });
    let mut bank = VoiceBank::new(1.);
    bank.insert(60, 100, sine(261.6, 0.5, 1.0));
    let mut params = KeyParams::provisional(60);
    params.damping_time = 0.8;
    bank.set_key_params(60, params);
    h.set_bank(Arc::new(bank)).expect("the new engine's queue takes its bank");
    h.note_on(60, 100).unwrap();
    run(&mut e, 4800);
    h.note_off(60).unwrap();
    let out = run(&mut e, 48_000);
    let level = |t: f32| {
        let i = (t * SR as f32) as usize;
        out[i..i + 480].iter().fold(0f32, |m, v| m.max(v.abs()))
    };
    // No natural decay (r = 1, floored to 1/s in the attenuation): the
    // damper's share is 90 - 20·0.8/ln10 = 83.05 dB over the 0.8 s.
    let db = 20. * (level(0.1) / level(0.5)).log10();
    assert!((db - 0.4 / 0.8 * 83.05).abs() < 0.5, "{db}");
}

#[test]
fn output_chain_routes_mics_applies_gain_and_limits() {
    use effects::final_mixer::{Bus, FinalMixerConfig, MicSend};
    use effects::peak_limiter::PeakLimiterConfig;
    let (h, mut e) = engine_with(&[69], 8);
    let send = |pan: f32| vec![MicSend { pan, ..MicSend::default() }];
    e.set_output(OutputConfig {
        mixer: FinalMixerConfig {
            sample_rate: SR as f32,
            block_size: 512,
            buses: Some(vec![Bus { gain_db: 0., pan: 0., channels: 2 }]),
            sends: vec![send(-1.), send(1.)],
            outputs: 2,
        },
        gain_db: -10.,
        level: 1.,
        limiter: PeakLimiterConfig::from_preset(SR as f32, 2, 0, 1., -12., 0., -90., 2),
        reverb: None,
        mic_delays: None,
        soundboard: None,
        harp_spatap: None,
        mic_mix: None,
        effects: None,
    })
    .unwrap();
    h.note_on(69, 100).unwrap();
    let mut l = vec![0.; 512];
    let mut r = vec![0.; 512];
    let mut peak = 0f32;
    for _ in 0..20 {
        e.process(&mut l, &mut r);
        assert_eq!(l, r);
        peak = peak.max(l.iter().fold(0f32, |m, v| m.max(v.abs())));
    }
    // Mono into two mics hard-panned to one centred stereo bus (unity per
    // side), then -10 dB.
    let expect = 0.5 * 10f32.powf(-0.5);
    assert!((peak - expect).abs() < 0.01, "{peak} vs {expect}");
}

#[test]
fn voices_are_stolen_oldest_released_first() {
    let (h, mut e) = engine_with(&[60, 62, 64], 2);
    h.note_on(60, 100).unwrap();
    h.note_on(62, 100).unwrap();
    run(&mut e, 256);
    h.note_off(60).unwrap();
    run(&mut e, 256);
    h.note_on(64, 100).unwrap();
    run(&mut e, 256);
    let mut keys: Vec<u8> = e.voice_phases().into_iter().map(|(k, _)| k).collect();
    keys.sort();
    assert_eq!(keys, vec![62, 64]);
}

#[test]
fn events_apply_at_their_sample_offset() {
    let (h, mut e) = engine_with(&[69], 8);
    h.send(Event::NoteOn { key: 69, velocity: 100, channel: 0, offset: 100 }).unwrap();
    let out = run(&mut e, 256);
    assert!(out[..101].iter().all(|v| *v == 0.), "silent before onset");
    assert!(out[102..140].iter().any(|v| v.abs() > 0.01));
}

#[test]
fn quiet_voices_retire_and_banks_are_returned_for_dropping() {
    let (h, mut e) = new(Config {
        sample_rate: SR,
        max_voices: 4,
        polyphony: 4,
        max_modes: 4,
        max_block: 512,
        queue_capacity: 64,
        threads: 0,
        ..Default::default()
    });
    let mut bank = VoiceBank::new(1.);
    bank.insert(60, 100, sine(261.6, 0.5, 0.99)); // decays in a few ms
    h.set_bank(Arc::new(bank.clone())).unwrap();
    h.note_on(60, 100).unwrap();
    run(&mut e, 512 * 20);
    assert_eq!(e.active_voices(), 0);
    h.set_bank(Arc::new(bank)).expect("the new engine's queue takes its bank");
    run(&mut e, 256);
    assert_eq!(h.collect_garbage(), 1);
}

#[test]
fn all_notes_off_releases_everything() {
    let (h, mut e) = engine_with(&[60, 64, 67], 8);
    for k in [60, 64, 67] {
        h.note_on(k, 100).unwrap();
    }
    run(&mut e, 256);
    h.send(Event::AllNotesOff).unwrap();
    run(&mut e, 256);
    assert!(e.voice_phases().iter().all(|(_, p)| *p == VoicePhase::Released));
}

/// A re-strike pulls the older voice down by a fixed number of dB (times
/// the strength, 1 for equal strikes) over 50 ms and holds it there.
#[test]
fn restrike_damps_the_older_voice() {
    let render = |restrike: bool| {
        let (h, mut e) = new(Config {
            sample_rate: SR,
            max_voices: 8,
            polyphony: 8,
            max_modes: 4,
            max_block: 512,
            queue_capacity: 64,
            threads: 0,
            ..Default::default()
        });
        let mut bank = VoiceBank::new(1.);
        bank.insert(69, 100, sine(440., 0.5, 0.99999));
        // A silent layer for the second strike, so only the old voice sounds.
        bank.insert(69, 1, sine(440., 0.0, 0.99999));
        let mut p = KeyParams::provisional(69);
        p.restrike_db = 6.0;
        bank.set_key_params(69, p);
        h.set_bank(Arc::new(bank)).expect("the new engine's queue takes its bank");
        h.note_on(69, 100).unwrap();
        run(&mut e, 4800);
        if restrike {
            h.note_on(69, 1).unwrap();
        }
        run(&mut e, 9600)
    };
    let plain = render(false);
    let damped = render(true);
    let ratio = rms(&damped[4800..]) / rms(&plain[4800..]);
    assert!((ratio - 0.5012).abs() < 0.01, "ratio {ratio}");
}

/// hammer_bounce.hh: with the Bounce Switch on, a held key re-strikes every
/// delay (no humanisation or loss here) and stops once released.
#[test]
fn bounce_restrikes_while_the_key_is_held() {
    let (h, mut e) = new(Config {
        sample_rate: SR,
        max_voices: 32,
        polyphony: 32,
        max_modes: 4,
        max_block: 512,
        queue_capacity: 64,
        threads: 0,
        ..Default::default()
    });
    let mut bank = VoiceBank::new(1.);
    bank.insert(69, 100, sine(440., 0.5, 0.99999));
    bank.bounce = Some(engine::BounceConfig::new(100.0, 0.0, 0.0, 0.0, 0.0));
    h.set_bank(Arc::new(bank)).expect("the new engine's queue takes its bank");
    h.note_on(69, 100).unwrap();
    // 0.45 s held: strikes at 0, 0.1, 0.2, 0.3, 0.4 s.
    run(&mut e, (SR as usize) * 45 / 100);
    assert_eq!(e.voice_phases().len(), 5, "{:?}", e.voice_phases());
    h.note_off(69).unwrap();
    // Released: no further strike starts (a new one would be Sounding).
    for _ in 0..20 {
        run(&mut e, (SR as usize) / 40);
        assert!(e.voice_phases().iter().all(|(_, p)| *p != VoicePhase::Sounding), "{:?}", e.voice_phases());
    }
}

#[test]
fn pitch_glide_rebuilds_the_feedback_every_governor_block() {
    use physics::{
        coefficients::{ModeTuning, retune, set_decays},
        excitation::sincos,
        lifecycle::PitchGlide,
    };
    let (f, damping, amplitude) = (440f32, 0.48f32, 0.5f32);
    let law = PitchGlide { a: 0.01, b: 1.0, c: 0.0, damping: 50.0, exponential: true, released: 1.0 };
    let per_sample = (1. / SR as f64) as f32;
    let dt = 1. / SR as f32;
    let factor = |count: u32| law.factor(count, per_sample);
    let step = |k: f32| dt * std::f32::consts::TAU * k;
    let k0 = factor(0).unwrap();
    let mut tuning = [ModeTuning::at(f, damping, step(k0)).0];
    set_decays(&mut tuning, k0.max(1.0), -dt);
    let mut t = sine(f, amplitude, tuning[0].decay);
    t.feedback = tuning[0].feedback().to_vec();
    t.current = vec![amplitude * sincos(step(k0) * f).0];
    t.glide = Some(engine::TemplateGlide {
        law,
        factor: k0,
        scale: 1.0,
        modes: tuning.to_vec(),
        drive: Vec::new(),
        initial: Vec::new(),
    });
    let (h, mut e) = new(Config {
        sample_rate: SR,
        max_voices: 4,
        polyphony: 4,
        max_modes: 4,
        max_block: 512,
        queue_capacity: 64,
        threads: 0,
        ..Default::default()
    });
    let mut bank = VoiceBank::new(1.);
    bank.insert(69, 100, t.clone());
    h.set_bank(Arc::new(bank)).expect("the new engine's queue takes its bank");
    h.note_on(69, 100).unwrap();
    // 256-sample host blocks against a one-mode recursion retuned at every
    // 64th sample until the glide ends.
    let out = run(&mut e, 4800);
    let reference = |glide: bool| {
        let (mut old, mut current, mut fb, mut gliding, mut modes) =
            (t.old[0], t.current[0], [t.feedback[0], t.feedback[1]], glide, tuning);
        let mut y = Vec::with_capacity(out.len());
        for n in 0..out.len() {
            if gliding && n > 0 && n % 64 == 0 {
                match factor(n as u32) {
                    Some(k) => {
                        let mut o = [old];
                        retune(&mut modes, &mut o, &[current], step(k), k.max(1.0), -dt);
                        old = o[0];
                        fb = modes[0].feedback();
                    }
                    None => gliding = false,
                }
            }
            y.push(old);
            let next = fb[1] * current + fb[0] * old;
            old = current;
            current = next;
        }
        (y, gliding)
    };
    let worst = |y: &[f32]| out.iter().zip(y).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
    let (gliding, still) = reference(true);
    assert!(!still, "the glide should end within 0.1 s");
    // Same tolerance as the plain resonator test (the held-key damper rate
    // the engine folds in); a voice that kept its first factor drifts far.
    assert!(worst(&gliding) < 1e-4, "{}", worst(&gliding));
    assert!(worst(&reference(false).0) > 0.1);
}

/// What a player can do to one key and its pedals.
#[derive(Debug, Clone, Copy)]
enum Play {
    KeyDown,
    KeyUp,
    Sustain(bool),
    Sostenuto(bool),
    AllNotesOff,
    Stop,
}

const PLAYS: [Play; 8] = [
    Play::KeyDown,
    Play::KeyUp,
    Play::Sustain(true),
    Play::Sustain(false),
    Play::Sostenuto(true),
    Play::Sostenuto(false),
    Play::AllNotesOff,
    Play::Stop,
];

fn play(h: &engine::EngineHandle, p: Play) {
    let pedal = |down| if down { 1. } else { 0. };
    match p {
        Play::KeyDown => h.note_on(60, 100),
        Play::KeyUp => h.note_off(60),
        Play::Sustain(down) => h.pedal(PedalInput::Cc64, pedal(down)),
        Play::Sostenuto(down) => h.pedal(PedalInput::Cc66, pedal(down)),
        Play::AllNotesOff => h.send(Event::AllNotesOff),
        Play::Stop => h.send(Event::Stop),
    }
    .expect("the queue takes the event");
}

/// Every sequence of four plays on one key, then the key let go and the
/// player stopped (which puts the pedals at rest): whatever came before, no voice is left sounding or held on a
/// pedal (the voice lifecycle has no stuck state).
#[test]
fn no_play_leaves_a_voice_held_once_key_and_pedals_are_up() {
    const DEPTH: u32 = 5;
    for code in 0..PLAYS.len().pow(DEPTH) {
        let sequence: Vec<Play> = (0..DEPTH).map(|i| PLAYS[code / PLAYS.len().pow(i) % PLAYS.len()]).collect();
        let (h, mut e) = engine_with(&[60], 8);
        for &p in &sequence {
            play(&h, p);
            run(&mut e, 256);
            // A key going up leaves none of its voices with the key.
            if matches!(p, Play::KeyUp | Play::AllNotesOff) {
                assert!(e.voice_phases().iter().all(|(_, phase)| *phase != VoicePhase::Sounding), "{sequence:?}");
            }
        }
        for p in [Play::KeyUp, Play::Stop] {
            play(&h, p);
        }
        run(&mut e, 256);
        let held: Vec<_> = e.voice_phases().into_iter().filter(|(_, p)| *p != VoicePhase::Released).collect();
        assert!(held.is_empty(), "{sequence:?} left {held:?}");
    }
}
