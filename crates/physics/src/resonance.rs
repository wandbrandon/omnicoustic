//! Per-key resonance parameters: sympathetic resonance, duplex scale,
//! blooming, and the note-record send levels that feed the harp network
//! ([`crate::soundboard`]).
//!
//! Each level is a preset scalar times a preset curve evaluated at the key
//! number (clamped at the ends).

use dsp::math::{clamp_nan_kept, lerp};

const M: u32 = 0x5bd1e995;
const SEED_MIX: u32 = 0xc84259c2;

/// MurmurHash2's mixing of one word into the running hash.
fn absorb(h: u32, word: u32) -> u32 {
    let k = word.wrapping_mul(M);
    h.wrapping_mul(M) ^ (k ^ (k >> 24)).wrapping_mul(M)
}

/// MurmurHash2's final avalanche.
fn finish(h: u32) -> u32 {
    let h = (h ^ (h >> 13)).wrapping_mul(M);
    h ^ (h >> 15)
}

/// The hash behind the Condition terms, salted per use, over two words.
pub fn condition_hash_words(instrument_seed: u32, salt: u32, first: u32, second: u32) -> u32 {
    let h = instrument_seed.wrapping_mul(M).wrapping_add(salt);
    let h = ((h >> 24) ^ h).wrapping_mul(M) ^ SEED_MIX;
    finish(absorb(absorb(h, first), second))
}

/// [`condition_hash_words`] over the condition seed and the key's raw float bits.
pub fn condition_hash(instrument_seed: u32, condition_seed: u32, key: f32, salt: u32) -> u32 {
    condition_hash_words(instrument_seed, salt, condition_seed, key.to_bits())
}

/// The same hash without the instrument seed: seed, then `salt`, then the key bits.
pub fn condition_hash_plain(condition_seed: u32, key: f32, salt: u32) -> u32 {
    let k = condition_seed.wrapping_mul(M);
    finish(absorb((k ^ (k >> 24)).wrapping_mul(M) ^ salt, key.to_bits()))
}

/// Inputs shared by the two condition-scaled levels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Condition {
    pub amount: f32,
    pub seed: u32,
    pub instrument_seed: u32,
}

/// The sympathetic level, curve·scalar times
/// fma(k, amount·u, 1) under a condition (k = 0.3 for struck bars).
pub fn sympathetic_level(scalar: f32, curve: f32, key: f32, c: Condition, struck_bars: bool) -> f32 {
    let mut level = curve * scalar;
    if c.amount != 0.0 {
        let k = if struck_bars { 0.3_f32 } else { 1.0 };
        let u = dsp::rng::unit(condition_hash(c.instrument_seed, c.seed, key, 0x3c7318cf));
        level *= k.mul_add(c.amount * u, 1.0);
    }
    level
}

/// The duplex level, curve·scalar times fma(amount, u, 1)
/// under a condition.
pub fn duplex_level(scalar: f32, curve: f32, key: f32, c: Condition) -> f32 {
    let mut level = curve * scalar;
    if c.amount != 0.0 {
        let u = dsp::rng::unit(condition_hash(c.instrument_seed, c.seed, key, 0xc9df35a3));
        level *= c.amount.mul_add(u, 1.0);
    }
    level
}

/// The Impedance scalar times its key curve, scaled under a condition `c`
/// in double by fma(0.1c, fma(u, 0.3, 0.5), 1 − 0.1c) (u the hash);
/// for u < 0.02 and c > 9 the level is first cut to (float)(level·0.3).
/// A model of struck bars takes no condition term.
pub fn impedance_level(scalar: f32, curve: f32, key: f32, c: Condition, struck_bars: bool) -> f32 {
    let level = curve * scalar;
    if c.amount == 0.0 || struck_bars {
        return level;
    }
    let u = (dsp::rng::unit(condition_hash(c.instrument_seed, c.seed, key, 0x90690bf2))) as f64;
    let (cut, tenth) = (0.3_f64, 0.1_f64);
    let base = if u < 0.02_f64 && c.amount > 9.0 { (level as f64 * cut) as f32 } else { level };
    let k = c.amount as f64 * tenth;
    (k.mul_add(u.mul_add(cut, 0.5), 1.0 - k) * base as f64) as f32
}

/// Blooming energy = clamp(scalar + curve, 0, 6).
/// The factor on a voice's second sympathetic send for strike value `s`
/// (0x1004f48dc, voice +0xf4): 1 up to `s` = 1, then rising by 2 for every
/// 0.3 above it (3 at `s` = 1.3), so a hard strike drives the second bank
/// harder.
pub fn second_send_strike_gain(s: f32) -> f32 {
    if s > 1.0 { 1.0 + 2.0 * (s - 1.0) / 0.3 } else { 1.0 }
}

pub fn blooming_energy(scalar: f32, curve: f32) -> f32 {
    clamp_nan_kept(curve + scalar, 0.0, 6.0)
}

/// Blooming inertia = clamp(scalar + curve, 0.05, 30).
pub fn blooming_inertia(scalar: f32, curve: f32) -> f32 {
    clamp_nan_kept(curve + scalar, 0.05, 30.0)
}

/// Segment and weight of `key` in the model's stored key list (ascending).
/// Returns `(i0, i1, t)`, t clamped to
/// [0, 1] (NaN kept).
pub fn key_weight(keys: &[u32], key: f32) -> Option<(usize, usize, f32)> {
    if keys.len() < 2 {
        return None;
    }
    let i0 = if keys[0] as f32 >= key {
        0
    } else if key < keys[keys.len() - 1] as f32 {
        let mut i = 0;
        while (keys[i + 1] as f32) < key {
            i += 1;
        }
        i
    } else {
        keys.len() - 2
    };
    let i1 = i0 + 1;
    let (a, b) = (keys[i0] as f32, keys[i1] as f32);
    if !(a < b) {
        // The source aborts here.
        return None;
    }
    let t = (key - a) / (b - a);
    let t = if t < 0.0 { 0.0 } else { t };
    Some((i0, i1, if t > 1.0 { 1.0 } else { t }))
}

/// Linear interpolation of model values by key: fma(1 − t, v0, t·v1).
pub fn key_lerp(values: &[f32], w: (usize, usize, f32)) -> Option<f32> {
    let (i0, i1, t) = w;
    Some(lerp(*values.get(i0)?, *values.get(i1)?, t))
}

/// Below 0 → 0, above c → c (NaN passes through), as the sends are clamped.
fn send_clamp(x: f32, c: f32) -> f32 {
    let v = if 0.0 > x { 0.0 } else { x };
    if c < v { c } else { v }
}

/// Note-record send levels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResonanceSends {
    pub sympathetic_send: f32,
    pub duplex_send: f32,
    pub second_sympathetic_send: f32,
    pub reverb_send: f32,
    /// The duplex level, clamp(d, 0, 3).
    pub(crate) duplex_level: f32,
}

/// Inputs of [`ResonanceSends::new`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SendInputs {
    pub sympathetic: f32,
    pub duplex: f32,
    /// Model tables interpolated by key.
    pub sympathetic_weight: f32,
    pub second_sympathetic_weight: f32,
    pub duplex_weight: f32,
    /// Model curve at the key.
    pub reverb_weight: f32,
    /// A model gate; 0 clears the sympathetic and duplex sends.
    pub send_gate: f32,
}

impl ResonanceSends {
    pub fn new(i: SendInputs) -> Self {
        let s = i.sympathetic;
        let mut r = Self {
            sympathetic_send: send_clamp(i.sympathetic_weight * s, 50.0),
            second_sympathetic_send: send_clamp(i.second_sympathetic_weight * s, 50.0),
            duplex_send: send_clamp(i.duplex_weight * i.duplex, 100.0),
            duplex_level: send_clamp(i.duplex, 3.0),
            reverb_send: send_clamp(i.reverb_weight * s, 10.0),
        };
        if i.send_gate == 0.0 {
            r.sympathetic_send = 0.0;
            r.duplex_send = 0.0;
            r.second_sympathetic_send = 0.0;
        }
        r
    }
}

/// Where each voice send goes. The second sympathetic send is later scaled
/// by a velocity term in the note-on stage, not translated here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendBus {
    /// The key's sympathetic send into harp bank 0, with self-cancel.
    KeySympathetic,
    /// Harp bank 1.
    Bank1,
    /// Harp bank 2.
    Bank2,
    /// The harp reverb input.
    HarpReverb,
}

impl ResonanceSends {
    pub fn routed(&self) -> [(SendBus, f32); 4] {
        [
            (SendBus::KeySympathetic, self.sympathetic_send),
            (SendBus::Bank1, self.second_sympathetic_send),
            (SendBus::Bank2, self.duplex_send),
            (SendBus::HarpReverb, self.reverb_send),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_without_condition_are_plain_products() {
        let c = Condition { amount: 0.0, seed: 7, instrument_seed: 3 };
        assert_eq!(sympathetic_level(0.5, 2.0, 40.0, c, false), 1.0);
        assert_eq!(duplex_level(0.25, 2.0, 40.0, c), 0.5);
    }

    #[test]
    fn condition_scales_by_hashed_factor_in_unit_range() {
        let c = Condition { amount: 1.0, seed: 1, instrument_seed: 2 };
        let s = sympathetic_level(1.0, 1.0, 49.0, c, false);
        assert!((1.0..2.0).contains(&s));
        let s3 = sympathetic_level(1.0, 1.0, 49.0, c, true);
        assert!((s3 - 1.0 - (s - 1.0) * 0.3).abs() < 1e-6);
        assert_ne!(condition_hash(2, 1, 49.0, 0x3c7318cf), condition_hash(2, 1, 50.0, 0x3c7318cf));
    }

    #[test]
    fn blooming_clamps() {
        assert_eq!(blooming_energy(5.0, 3.0), 6.0);
        assert_eq!(blooming_energy(-1.0, 0.5), 0.0);
        assert_eq!(blooming_inertia(0.0, 0.0), 0.05);
        assert_eq!(blooming_inertia(20.0, 20.0), 30.0);
    }

    #[test]
    fn key_weight_interpolates_and_clamps() {
        let keys = [1, 11, 21];
        assert_eq!(key_weight(&keys, 6.0), Some((0, 1, 0.5)));
        assert_eq!(key_weight(&keys, 0.0), Some((0, 1, 0.0)));
        assert_eq!(key_weight(&keys, 30.0), Some((1, 2, 1.0)));
        assert_eq!(key_lerp(&[0.0, 2.0, 4.0], (1, 2, 0.25)), Some(2.5));
    }

    #[test]
    fn sends_clamp_and_gate() {
        let i = SendInputs {
            sympathetic: 100.0,
            duplex: 5.0,
            sympathetic_weight: 1.0,
            second_sympathetic_weight: 0.1,
            duplex_weight: 1.0,
            reverb_weight: 1.0,
            send_gate: 1.0,
        };
        let s = ResonanceSends::new(i);
        assert_eq!(
            (s.sympathetic_send, s.second_sympathetic_send, s.duplex_send, s.duplex_level, s.reverb_send),
            (50.0, 10.0, 5.0, 3.0, 10.0)
        );
        let g = ResonanceSends::new(SendInputs { send_gate: 0.0, ..i });
        assert_eq!(
            (g.sympathetic_send, g.duplex_send, g.second_sympathetic_send, g.reverb_send),
            (0.0, 0.0, 0.0, 10.0)
        );
    }
}
