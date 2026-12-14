//! Diagnostic voice trace: with `OMNICOUSTIC_VOICE_TRACE=FILE` set, every engine
//! block appends one line per sounding voice, `frame slot key level fading
//! age strike string bloom delta`, and every per-strike voice a line
//! `strike key input seed carry point age` (the point is the drawn,
//! fret-scaled strike point, −1 when the key's own applies; age is how long
//! the carried voice had sounded).
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

static FILE: OnceLock<Option<Mutex<std::io::BufWriter<std::fs::File>>>> = OnceLock::new();
static FRAME: AtomicU64 = AtomicU64::new(0);

pub(super) fn block(n: usize, voices: &[Box<super::Voice>]) {
    let Some(file) = FILE.get_or_init(|| {
        std::env::var_os("OMNICOUSTIC_VOICE_TRACE")
            .and_then(|p| std::fs::File::create(p).ok())
            .map(|f| Mutex::new(std::io::BufWriter::new(f)))
    }) else {
        return;
    };
    let frame = FRAME.fetch_add(n as u64, Ordering::Relaxed);
    let mut f = file.lock().unwrap_or_else(PoisonError::into_inner);
    for (slot, v) in voices.iter().enumerate().filter(|(_, v)| v.is_live()) {
        let _ = writeln!(
            f,
            "{frame} {slot} {} {:.5} {} {} {:.4} {} {:.4} {:.4}",
            v.key,
            v.level,
            v.fade.is_some() as u8,
            v.samples,
            v.strike,
            v.string.map_or(-1, |s| s as i32),
            v.bloom_value,
            v.bloom_delta
        );
    }
    let _ = f.flush();
}

/// With `OMNICOUSTIC_PLANE_DIR=DIR` (and `OMNICOUSTIC_PLANE_KEY`, default 60):
/// the first plane of that key's voices appended to `DIR/<point>.f32` at
/// the voice process points `entry` (the raw planes, before the voice
/// gain; plane i > 0 to `entry.<i>.f32`), `preamp` (as the pickup chain's
/// preamp receives it), `pickup` (after the pickup chain) and `fold` (each
/// plane as the voice process holds it before its quadratic term, plane
/// i > 0 to `fold.<i>`), raw little-endian f32; and `spatap.<m>`, plane 0
/// diffused for mic m before its delay, and `second.<m>`, second-source
/// channel m once the players and the noise buffer have joined, before the
/// split.
/// With `OMNICOUSTIC_PLANE_ORDER=N` only the N-th voice started (its
/// order) is dumped, to take a re-strike's voices apart.
fn plane_dir() -> &'static Option<(std::path::PathBuf, u8)> {
    static DIR: OnceLock<Option<(std::path::PathBuf, u8)>> = OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var_os("OMNICOUSTIC_PLANE_DIR")
            .map(|d| (d.into(), std::env::var("OMNICOUSTIC_PLANE_KEY").ok().and_then(|k| k.parse().ok()).unwrap_or(60)))
    })
}

static VOICE: AtomicU64 = AtomicU64::new(0);

/// Whether voices must render one at a time: a voice trace or plane
/// dump is on, and it tags what it writes with the voice being rendered.
pub(super) fn sequential() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        ["OMNICOUSTIC_VOICE_TRACE", "OMNICOUSTIC_PLANE_DIR", "OMNICOUSTIC_PLANE_ORDER"]
            .iter()
            .any(|v| std::env::var_os(v).is_some())
    })
}

/// The voice being rendered (its order), for `OMNICOUSTIC_PLANE_ORDER`.
pub(super) fn set_voice(order: u64) {
    VOICE.store(order, Ordering::Relaxed);
}

fn order_wanted() -> bool {
    static ORDER: OnceLock<Option<u64>> = OnceLock::new();
    ORDER
        .get_or_init(|| std::env::var("OMNICOUSTIC_PLANE_ORDER").ok().and_then(|v| v.parse().ok()))
        .is_none_or(|o| o == VOICE.load(Ordering::Relaxed))
}

/// Whether plane dumps are on for `key`.
pub(super) fn planes_wanted(key: u8) -> bool {
    plane_dir().as_ref().is_some_and(|(_, k)| *k == key) && order_wanted()
}

pub(super) fn plane(point: &str, key: u8, data: &[f32]) {
    let Some((dir, want)) = plane_dir() else { return };
    if *want != key || !order_wanted() {
        return;
    }
    let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(format!("{point}.f32"))) {
        let _ = f.write_all(&bytes);
    }
}

/// A bounce's strike before rounding (`bounce key strike velocity`).
pub(super) fn bounce(key: u8, strike: f32, velocity: f32) {
    let Some(Some(file)) = FILE.get() else { return };
    let _ = writeln!(file.lock().unwrap_or_else(PoisonError::into_inner), "bounce {key} {strike:.6} {velocity}");
}

/// A strike's input value, voice seed and carry (`strike key input seed
/// carry`).
pub(super) fn strike(key: u8, input: f32, seed: u32, carry: physics::note_on::Carry, point: Option<f32>) {
    let Some(Some(file)) = FILE.get() else { return };
    let _ = writeln!(
        file.lock().unwrap_or_else(PoisonError::into_inner),
        "strike {key} {input:?} {seed} {:?} {:?} {:?}",
        carry.amount(),
        point.unwrap_or(-1.0),
        carry.age().unwrap_or(0.0)
    );
}
