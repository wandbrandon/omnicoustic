//! The note table: tuning, the open string, and how slurs reach their
//! pitch.

use violin::controller::STRINGS;
use violin::hand::Fingers;
use violin::notes::{Input, Legato, Micro, NoteStart, NoteTable, Settings, Single};
use violin::player::Stroke;
use violin::string::Stop;

const HELD: Input =
    Input { key_held: true, latched: false, bend: 0.0, pitch_offset: 0.0, vibrato: 0.0, interference: 0.0 };

/// Runs `ticks` ticks with every bowed string's voice running and the bow
/// at 0.1.
fn run(table: &mut NoteTable, input: &Input, ticks: usize) {
    for _ in 0..ticks {
        table.tick(input);
        let running: [bool; STRINGS] = std::array::from_fn(|i| table.strings()[i].gate > 0.5);
        table.place_bow(0.1, 0.0, running);
    }
}

fn cents(frequency: f64, reference: f64) -> f64 {
    1200.0 * (frequency / reference).log2()
}

#[test]
fn a_stopped_string_is_tuned_sharp_and_an_open_one_is_not() {
    let mut table = NoteTable::new(Settings::default(), 1);
    let string = table.settings().string_for(69);
    assert_eq!(string, 1, "A4 is stopped on the D string in this position");
    table.start(NoteStart {
        note: 69,
        second: None,
        fingers: Fingers::On(string),
        bow_on: true,
        velocity: 80.0,
        stroke: Stroke::Detached,
    });
    run(&mut table, &HELD, 22_050);
    let held = table.strings()[string];
    assert_eq!(held.gate, 1.0);
    assert_eq!(held.stop, Stop::Fingered);
    // 1.015 is 25.8 cents; the finger's wobble moves it a few cents.
    let sharp = cents(held.frequency, 440.0);
    assert!((sharp - 25.8).abs() < 4.0, "{sharp:.1} cents sharp");
    // A fifth above the open string: two thirds of its length.
    assert!((held.ratio - 0.661).abs() < 0.003, "ratio {}", held.ratio);
    // The bow settles at its position times (1 + ratio)/2.
    assert!((held.bow_position - 0.1 * 0.5 * (1.0 + held.ratio)).abs() < 1e-3, "bow at {}", held.bow_position);

    let mut table = NoteTable::new(Settings::default(), 1);
    table.start(NoteStart {
        note: 55,
        second: None,
        fingers: Fingers::On(0),
        bow_on: true,
        velocity: 80.0,
        stroke: Stroke::Detached,
    });
    run(&mut table, &Input { vibrato: 1.0, ..HELD }, 22_050);
    let held = table.strings()[0];
    assert_eq!(held.stop, Stop::Open);
    assert_eq!(held.ratio, 1.0);
    let off = cents(held.frequency, 440.0 * (-14.0f64 / 12.0).exp2());
    assert!(off.abs() < 4.0, "the open G is {off:.1} cents off, vibrato or not");
}

#[test]
fn vibrato_bends_a_stopped_note() {
    let mut table = NoteTable::new(Settings::default(), 1);
    table.start(NoteStart {
        note: 69,
        second: None,
        fingers: Fingers::On(1),
        bow_on: true,
        velocity: 80.0,
        stroke: Stroke::Detached,
    });
    let input = Input { vibrato: 1.0, ..HELD };
    run(&mut table, &input, 44_100);
    let (mut low, mut high) = (f64::MAX, f64::MIN);
    for _ in 0..22_050 {
        run(&mut table, &input, 1);
        low = low.min(table.strings()[1].frequency);
        high = high.max(table.strings()[1].frequency);
    }
    // The reference swings ±34 cents at full depth on this note.
    let swing = cents(high, low);
    assert!((50.0..80.0).contains(&swing), "{swing:.0} cents peak to peak");
}

#[test]
fn a_loud_slur_steps_and_a_soft_one_glides() {
    let after = |velocity: f32, ticks: usize| {
        let mut table = NoteTable::new(Settings::default(), 1);
        table.start(NoteStart {
            note: 69,
            second: None,
            fingers: Fingers::On(1),
            bow_on: true,
            velocity: 80.0,
            stroke: Stroke::Detached,
        });
        run(&mut table, &HELD, 22_050);
        let before = table.strings()[1].frequency;
        table.start(NoteStart {
            note: 71,
            second: None,
            fingers: Fingers::On(1),
            bow_on: true,
            velocity,
            stroke: Stroke::Slurred,
        });
        run(&mut table, &HELD, ticks);
        cents(table.strings()[1].frequency, before)
    };
    // The pitch smoother and the 6 ms crossfade round a step in 30 ms.
    assert!((after(80.0, 1323) - 200.0).abs() < 8.0, "a loud slur is there after 30 ms: {:.0}", after(80.0, 1323));
    // At velocity 20 two semitones glide at 18.4 semitones a second.
    let part = after(20.0, 1323);
    assert!((20.0..90.0).contains(&part), "a soft slur is on its way after 30 ms: {part:.0} cents");
    assert!((after(20.0, 8820) - 200.0).abs() < 8.0, "and there after 0.2 s: {:.0}", after(20.0, 8820));
}

#[test]
fn a_gliding_slur_crosses_strings_half_way() {
    let mut table = NoteTable::new(Settings::default(), 1);
    table.start(NoteStart {
        note: 66,
        second: None,
        fingers: Fingers::On(0),
        bow_on: true,
        velocity: 80.0,
        stroke: Stroke::Detached,
    });
    run(&mut table, &HELD, 22_050);
    // F#4 to A4 at velocity 20: three semitones at 22 a second.
    table.start(NoteStart {
        note: 69,
        second: None,
        fingers: Fingers::On(1),
        bow_on: true,
        velocity: 20.0,
        stroke: Stroke::Slurred,
    });
    run(&mut table, &HELD, 2000);
    assert_eq!(table.string(), 0, "the first half stays on the old string");
    assert_eq!(table.strings()[0].gate, 1.0);
    run(&mut table, &HELD, 2000);
    assert_eq!(table.string(), 1, "the second half is on the new one");
    assert_eq!((table.strings()[0].gate, table.strings()[1].gate), (0.0, 1.0));
    run(&mut table, &HELD, 8820);
    let sharp = cents(table.strings()[1].frequency, 440.0);
    assert!((sharp - 25.8).abs() < 4.0, "it ends on A4: {sharp:.1} cents");
}

/// A note with nothing asked of the fingers.
fn note(note: i32, second: Option<i32>, velocity: f32, stroke: Stroke) -> NoteStart {
    NoteStart { note, second, fingers: Fingers::Free, bow_on: true, velocity, stroke }
}

#[test]
fn a_wide_slur_along_one_string_is_handed_over() {
    // On the G string from its open note: a fourth is handed over from
    // the fourth on, not from the fifth on; a third never, a soft slur
    // glides instead, and a new stroke is no slur.
    let slur = |legato, to, velocity, stroke| {
        let mut table = NoteTable::new(Settings { legato, ..Settings::default() }, 1);
        table.start(note(55, None, 80.0, Stroke::Detached));
        run(&mut table, &HELD, 4410);
        table.start(note(to, None, velocity, stroke));
        table.take_slur()
    };
    assert!(slur(Legato::FromFourth, 58, 80.0, Stroke::Slurred).is_none());
    assert!(slur(Legato::FromFifth, 60, 80.0, Stroke::Slurred).is_none());
    assert!(slur(Legato::Off, 62, 80.0, Stroke::Slurred).is_none());
    assert!(slur(Legato::FromFourth, 60, 30.0, Stroke::Slurred).is_none());
    assert!(slur(Legato::FromFourth, 60, 80.0, Stroke::Detached).is_none());
    // It starts 0.35 of the step short of the new note: C4 from 1.75
    // semitones under it.
    let handed = slur(Legato::FromFourth, 60, 80.0, Stroke::Slurred).expect("a fourth is handed over");
    assert!((cents(1.0 / handed.slur.period, 261.626)).abs() < 1.0, "to {} Hz", 1.0 / handed.slur.period);
    assert!((cents(handed.slur.start_period / handed.slur.period, 1.0) - 175.0).abs() < 1.0);
}

#[test]
fn the_single_string_plays_every_note_and_only_the_lower_of_two() {
    let mut table = NoteTable::new(Settings { single: Some(Single::default()), ..Settings::default() }, 1);
    table.start(note(76, Some(88), 80.0, Stroke::Detached));
    run(&mut table, &HELD, 22_050);
    assert_eq!(table.string(), 0);
    let gates: Vec<f32> = table.strings().iter().map(|string| string.gate).collect();
    assert_eq!(gates, [1.0, 0.0, 0.0, 0.0]);
    let held = table.strings()[0];
    // E5 on the G string, 1.3 Hz and 6 cents under the four strings'
    // tuning: 31 cents sharp less 11.
    let sharp = cents(held.frequency, 659.255);
    assert!((sharp - 19.8).abs() < 4.0, "{sharp:.1} cents sharp");
    // The string counts 0.85 of its stopped length, and the bow sits at
    // its position times that.
    let stopped = 1.0 / (held.frequency * table.settings().open_period(0));
    assert!((held.ratio - (0.85 * stopped + 0.15)).abs() < 0.003, "ratio {}", held.ratio);
    assert!((held.bow_position - 0.1 * held.ratio).abs() < 1e-3, "bow at {}", held.bow_position);
}

#[test]
fn the_single_string_keeps_the_open_length_and_takes_the_third_strings_sharpness_with_the_play_mode() {
    // The Hz offset tunes the notes, not the open string's length.
    let single = Settings { single: Some(Single::default()), ..Settings::default() };
    assert_eq!(single.open_period(0), Settings::default().open_period(0));
    // Stopped notes are 1.018 sharp when the single string was chosen
    // last, 1.012 when the way of playing was.
    let sharp = |stopped_as| {
        let single = Single { stopped_as, ..Single::default() };
        let mut table = NoteTable::new(Settings { single: Some(single), ..Settings::default() }, 1);
        table.start(note(64, None, 80.0, Stroke::Detached));
        run(&mut table, &HELD, 22_050);
        table.strings()[0].frequency
    };
    let apart = cents(sharp(0), sharp(2));
    assert!((apart - cents(1.018, 1.012)).abs() < 0.5, "{apart:.1} cents apart");
}

#[test]
fn micro_tuning_goes_by_the_key_pressed() {
    // C is tuned 50 cents sharp; with the keys transposed up a tone the
    // key C sounds D, and it is that D which is sharp.
    let mut micro = Micro::default();
    (micro.on[0], micro.cents[0]) = (true, 50.0);
    let pitch = |transpose, sounding| {
        let mut table = NoteTable::new(Settings { micro, transpose, ..Settings::default() }, 1);
        table.start(note(sounding, None, 80.0, Stroke::Detached));
        run(&mut table, &HELD, 22_050);
        table.strings()[table.string()].frequency
    };
    let sharp = |transpose, sounding| cents(pitch(transpose, sounding), pitch(transpose + 1, sounding));
    assert!((sharp(0, 72) - 50.0).abs() < 1.0);
    assert!((sharp(2, 74) - 50.0).abs() < 1.0);
    assert!(sharp(2, 72).abs() < 1.0);
}

#[test]
fn the_single_string_is_silent_high_up_on_a_string_asked_for() {
    let bowed = |note: i32, fingers| {
        let mut table = NoteTable::new(Settings { single: Some(Single::default()), ..Settings::default() }, 1);
        table.start(NoteStart { note, second: None, fingers, bow_on: true, velocity: 80.0, stroke: Stroke::Detached });
        run(&mut table, &HELD, 4410);
        table.strings()[0].gate
    };
    assert_eq!(bowed(79, Fingers::On(2)), 1.0);
    assert_eq!(bowed(80, Fingers::On(2)), 0.0);
    assert_eq!(bowed(80, Fingers::Free), 1.0);
}
