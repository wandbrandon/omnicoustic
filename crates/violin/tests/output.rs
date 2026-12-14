//! The chain after the strings and the output stage, on their own.

use violin::chain::{Chain, Input};
use violin::controller::Bowing;
use violin::instrument::Settings;
use violin::room::{self, Room};

/// The chain's input for a string that is not bowed.
fn at_rest(bridge: f32) -> Input {
    Input {
        bridge: [bridge; violin::STEPS],
        bowing: Bowing::default(),
        level: 1.0,
        string: 1,
        period: 1.0 / 440.0,
        slip_period: 0.0,
        bow_to_bridge: 2.8e-4,
        plucked: None,
    }
}

#[test]
fn the_chain_only_hisses_on_silence_and_stays_bounded_on_a_loud_string() {
    let settings = Settings::default();
    let mut chain = Chain::new(settings.chain, settings.open_strings(), 1);
    // No string sounds: what is left is the hiss of the pitch's first
    // jump to the note, which fades.
    let hiss = |chain: &mut Chain| (0..22_050).map(|_| chain.tick(&at_rest(0.0)).abs()).fold(0.0, f32::max);
    let (first, later) = (hiss(&mut chain), hiss(&mut chain));
    assert!(first > 0.0 && first < 0.01, "the first hiss peaks at {first}");
    assert!(later < 0.1 * first, "it fades: {later} after {first}");

    // A square wave far above what a string gives: the echo, the open
    // strings and the reflections all feed back, and none of them grows.
    let bowed = Bowing { settled_cycles: 5, fastest: 0.7, loudest: 0.7, friction: 0.585, contact: 1.0, change: 0.0 };
    let mut peak = 0.0f32;
    for n in 0..5 * 44_100 {
        let bridge = if n % 100 < 50 { 10.0 } else { -10.0 };
        peak = peak.max(chain.tick(&Input { bowing: bowed, ..at_rest(bridge) }).abs());
    }
    assert!(peak > 0.1 && peak < 4.0, "peak {peak}");
}

/// An output stage a loud block has woken and two seconds have let ring
/// out: until its meter has heard a block it leaves the reflections and
/// the room out.
fn woken(settings: room::Settings) -> Room {
    let mut room = Room::new(settings);
    for n in 0..88_200 {
        room.tick(if n < settings.host_block { 0.9 } else { 0.0 });
    }
    assert!(room.active());
    room
}

#[test]
fn the_meter_wakes_on_a_block_that_sounds_and_lets_go_as_its_level_has_fallen() {
    let settings = room::Settings::default();
    let mut room = Room::new(settings);
    assert!(!room.active());
    // A block at 0.2 leaves 0.1 on each side: the level falls 0.1 a
    // second at each of its two steps per block, so it is at 1e-4 about
    // half a second on.
    for _ in 0..settings.host_block {
        room.tick(0.2);
    }
    assert!(room.active(), "awake after the first block that sounds");
    let let_go = (0..44_100).position(|_| {
        room.tick(0.0);
        !room.active()
    });
    let seconds = let_go.expect("it lets go within a second") as f64 / 44_100.0;
    assert!((0.48..0.52).contains(&seconds), "let go after {seconds} s");
    // Stopped, the master stage rings out to nothing.
    let last = (0..4410).map(|_| room.rest()).last().expect("a sample");
    assert!(last[0].abs() < 1e-9 && last[1].abs() < 1e-9, "at rest: {last:?}");
}

#[test]
fn a_click_reaches_each_side_again_as_its_early_reflection() {
    // Without the room, a side is the click and one reflection.
    let settings = room::Settings { room_mix: 0.0, ..room::Settings::default() };
    let mut room = woken(settings);
    let out: Vec<[f32; 2]> = (0..2000).map(|n| room.tick(if n == 0 { 1.0 } else { 0.0 })).collect();
    for (side, seconds) in settings.reflection_delays.into_iter().enumerate() {
        let after = |from: usize| {
            let (at, peak) = out[from..]
                .iter()
                .enumerate()
                .map(|(n, frame)| (n + from, frame[side].abs()))
                .fold((0, 0.0), |best, now| if now.1 > best.1 { now } else { best });
            (at as f64 / 44_100.0, peak)
        };
        assert_eq!(after(0).0, 0.0, "the click itself comes first");
        // The reflection passes a 13-sample all-pass and a low-pass.
        let (at, peak) = after(500);
        assert!((at - seconds).abs() < 0.001, "side {side}: reflection at {at} s, set to {seconds} s");
        assert!(peak > 0.01 && peak < 0.2, "side {side}: reflection peak {peak}");
    }
}

#[test]
fn the_room_rings_and_dies_away() {
    let mut room = woken(room::Settings::default());
    let energy = |room: &mut Room, x: f32, frames: usize| -> f32 {
        (0..frames).map(|_| room.tick(x)).map(|[left, right]| left * left + right * right).sum()
    };
    let click = energy(&mut room, 1.0, 1);
    let early = energy(&mut room, 0.0, 22_050);
    let late = energy(&mut room, 0.0, 22_050);
    let last = energy(&mut room, 0.0, 88_200);
    assert!(click > 0.0 && early > 0.0, "the room answers a click");
    assert!(late < 0.05 * early, "it falls: {early} then {late}");
    assert!(last < 1e-4 * early, "and dies away: {last}");
}

/// The reference's own string signal and bow, the first 0.4 s of an A4 at a steady
/// bow, with the dry signal its chain made of them: per tick the row of
/// [`Input::to_row`], then the reference's dry sample
const RECORDED: &[u8] = include_bytes!("../../../fixtures/violin/steady_a4_chain.f32");

#[test]
fn the_chain_follows_the_recorded_one_window_by_window() {
    const WINDOW: usize = 2205;
    let floats: Vec<f32> = RECORDED.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let settings = Settings::default();
    let mut chain = Chain::new(settings.chain, settings.open_strings(), 1);
    let (mut ours, mut theirs) = (Vec::new(), Vec::new());
    for row in floats.chunks_exact(Input::COLUMNS + 1) {
        let (inputs, recorded) = row.split_at(Input::COLUMNS);
        ours.push(chain.tick(&Input::from_row(inputs.try_into().expect("a row of inputs"))));
        theirs.push(recorded[0]);
    }
    let level = |x: &[f32]| 10.0 * (x.iter().map(|v| f64::from(v * v)).sum::<f64>() / x.len() as f64).log10();
    let windows = ours.chunks_exact(WINDOW).zip(theirs.chunks_exact(WINDOW));
    assert_eq!(windows.len(), 8);
    for (i, (ours, theirs)) in windows.enumerate() {
        // The first 50 ms are mostly hiss, whose draws are our own.
        let allowed = if i == 0 { 1.5 } else { 0.3 };
        let (ours, theirs) = (level(ours), level(theirs));
        assert!((ours - theirs).abs() < allowed, "window {i}: {ours:.2} dB against {theirs:.2} dB");
    }
}
