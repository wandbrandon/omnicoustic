//! Damper noise of one key.
//! * Level: when the damper-noise switch is on and the key is damped,
//!   dB = clamp(offset + curve(pitch), −100, 24), plus the condition term
//!   min(amount, 10)·u (u the condition hash in [0, 1), fused multiply-add);
//!   from −90 dB up the level is 10^(dB/20) (1 at 0 dB) times a model gain
//!   curve, else 0.
//! * Knee and minimum fall time: model curves at the key.
//! * Equaliser: nine model-curve components as a high-pass, a low shelf and
//!   a high shelf.
//! * Model kinds 1 and 5 have no damper noise.
use crate::Error;
use crate::note::CurveRead;
use dsp::design::eq::BandKind;
use dsp::math::db_to_gain;
use library::{Curve, Instrument, Preset};
use physics::resonance::{Condition, condition_hash};

/// The inputs `engine::DamperNoiseConfig` takes, plain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DamperNoise {
    pub level: f32,
    pub knee: f32,
    pub(crate) fall_min: f32,
    pub(crate) bands: [(BandKind, f32, f32, f32); 3],
}

/// The damper noise level for every model kind; the damper drop also scales
/// by it. `has_damper` is `physics::lifecycle::has_damper`.
pub(crate) fn damper_level(inst: &Instrument, preset: &Preset, pitch: f32, has_damper: bool) -> Result<f32, Error> {
    let noises = &preset.noises;
    if !noises.on || !has_damper {
        return Ok(0.0);
    }
    let gain = &inst.dampers.noise.level;
    level(noises.damper_noise, &noises.damper_noise_per_key, crate::note::condition(preset), gain, pitch)
}

/// The level past the switch and damper tests: dB offset, dB curve, condition
/// and gain curve.
fn level(offset: f32, db: &Curve, c: Condition, gain: &Curve, pitch: f32) -> Result<f32, Error> {
    let at = |s: &Curve| s.clamped(pitch, "damper level curve");
    let mut db = (offset + at(db)?).max(-100.0).min(24.0);
    if c.amount != 0.0 {
        let u = condition_hash(c.instrument_seed, c.seed, pitch, 0xa2fe3f85) as f32 / 4.2949673e9;
        db = c.amount.min(10.0).mul_add(u, db);
    }
    if db < -90.0 {
        return Ok(0.0);
    }
    let level = db_to_gain(db);
    Ok(level * at(gain)?)
}

/// The damper noise of the key at `pitch` (MIDI key), or `None` when silent.
pub(crate) fn damper_noise(
    inst: &Instrument,
    preset: &Preset,
    pitch: f32,
    has_damper: bool,
) -> Result<Option<DamperNoise>, Error> {
    // The electric pianos have none.
    if inst.kind.is_electric_piano() {
        return Ok(None);
    }
    let level = damper_level(inst, preset, pitch, has_damper)?;
    if level == 0.0 {
        return Ok(None);
    }
    let noise = &inst.dampers.noise;
    let eq = noise.equalizer.row_or_empty(pitch, "damper noise equalizer")?;
    if eq.len() != 9 {
        return Err("damper noise equalizer must have nine components".into());
    }
    let band = |k: BandKind, i: usize| (k, eq[i], eq[i + 1], eq[i + 2]);
    Ok(Some(DamperNoise {
        level,
        knee: noise.knee.clamped(pitch, "damper noise knee")?,
        fall_min: inst.dampers.fall_min.clamped(pitch, "damper fall min")?,
        bands: [band(BandKind::HighPass, 0), band(BandKind::LowShelf, 3), band(BandKind::HighShelf, 6)],
    }))
}
