//! A slot's settings as a pipe reads them at its played key: each is the
//! slot's value combined with its curve over the key, clamped (the trial's
//! `Stop::volume`, `detune`, `noise`, `windJitter`, `chiff`,
//! `brightness`, `tremulant`).

use super::curve::{CurveReadError, held};
use dsp::math::clamp_nan_low;
use library::Curve;
use library::preset::organ::{Slot, SlotSetting};

fn added(s: &SlotSetting, key: f32) -> Result<f32, CurveReadError> {
    Ok(held(&s.per_key, key)? + s.value)
}

fn scaled(s: &SlotSetting, key: f32) -> Result<f32, CurveReadError> {
    Ok(held(&s.per_key, key)? * s.value)
}

/// The slot's settings at one key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlotSettings {
    /// Stop Volume, dB (unclamped).
    pub volume_db: f32,
    /// Detune with the temperament, cents, within ±100.
    pub detune_cents: f32,
    /// Air noise, dB, within ±9.
    pub air_noise_db: f32,
    /// Wind jitter, 0..1.
    pub wind_jitter: f32,
    /// Chiff, dB, within −50..9 (−50 is off).
    pub chiff_db: f32,
    /// Brightness, 0..1 (0.5 neutral).
    pub brightness: f32,
    /// Tremulant depth, 0..1.
    pub tremulant: f32,
}

impl SlotSettings {
    /// Reads `slot` at the played `key`, the temperament's offsets
    /// (`temperament`, cents over the key) added to the detune.
    pub fn read(slot: &Slot, temperament: &Curve, key: f32) -> Result<Self, CurveReadError> {
        let temper = held(temperament, key)?;
        let detune = (temper + slot.detune_cents.value) + held(&slot.detune_cents.per_key, key)?;
        Ok(Self {
            volume_db: added(&slot.volume_db, key)?,
            detune_cents: clamp_nan_low(detune, -100.0, 100.0),
            air_noise_db: clamp_nan_low(added(&slot.air_noise_db, key)?, -9.0, 9.0),
            wind_jitter: clamp_nan_low(scaled(&slot.wind_jitter, key)?, 0.0, 1.0),
            chiff_db: clamp_nan_low(added(&slot.chiff_db, key)?, -50.0, 9.0),
            brightness: clamp_nan_low(added(&slot.brightness, key)?, 0.0, 1.0),
            tremulant: clamp_nan_low(scaled(&slot.tremulant_depth, key)?, 0.0, 1.0),
        })
    }
}
