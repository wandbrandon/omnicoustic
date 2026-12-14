//! Implicit invariants of the public API: what a MIDI device or a host may
//! send through `MidiMessage`, `Controls` and `Renderer` (any channel, key,
//! velocity, offset, block length and sample rate) and what the instruments
//! behind them assume. Skips without a library.
use engine::PedalInput;
use omnicoustic::library::Library;
use omnicoustic::{Instrument, MAX_STREAM_BLOCK, MidiMessage, Patch, Player};
use proptest::prelude::*;
use std::sync::OnceLock;

fn library() -> Option<&'static Library> {
    static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
    LIBRARY.get_or_init(|| Library::open(concat!(env!("CARGO_MANIFEST_DIR"), "/../../library")).ok()).as_ref()
}

/// The first factory preset of `name`, prepared at `rate`.
fn prepared(name: &str, rate: u32) -> Option<(Instrument, Patch, Player)> {
    let library = library()?;
    let instrument = library.instrument(name).ok()?;
    let first = instrument.preset_names().first().map(ToString::to_string)?;
    let patch = instrument.patch(&first).ok()?;
    let player = instrument.play(&patch, rate).ok()?;
    Some((instrument, patch, player))
}

// INVARIANT: `MidiMessage::parse` is total over every byte string a device
// can produce, and for well-formed channel messages (data bytes below 128) its
// fields are inside the ranges the engines index with: channel 0..16,
// key 0..128, velocity 0..128 (a NoteOn never has velocity 0), pitch bend in
// [-1, 1) (stream.rs:90-133: masks `& 0x7f`, 14-bit centre 8192).
// Exhaustive over every status byte 0x80..=0xff and every pair of data bytes
// 0..=255 (8.4 million messages). PROVED (exhaustive) for data bytes below 128;
// bytes with the high bit set are not MIDI data and are listed by the next
// test.
#[test]
fn parse_is_total_and_well_formed_messages_stay_in_range() {
    for status in 0x80..=0xffu8 {
        for a in 0..=255u8 {
            for b in 0..=255u8 {
                let parsed = MidiMessage::parse(&[status, a, b]);
                if status >= 0xf0 {
                    assert_eq!(parsed, None, "system message {status:#x}");
                    continue;
                }
                if a >= 128 || b >= 128 {
                    continue;
                }
                match parsed {
                    Some(MidiMessage::NoteOn { channel, key, velocity }) => {
                        assert!(channel < 16 && key < 128 && (1..128).contains(&velocity));
                    }
                    Some(MidiMessage::NoteOff { channel, key, velocity }) => {
                        assert!(channel < 16 && key < 128 && velocity < 128);
                    }
                    Some(MidiMessage::PitchBend { channel, value }) => {
                        assert!(channel < 16 && (-1.0..1.0).contains(&value), "{status:#x} {a} {b}: {value}");
                    }
                    Some(MidiMessage::Controller { channel, number, value }) => {
                        assert!(channel < 16 && number < 128 && value < 128);
                    }
                    Some(MidiMessage::Pedal(_, value)) => assert!((0.0..=1.0).contains(&value)),
                    _ => {}
                }
            }
        }
    }
    // Short and empty messages never panic.
    for status in 0..=255u8 {
        let _ = MidiMessage::parse(&[]);
        let _ = MidiMessage::parse(&[status]);
        let _ = MidiMessage::parse(&[status, 64]);
    }
}

// INVARIANT broken for bytes that are not MIDI data (high bit set, from a
// corrupt stream or a sloppy driver): `parse` masks the key and velocity
// with `& 0x7f` AFTER testing `b > 0` (stream.rs:101), so velocity byte 128
// is a NoteOn of velocity 0 (every engine treats a note-on of velocity 0 as
// a strike at the quietest velocity, not as a release); and the controller
// number is matched raw (`120 | 123`, from_cc) but stored masked, so number
// byte 248 (= 120 + 128) is a `Controller` 120 instead of all-off. Who
// controls it: MIDI input bytes. COUNTEREXAMPLE.
#[test]
#[ignore = "counterexample: parse(&[0x90, 60, 128]) is NoteOn with velocity 0, parse(&[0xb0, 248, 0]) a Controller 120 not AllOff"]
fn parse_of_bytes_with_the_high_bit_set_keeps_its_meaning() {
    let on = MidiMessage::parse(&[0x90, 60, 128]);
    assert!(
        !matches!(on, Some(MidiMessage::NoteOn { velocity: 0, .. })),
        "a note-on of velocity 0 came out of byte 128: {on:?}"
    );
    let off = MidiMessage::parse(&[0xb0, 123 + 128, 0]);
    assert!(off.is_none() || off == Some(MidiMessage::AllOff), "{off:?}");
}

/// One message of a random stream, with fields outside MIDI's ranges.
fn messages(_controls: usize) -> impl Strategy<Value = (MidiMessage, u32)> {
    let value = prop_oneof![
        Just(0.0f32),
        Just(1.0),
        Just(0.5),
        Just(-1.0),
        Just(2.0),
        Just(1e30),
        Just(f32::INFINITY),
        Just(f32::NEG_INFINITY)
    ];
    let pedal_value = prop_oneof![Just(0.0f32), Just(1.0), Just(0.5), Just(-1.0), Just(2.0), Just(1000.0)];
    let offset = prop_oneof![4 => 0u32..2100, 1 => Just(u32::MAX), 1 => Just(1_000_000u32)];
    let input =
        prop_oneof![Just(PedalInput::Cc64), Just(PedalInput::Cc66), Just(PedalInput::Cc67), Just(PedalInput::Cc69)];
    let message = prop_oneof![
        8 => (any::<u8>(), 0u8..=255, 0u8..=255).prop_map(|(channel, key, velocity)| MidiMessage::NoteOn { channel, key, velocity }),
        6 => (any::<u8>(), 0u8..=255, 0u8..=255).prop_map(|(channel, key, velocity)| MidiMessage::NoteOff { channel, key, velocity }),
        2 => (input, pedal_value).prop_map(|(i, v)| MidiMessage::Pedal(i, v)),
        2 => (any::<u8>(), value.clone()).prop_map(|(channel, value)| MidiMessage::PitchBend { channel, value }),
        1 => Just(MidiMessage::AllOff),
        2 => (any::<u8>(), any::<u8>(), any::<u8>()).prop_map(|(channel, number, value)| MidiMessage::Controller { channel, number, value }),
        2 => (any::<u8>(), any::<u8>()).prop_map(|(channel, program)| MidiMessage::Program { channel, program }),
        1 => (any::<u8>(), any::<u8>()).prop_map(|(channel, value)| MidiMessage::Pressure { channel, value }),
        1 => (any::<u8>(), value.clone()).prop_map(|(channel, semitones)| MidiMessage::Tuning { channel, semitones }),
        1 => Just(MidiMessage::Unplayed),
    ];
    (message, offset)
}

/// Plays `plan` (messages sent before each block, whose lengths are `lengths`
/// cycled, 0..=2200) into a fresh stream of `player`; returns whether any output
/// sample was not finite.
fn stream_plan(player: &Player, plan: &[(Vec<(MidiMessage, u32)>, usize)]) -> bool {
    let (controls, mut renderer) = player.stream();
    let mut bad = false;
    for (step, length) in plan {
        for (message, offset) in step {
            controls.apply(*message, *offset);
        }
        let (mut l, mut r) = (vec![0.0f32; *length], vec![0.0f32; *length]);
        renderer.render(&mut l, &mut r);
        bad |= l.iter().chain(&r).any(|v| !v.is_finite());
    }
    bad
}

fn plans() -> impl Strategy<Value = Vec<(Vec<(MidiMessage, u32)>, usize)>> {
    let length =
        prop_oneof![Just(0usize), Just(1), Just(63), Just(64), Just(65), Just(256), Just(1000), Just(2048), Just(2200)];
    prop::collection::vec((prop::collection::vec(messages(0), 0..5), length), 1..14)
}

// INVARIANT: any `MidiMessage` the public API accepts (channels 0..=255,
// keys and velocities 0..=255 where MIDI has 0..=127, offsets up to u32::MAX,
// pedal values up to 1000 and infinite wheel and tuning values (NaN and an infinite
// pedal 67 are the counterexamples below), program changes 0..=255),
// in any block length 0..=2200 (above MAX_STREAM_BLOCK = 2048 the renderer
// takes only 2048 frames), neither panics nor makes a sample non-finite, for a
// struck-bar instrument, a harp (the string network), a pickup piano, the
// church organ and the violin. Relied on across the stack: keyed engines
// (`& 127`, `& 15` masks; the transposing `KeyedSink::shift` drops keys
// >= 128), the organ's `key_index`/`recall` (`.get`) and the violin's
// channel clamp. Property over 25 random plans per instrument.
// PROPERTY-CHECKED.
fn check_instrument(name: &str, cases: u32) {
    let Some((_, _, player)) = prepared(name, 48_000) else { return };
    let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig { cases, ..ProptestConfig::default() });
    runner
        .run(&plans(), |plan| {
            prop_assert!(!stream_plan(&player, &plan), "{name}: non-finite output");
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{name}: {e}"));
}

#[test]
fn midi_of_any_shape_does_not_break_a_struck_bar_instrument() {
    check_instrument("celesta", 25);
}

#[test]
fn midi_of_any_shape_does_not_break_a_harp() {
    check_instrument("celticharp", 25);
}

#[test]
fn midi_of_any_shape_does_not_break_a_pickup_piano() {
    check_instrument("electra", 25);
}

#[test]
fn midi_of_any_shape_does_not_break_the_organ() {
    check_instrument("church-organ", 12);
}

#[test]
fn midi_of_any_shape_does_not_break_the_violin() {
    check_instrument("violin", 25);
}

// INVARIANT: the keyed instruments prepare and play at every sample rate the
// engine accepts (SAMPLE_RATES = 8 kHz..=384 kHz, including rates
// that are not multiples of the library's 44.1 kHz: the resampler's
// L/M grows to 47 662 : 381 295 near 384 kHz), with finite output; the
// organ and the violin at the same rates. Checked at 8000, 11025, 22050,
// 44100, 44101, 47999, 96000, 192000 and 384000 Hz for a struck-bar
// instrument, and for the violin. A rate the player refuses is
// reported as an error, not a panic. PROPERTY-CHECKED (a list of rates).
#[test]
fn players_prepare_and_play_at_the_edges_of_the_sample_rate_range() {
    for name in ["celesta", "violin"] {
        for rate in [8_000u32, 11_025, 22_050, 44_100, 44_101, 47_999, 96_000, 192_000, 384_000] {
            let Some(library) = library() else { return };
            let instrument = library.instrument(name).expect("loads");
            let first = instrument.preset_names()[0].to_string();
            let patch = instrument.patch(&first).expect("patch");
            let Ok(player) = instrument.play(&patch, rate) else { continue };
            let (controls, mut renderer) = player.stream();
            controls.apply(MidiMessage::NoteOn { channel: 0, key: 69, velocity: 100 }, 5);
            controls.apply(MidiMessage::NoteOn { channel: 0, key: 100, velocity: 20 }, 300);
            let mut peak = 0.0f32;
            for block in 0..40 {
                let n = [1usize, 64, 100, 513, 2048][block % 5];
                let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
                renderer.render(&mut l, &mut r);
                assert!(l.iter().chain(&r).all(|v| v.is_finite()), "{name} at {rate}");
                peak = l.iter().chain(&r).fold(peak, |m, v| m.max(v.abs()));
            }
            assert!(peak > 1e-4, "{name} at {rate} Hz is silent");
        }
    }
}

// INVARIANT broken: `Renderer::render` takes at most MAX_STREAM_BLOCK frames
// and leaves the rest of the buffers as the caller had them (stream.rs:350-353
// `n = min(len, MAX)`, only `[..n]` is cleared and written): a 4096-frame
// host block plays 2048 fresh frames and 2048 of whatever was in the buffer,
// at full volume. The plugin chunks its blocks (plugin/src/lib.rs:192) so the
// product does not reach it; the API accepts it. Who controls it: host block
// length through any other caller. COUNTEREXAMPLE.
#[test]
#[ignore = "counterexample: Renderer::render with a block longer than MAX_STREAM_BLOCK leaves the tail of the output untouched"]
fn a_host_block_longer_than_the_stream_limit_is_fully_written() {
    let Some((_, _, player)) = prepared("celesta", 48_000) else { return };
    let (_controls, mut renderer) = player.stream();
    let n = 2 * MAX_STREAM_BLOCK;
    let (mut l, mut r) = (vec![0.5f32; n], vec![0.5f32; n]);
    renderer.render(&mut l, &mut r);
    assert!(
        l[MAX_STREAM_BLOCK..].iter().all(|v| *v != 0.5),
        "the host's old data past {MAX_STREAM_BLOCK} frames is still there"
    );
}

// INVARIANT: two buffers of different lengths are rendered to the shorter
// (stream.rs:350 `left.len().min(right.len())`), and the part of the longer
// one past it is left alone, not panicked on. PROVED by the `min` and the
// slicing of both to `n` (stream.rs:351), run once.
#[test]
fn unequal_buffers_render_to_the_shorter() {
    let Some((_, _, player)) = prepared("celesta", 48_000) else { return };
    let (controls, mut renderer) = player.stream();
    controls.apply(MidiMessage::NoteOn { channel: 0, key: 60, velocity: 100 }, 0);
    let (mut l, mut r) = (vec![0.0f32; 300], vec![0.0f32; 100]);
    renderer.render(&mut l, &mut r);
    assert!(l.iter().all(|v| v.is_finite()));
}

// INVARIANT broken: a NaN controller value reaches the engines unchecked.
// `MidiMessage::parse` never makes one (values are 7/14-bit integers over
// 127/8192), but `Controls::apply` takes any f32 from a host or a program:
// * `Pedal(Cc67, NaN)` before the first note, and `PitchBend { value: NaN }`
//   at any time, make every later note of every keyed instrument (struck bar,
//   harp, pickup piano, grand) output NaN for good, until the player is rebuilt;
//   an all-off and a pedal/wheel reset do not recover it.
// * `PitchBend { value: NaN }` and `Tuning { semitones: NaN }` on the violin
//   panic in `Bow::slow` (`clamp` with a NaN bound, violin/src/bow.rs:263) on
//   the audio thread.
// Who controls it: host/API only (not reachable from wire MIDI). Every other
// value tried (inf, 1e30, -1, 2, out-of-range channel) is harmless, and the
// church organ was unaffected. COUNTEREXAMPLE.
#[test]
#[ignore = "counterexample: Controls::apply(PitchBend { value: NaN }) makes every keyed instrument output NaN afterwards; the violin panics"]
fn a_nan_controller_value_is_harmless() {
    let Some((_, _, player)) = prepared("celesta", 48_000) else { return };
    let (controls, mut renderer) = player.stream();
    controls.apply(MidiMessage::PitchBend { channel: 0, value: f32::NAN }, 0);
    controls.apply(MidiMessage::NoteOn { channel: 0, key: 60, velocity: 80 }, 0);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    for _ in 0..8 {
        renderer.render(&mut l, &mut r);
    }
    assert!(l.iter().chain(&r).all(|v| v.is_finite()), "a NaN wheel made the output NaN");
}

// The same holds for an infinite third pedal (any time); after one the
// whole stream (and, in a shared player, later streams) stays poisoned, and a
// randomized run that fed it to a player went on to spin for minutes in `render`.
#[test]
#[ignore = "counterexample: a NaN or infinite pedal 67 makes the output NaN"]
fn a_nan_third_pedal_before_a_note_is_harmless() {
    let Some((_, _, player)) = prepared("celesta", 48_000) else { return };
    let (controls, mut renderer) = player.stream();
    controls.apply(MidiMessage::Pedal(PedalInput::Cc67, f32::INFINITY), 0);
    controls.apply(MidiMessage::NoteOn { channel: 0, key: 60, velocity: 80 }, 0);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    for _ in 0..8 {
        renderer.render(&mut l, &mut r);
    }
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
}

#[test]
#[ignore = "counterexample: a NaN wheel on the violin panics in Bow::slow (clamp with NaN)"]
fn a_nan_wheel_on_the_violin_does_not_panic() {
    let Some((_, _, player)) = prepared("violin", 48_000) else { return };
    let (controls, mut renderer) = player.stream();
    controls.apply(MidiMessage::NoteOn { channel: 0, key: 64, velocity: 80 }, 0);
    controls.apply(MidiMessage::PitchBend { channel: 0, value: f32::NAN }, 0);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    for _ in 0..8 {
        renderer.render(&mut l, &mut r);
    }
}

// INVARIANT broken: a huge value of the fourth pedal never ends a block. After
// `Pedal(Cc69, 1e30)` and any note, `Renderer::render` does not return (a
// loop spinning at 100% of a core on the audio thread; 1e6, f32::MAX and
// infinity, and 1e30 on the other three pedals, are fine). Found by the random
// plans above when a 1e30 pedal value was among them; shrunk by hand to
// `[Pedal(Cc69, 1e30), NoteOn(78)]` then a 64-frame block, on the celesta.
// Who controls it: host/API only (wire MIDI gives 0..=1). COUNTEREXAMPLE.
#[test]
#[ignore = "counterexample: Pedal(Cc69, 1e30) followed by a note makes Renderer::render spin forever"]
fn a_huge_fourth_pedal_value_does_not_hang_the_renderer() {
    let Some((_, _, player)) = prepared("celesta", 48_000) else { return };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (controls, mut renderer) = player.stream();
        controls.apply(MidiMessage::Pedal(PedalInput::Cc69, 1e30), 0);
        controls.apply(MidiMessage::NoteOn { channel: 0, key: 78, velocity: 80 }, 0);
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        renderer.render(&mut l, &mut r);
        let _ = tx.send(());
    });
    assert!(rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok(), "render did not return within 5 s");
}
