//! The microphone/output stage around the final mixer: which mics render,
//! how old (state < v5) per-mic mixer vectors become bus sends, the master
//! gain and the engine's internal sample rate.
//!
//! The preset's mic block holds the output mode (1..=4), the mic list, the
//! bus list `{volume dB, pan}`, the mic level and delay compensation, and
//! the head block (position, diameter cm, angle deg).
//!
//! NOT TRANSLATED here: the per-key, per-mic delays and gains that
//! turn mic positions and the sound speed into the mic signals. Those run
//! inside the voice/soundboard stage; this stage receives one mono channel
//! per active mic.

use crate::Error;
use dsp::math::{db_to_gain, gain_to_db};
use dsp::signal::ramp::Exp;
use dsp::signal::ramped::mul;
use library::preset::MicSend;
pub use physics::mic_model::MicModel;

/// One mic record.
#[derive(Clone, Debug, PartialEq)]
pub struct Mic {
    /// Mic switch.
    pub on: bool,
    /// x, y, z in metres.
    pub position: [f32; 3],
    /// Azimuth and elevation in degrees (90 / 0 before v2).
    pub azimuth: f32,
    pub elevation: f32,
    pub model: MicModel,
    /// One send per bus.
    pub sends: Vec<MicSend>,
}

/// Whether the pickup models may render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pickups {
    /// A pickup that is switched on renders.
    Allowed,
    /// No pickup renders.
    Excluded,
}
/// Indices of the mics that render. A mic renders when it is switched on or
/// when `forced == index + 1`, and its model renders
/// ([`MicModel::renders`]). The pickups additionally need
/// [`Pickups::Allowed`].
pub fn active_mics(mics: &[Mic], forced: u32, pickups: Pickups) -> Vec<usize> {
    let special_models_allowed = pickups == Pickups::Allowed;
    let mut out = Vec::new();
    for (i, m) in mics.iter().enumerate() {
        if !(m.on || forced == i as u32 + 1) {
            continue;
        }
        if m.model.renders() && (!m.model.is_pickup() || special_models_allowed) {
            out.push(i);
        }
    }
    out
}

/// The pad value for the legacy level vector, and the "Off" level of a
/// send.
pub const OFF_DB: f32 = -60.0;

/// A linear (L, R) gain pair to `(pan, gain)`: equal
/// gains (within 1e-6) give pan 0 and `r·√2`; one silent side gives ±1;
/// otherwise `g = √fma(l, l, r²)` and `pan = fma(acos(l/g), 4/π, −1)`,
/// which the source asserts lies in [−1, 1) with `g < 1000`.
///
/// # Errors
///
/// [`Error::Pan`] for a pair whose pan falls outside [−1, 1), such as
/// negative or non-finite gains; [`Error::PanGain`] for a combined gain of
/// 1000 or more.
pub fn pan_from_pair(l: f32, r: f32) -> Result<(f32, f32), Error> {
    if (r - l).abs() < 1.0e-6_f32 {
        return Ok((0.0, r * std::f32::consts::SQRT_2));
    }
    if l == 0.0 {
        return Ok((1.0, r));
    }
    if r == 0.0 {
        return Ok((-1.0, l));
    }
    let e = l.mul_add(l, r * r);
    let g = e.sqrt();
    let pan = (l / g).acos().mul_add(1.2732395_f32, -1.0);
    if !(-1.0..1.0).contains(&pan) {
        return Err(Error::Pan(pan));
    }
    if e < 0.0 || 1000.0 <= g {
        return Err(Error::PanGain(g));
    }
    Ok((pan, g))
}

/// The send level with the floor the caller passes (−60):
/// `max(20 log10 g, floor)`, or `max(floor, -1000)` for a zero gain.
pub fn level_db(g: f32, floor: f32) -> f32 {
    if g != 0.0 {
        let db = gain_to_db(g);
        if floor <= db { db } else { floor }
    } else if floor <= -1000.0 {
        -1000.0
    } else {
        floor
    }
}

/// The per-channel gain rule: `<= -60 dB` is silence, 0 dB
/// is exactly 1.
fn legacy_gain(db: f32) -> f32 {
    if OFF_DB >= db {
        0.0
    } else if db == 0.0 {
        1.0
    } else {
        db_to_gain(db)
    }
}

/// The state < v5 branch. `levels`, `delays` and `inverts`
/// hold one value per legacy output channel. They are padded to an even
/// length (levels with -60 dB, the others with 0), paired into stereo buses
/// and converted to sends. Trailing sends that are exactly
/// `{-60 dB, pan 0, no delay, no flags}` are dropped while more than one
/// remains. Returns `Err` where the source asserts (see
/// [`pan_from_pair`]).
///
/// # Errors
///
/// [`Error::MicSend`], naming the send whose pair of levels [`pan_from_pair`]
/// refuses.
pub fn legacy_sends(levels: &[f32], delays: &[f32], inverts: &[u32]) -> Result<Vec<MicSend>, Error> {
    let n = (levels.len() + 1) & !1;
    let lv = |i: usize| levels.get(i).copied().unwrap_or(OFF_DB);
    let dl = |i: usize| delays.get(i).copied().unwrap_or(0.0);
    let iv = |i: usize| inverts.get(i).copied().unwrap_or(0);
    let mut out = Vec::with_capacity(n / 2);
    for b in 0..n / 2 {
        let (pan, g) = pan_from_pair(legacy_gain(lv(2 * b)), legacy_gain(lv(2 * b + 1)))
            .map_err(|e| Error::MicSend { send: b, source: Box::new(e) })?;
        out.push(MicSend {
            level_db: level_db(g, OFF_DB),
            pan,
            delay_l: dl(2 * b),
            delay_r: dl(2 * b + 1),
            invert_l: iv(2 * b) != 0,
            invert_r: iv(2 * b + 1) != 0,
            solo: false,
            mute: false,
        });
    }
    let off = MicSend { level_db: OFF_DB, ..MicSend::default() };
    while out.len() > 1 && out.last() == Some(&off) {
        out.pop();
    }
    Ok(out)
}

/// The global output gain in dB: `post_effect_gain_db + model_gain_db[index] + volume_db`.
/// * `volume_db`: parameter "volume".
/// * `post_effect_gain_db`: "Post Effect Gain" (read from state v53 on;
///   older states keep the default).
/// * `model_gain_db`: two entries, indexed by `index` (0 or 1).
/// * `protection_ok`: a stored licence flag equals 1. Otherwise 90 dB is
///   subtracted.
///
/// # Errors
///
/// [`Error::ModelGainIndex`] when `index` is not 0 or 1.
pub fn master_gain_db(
    volume_db: f32,
    post_effect_gain_db: f32,
    model_gain_db: [f32; 2],
    index: u32,
    protection_ok: bool,
) -> Result<f32, Error> {
    let m = *model_gain_db.get(index as usize).ok_or(Error::ModelGainIndex(index))?;
    let g = post_effect_gain_db + m + volume_db;
    Ok(if protection_ok { g } else { g - 90.0 })
}

/// Scales every channel by the master gain (an [`Exp`] ramp, see
/// `crate::ramped`), one step per frame; a settled gain
/// scales the whole buffer at once, and not at all when it is 1.
pub fn apply_gain(g: &mut Exp, buf: &mut [Vec<f32>]) {
    mul(buf, g);
}

/// How the master gain reaches a new target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GainChange {
    /// At once.
    Immediate,
    /// Over a time that grows with the distance.
    Ramped,
}
/// The new target of the master gain is `db_to_gain(G) * extra`. The ramp lasts `min(1, max(0.03, |fma(log10 cur, −20,
/// G)| / 600))` seconds (`cur` floored at 1e-6), and 0 for
/// [`GainChange::Immediate`].
///
/// # Errors
///
/// [`Error::GainNotFinite`] when the new target or the current gain is not
/// finite; [`Error::GainOutOfRange`] when the target is beyond ±1e20.
pub fn master_gain_update(
    g: &mut Exp,
    gain_db: f32,
    extra: f32,
    sample_rate: f32,
    change: GainChange,
) -> Result<(), Error> {
    let immediate = change == GainChange::Immediate;
    let cur = g.value.max(1.0e-6_f32);
    let secs = if immediate {
        0.0
    } else {
        let s = cur.log10().mul_add(-20.0, gain_db).abs() / 600.0;
        let s = if 0.03 <= s { s } else { 0.03_f32 };
        if 1.0 <= s { 1.0 } else { s }
    };
    let target = db_to_gain(gain_db) * extra;
    // The source asserts on these.
    if !(target.is_finite() && g.value.is_finite()) {
        return Err(Error::GainNotFinite);
    }
    if !((target as f64) > -1.0e20 && (target as f64) < 1.0e20) {
        return Err(Error::GainOutOfRange);
    }
    g.set(target, secs * sample_rate);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pan_pairs_match_the_source_branches() {
        assert_eq!(pan_from_pair(1.0, 0.0).unwrap(), (-1.0, 1.0));
        assert_eq!(pan_from_pair(0.0, 0.5).unwrap(), (1.0, 0.5));
        let (p, g) = pan_from_pair(0.5, 0.5).unwrap();
        assert_eq!(p, 0.0);
        assert!((g - 0.5 * 2f32.sqrt()).abs() < 1e-6);
        let (p, g) = pan_from_pair(0.3, 0.4).unwrap();
        assert!((g - 0.5).abs() < 1e-6);
        // Inverse of the final mixer's pan law.
        let a = (p + 1.0) * std::f32::consts::FRAC_PI_4;
        assert!((g * a.cos() - 0.3).abs() < 1e-5 && (g * a.sin() - 0.4).abs() < 1e-5);
    }

    #[test]
    fn legacy_conversion_drops_off_buses() {
        let s = legacy_sends(&[2.0, -96.0, -96.0, -96.0, -96.0], &[0.0; 5], &[0; 5]).unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].pan, -1.0);
        assert!((s[0].level_db - 2.0).abs() < 1e-4);
        let s = legacy_sends(&[-12.0, -12.0, -60.0, -60.0, -60.0], &[0.0; 5], &[0; 5]).unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].pan, 0.0);
        // Equal channels: gain * sqrt2 -> -12 dB + 3.01 dB.
        assert!((s[0].level_db + 8.9897).abs() < 1e-3, "{}", s[0].level_db);
        // A non-trailing silent bus is kept.
        let s = legacy_sends(&[-96.0, -96.0, 0.0, -96.0], &[0.0; 4], &[0; 4]).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].level_db, OFF_DB);
    }

    #[test]
    fn mic_selection_rules() {
        let mk = |on, model| Mic {
            on,
            position: [0.0; 3],
            azimuth: 90.0,
            elevation: 0.0,
            model: MicModel(model),
            sends: vec![],
        };
        let mics = vec![mk(false, 0), mk(true, 10000), mk(true, 10001), mk(true, 10003), mk(true, 5000)];
        assert_eq!(active_mics(&mics, 0, crate::microphones::Pickups::Excluded), vec![3]);
        assert_eq!(active_mics(&mics, 1, crate::microphones::Pickups::Allowed), vec![0, 2, 3]);
    }

    #[test]
    fn master_gain_formula_and_ramp() {
        assert_eq!(master_gain_db(0.0, 0.0, [-10.0, -9.0], 0, true).unwrap(), -10.0);
        assert_eq!(master_gain_db(0.0, 0.0, [-10.0, -9.0], 1, false).unwrap(), -99.0);
        assert!(master_gain_db(0.0, 0.0, [-10.0, -9.0], 2, true).is_err());
        let mut g = Exp::new(1.0);
        master_gain_update(&mut g, -10.0, 1.0, 48000.0, crate::microphones::GainChange::Ramped).unwrap();
        // |-10 - 0| / 600 s < 0.03 s -> 1440 samples.
        let mut buf = vec![vec![1.0f32; 2000]; 2];
        apply_gain(&mut g, &mut buf);
        let t = 10f32.powf(-0.5);
        assert!(buf[0][1] < 1.0 && buf[0][1] > t);
        assert!((buf[0][1500] - t).abs() < 1e-6);
        assert!(buf[0].windows(2).all(|w| w[1] <= w[0] + 1e-7));
        master_gain_update(&mut g, 0.0, 1.0, 48000.0, crate::microphones::GainChange::Immediate).unwrap();
        assert_eq!(g.value, 1.0);
    }
}
