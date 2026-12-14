//! Voice lifecycle inputs of one key: the damper fields, the damping
//! duration (before its floor) and the maximum age. Arithmetic:
//! `physics::lifecycle`.
use crate::Error;
use crate::note::CurveRead;
use library::preset::DiatonicSwitch;
use library::{Instrument, Preset};
use physics::lifecycle::{self as lc, KeyDamperConfig};

/// Lifecycle inputs of one key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct KeyLifecycle {
    pub(crate) damper: KeyDamperConfig,
    /// Seconds, before the caller raises it to a floor of 2 / f₀ (f₀ the
    /// fundamental).
    pub(crate) damping_time: f32,
    pub(crate) max_seconds: f32,
    /// Seconds: the per-key factor of the damping duration, which the caller
    /// floors the same way.
    pub(crate) restrike_fade: f32,
}

/// `key` is the MIDI key, which is also the record pitch.
pub(crate) fn key_lifecycle(inst: &Instrument, preset: &Preset, key: u8) -> Result<KeyLifecycle, Error> {
    let pitch = key as f32;
    let dampers = &inst.dampers;
    let damper = KeyDamperConfig {
        has_damper: lc::has_damper(pitch, lc::last_damper_override(preset.dampers.last_damper), dampers.last_damper),
        mute_offset: preset.dampers.mute_per_key.clamped(pitch, "mute")?,
        buff_offset: dampers.buff_offset.clamped(pitch, "damper buff offset")?,
        fall_min: dampers.fall_min.clamped(pitch, "damper fall min")?,
        fall_max: dampers.fall_max.clamped(pitch, "damper fall max")?,
        level_shape: dampers.level_shape.clamped(pitch, "damper level shape")?,
    };
    // The per-key table is indexed by round(pitch) − 1.
    let per_key =
        *dampers.key_damping_time.get((pitch.round() as usize).wrapping_sub(1)).ok_or(Error::KeyDampingTime(key))?;
    let duration = lc::damping_duration(
        preset.noises.on,
        preset.dampers.damping_duration,
        preset.dampers.damping_duration_per_key.clamped(pitch, "damping duration")?,
        per_key,
        // The keyswitches switch the condition term off here.
        (preset.guitar.diatonic_switch != DiatonicSwitch::Keyswitches).then(|| (crate::note::condition(preset), pitch)),
    );
    Ok(KeyLifecycle {
        damper,
        damping_time: duration,
        max_seconds: lc::record_max_seconds(pitch, dampers.max_voice_seconds[0], dampers.max_voice_seconds[1]),
        restrike_fade: per_key,
    })
}
