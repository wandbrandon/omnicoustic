//! A preset's settings by name: each scalar setting the app, the plugin and
//! the host address by its identifier (`unison`, `hammer_hardness`), the
//! field it is, and what the parameter table ([`params`]) says about it:
//! display name, kind, range, default and display text.
//!
//! Choices and switches read and take whole numbers (a switch 0 or 1, a
//! choice its number); an optional value reads 0 when it is off, and 0 (or
//! less) switches it off.
use crate::Preset;
use crate::error::ParameterError;
use crate::preset::{DiatonicSwitch, GuitarLegato};
use params::ParamRef;
use std::sync::OnceLock;

pub mod effects;
pub mod organ;
pub mod table;

/// How a parameter takes values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Continuous,
    /// Whole numbers: a choice or a count.
    Integer,
    /// 0 or 1.
    Switch,
}

/// A parameter of a preset: its value, and what the table says about it.
#[derive(Debug, Clone, PartialEq)]
pub struct Parameter {
    pub identifier: &'static str,
    /// Display name, e.g. `"Hammer Hardness Piano"`.
    pub name: String,
    pub kind: Kind,
    pub value: f32,
    /// The value as the UI shows it, with its unit.
    pub text: String,
    /// The table's range; unbounded when it gives none.
    pub min: f32,
    pub max: f32,
    pub default: f32,
}

/// One field of the preset, by identifier.
#[derive(Clone, Copy)]
struct Field {
    identifier: &'static str,
    get: fn(&Preset) -> f32,
    set: fn(&mut Preset, f32),
    /// The default, given the table's.
    default: fn(f32) -> f32,
}

/// A preset field read and written as a parameter's number.
trait Value: Sized {
    fn number(&self) -> f32;
    fn from_number(v: f32) -> Self;
    /// The default, given the table's.
    fn default(table: f32) -> f32 {
        table
    }
}

impl Value for f32 {
    fn number(&self) -> f32 {
        *self
    }
    fn from_number(v: f32) -> Self {
        v
    }
}

impl Value for u32 {
    fn number(&self) -> f32 {
        *self as f32
    }
    fn from_number(v: f32) -> Self {
        v as u32
    }
}

impl Value for i32 {
    fn number(&self) -> f32 {
        *self as f32
    }
    fn from_number(v: f32) -> Self {
        v as i32
    }
}

impl Value for bool {
    fn number(&self) -> f32 {
        u32::from(*self) as f32
    }
    fn from_number(v: f32) -> Self {
        v != 0.0
    }
}

/// An optional value is off by default.
impl Value for Option<f32> {
    fn number(&self) -> f32 {
        self.unwrap_or(0.0)
    }
    fn from_number(v: f32) -> Self {
        (v > 0.0).then_some(v)
    }
    fn default(_: f32) -> f32 {
        0.0
    }
}

impl Value for DiatonicSwitch {
    fn number(&self) -> f32 {
        match self {
            DiatonicSwitch::Off => 0.0,
            DiatonicSwitch::Pedals => 1.0,
            DiatonicSwitch::Keyswitches => 2.0,
        }
    }
    fn from_number(v: f32) -> Self {
        match v as u32 {
            1 => DiatonicSwitch::Pedals,
            2 => DiatonicSwitch::Keyswitches,
            _ => DiatonicSwitch::Off,
        }
    }
}

impl Value for GuitarLegato {
    fn number(&self) -> f32 {
        match self {
            GuitarLegato::Off => 0.0,
            GuitarLegato::Near => 1.0,
            GuitarLegato::Tapping => 2.0,
        }
    }
    fn from_number(v: f32) -> Self {
        match v as u32 {
            0 => GuitarLegato::Off,
            1 => GuitarLegato::Near,
            _ => GuitarLegato::Tapping,
        }
    }
}

/// The default of a field's type, given the table's.
fn default_of<T: Value>(_field: fn(&Preset) -> &T, table: f32) -> f32 {
    T::default(table)
}

/// The field each identifier names, in the table's order.
macro_rules! fields {
    ($($identifier:literal => $first:ident $(.$rest:ident)*,)*) => {
        const FIELDS: &[Field] = &[$(Field {
            identifier: $identifier,
            get: |p| Value::number(&p.$first$(.$rest)*),
            set: |p, v| p.$first$(.$rest)* = Value::from_number(v),
            default: |table| default_of(|p| &p.$first$(.$rest)*, table),
        }),*];
    };
}

fields! {
    "reversed_sustain" => pedals.reversed_sustain,
    "volume" => output.volume_db,
    "post_effect_gain" => output.post_effect_gain_db,
    "stereo_width" => microphones.stereo_width,
    "diapason" => tuning.diapason,
    "octave_stretching" => tuning.octave_stretching,
    "stretch_tuning_roughness" => tuning.stretch_tuning_roughness,
    "unison" => tuning.unison,
    "unison_balance" => tuning.unison_balance,
    "smear" => tuning.smear,
    "direct_sound" => tuning.direct_sound,
    "condition" => condition.amount,
    "condition_seed" => condition.seed,
    "virtuosity" => guitar.virtuosity,
    "hammer_hardness_piano" => hammer.hardness_piano,
    "hammer_hardness_mezzo" => hammer.hardness_mezzo,
    "hammer_hardness_forte" => hammer.hardness_forte,
    "hammer_hardness" => hammer.hardness,
    "hammer_noise" => hammer.noise,
    "strike_point" => hammer.strike_point,
    "hammer_tone" => hammer.tone,
    "pinch_harmonic_point" => guitar.pinch_harmonic_point,
    "character" => hammer.character,
    "blooming_energy" => bloom.energy,
    "blooming_inertia" => bloom.inertia,
    "pickup_symmetry" => pickups.symmetry,
    "pickup_distance" => pickups.distance,
    "clavinet_low_mic" => pickups.clavinet_low,
    "clavinet_high_mic" => pickups.clavinet_high,
    "soft_level" => pedals.soft_level,
    "impedance" => soundboard.impedance,
    "impedance_cutoff" => soundboard.cutoff,
    "q_factor" => soundboard.q_factor,
    "string_length" => strings.length,
    "sympathetic_resonance" => strings.sympathetic_resonance,
    "duplex_scale_resonance" => strings.duplex_resonance,
    "quadratic_effect" => strings.quadratic_effect,
    "dynamics" => dynamics.range_db,
    "sound_speed" => microphones.sound_speed,
    "lid_position" => soundboard.lid_position,
    "lid" => soundboard.lid,
    "action_noises_switch" => noises.on,
    "hammer_tine_noise" => pickups.hammer_tine_noise,
    "damper_noise" => noises.damper_noise,
    "felt_thickness" => celeste.felt_thickness,
    "damper_position" => dampers.position,
    "last_damper" => dampers.last_damper,
    "mute" => dampers.mute,
    "attack_envelope" => dynamics.attack,
    "bounce_envelope" => bounce.envelope,
    "pedal_noise" => noises.pedal_noise,
    "key_release_noise" => noises.key_release_noise,
    "damping_duration" => dampers.damping_duration,
    "diatonic_mode_switch" => guitar.diatonic_switch,
    "keyboard_range_switch" => keys.keyboard_range,
    "guitar_easy_fingering" => guitar.easy_fingering,
    "guitar_legato" => guitar.legato,
    "guitar_body" => guitar.body,
    "reverb_switch" => reverb.on,
    "reverb_duration" => reverb.duration,
    "reverb_mix" => reverb.mix_db,
    "room_dimensions" => reverb.size,
    "reverb_pre_delay" => reverb.pre_delay,
    "reverb_early_reflections" => reverb.early_reflections_db,
    "reverb_tone" => reverb.tone,
    "reverb_highpass_cutoff" => reverb.highpass_hz,
    "bounce_switch" => bounce.on,
    "bounce_delay" => bounce.delay_ms,
    "bounce_sync" => bounce.sync,
    "bounce_sync_speed" => bounce.sync_speed,
    "bounce_velocity_sensitivity" => bounce.velocity_sensitivity,
    "bounce_delay_loss" => bounce.delay_loss,
    "bounce_velocity_loss" => bounce.velocity_loss,
    "bounce_humanization" => bounce.humanization,
    "limiter_switch" => output.limiter.on,
    "limiter_sharpness" => output.limiter.sharpness,
    "limiter_threshold" => output.limiter.threshold_db,
    "limiter_gain" => output.limiter.gain_db,
    "nfx_lfo_shape" => note_effects.lfo_shape,
    "nfx_lfo_skew" => note_effects.lfo_skew,
    "nfx_lfo_rate" => note_effects.lfo_rate,
    "nfx_lfo_phase" => note_effects.lfo_phase,
    "nfx_lfo_phase_locked" => note_effects.lfo_phase_locked,
    "nfx_onset_duration" => note_effects.onset_duration,
    "nfx_vibrato" => note_effects.vibrato,
    "nfx_vibrato_offset" => note_effects.vibrato_offset,
    "nfx_tremolo_depth" => note_effects.tremolo_depth,
    "nfx_tremolo_phase" => note_effects.tremolo_phase,
    "nfx_monophonic" => note_effects.monophonic,
    "nfx_monophonic_legato" => note_effects.monophonic_legato,
    "nfx_monophonic_portamento" => note_effects.portamento,
    "nfx_monophonic_portamento_constant_rate" => note_effects.portamento_constant_rate,
    "wall_distance" => soundboard.wall_distance,
    "equalizer_switch" => hammer.equalizer_on,
    "velocity_offset" => dynamics.velocity_offset,
    "damper_velocity_threshold" => dampers.velocity_threshold,
}

/// What the table says about a field.
struct Described {
    reference: ParamRef,
    name: String,
    kind: Kind,
    min: f32,
    max: f32,
    default: f32,
}

impl Described {
    fn of(field: &Field) -> Self {
        let reference = params::state_fields::STATE_FIELDS
            .iter()
            .map(|&(id, _, _)| ParamRef::root(id))
            .find(|r| r.identifier() == field.identifier)
            .unwrap_or_else(|| panic!("{} is in the parameter table", field.identifier));
        let kind = match reference.state_field() {
            Some((_, 1)) => Kind::Continuous,
            Some((_, 2)) => Kind::Integer,
            Some((_, 3)) => Kind::Switch,
            other => panic!("{} is a scalar parameter, not {other:?}", field.identifier),
        };
        let slot = reference.slot();
        let (min, max) =
            slot.and_then(|s| s.interpolator().ok()).map_or((f32::NEG_INFINITY, f32::INFINITY), |i| (i.min(), i.max()));
        let default = (field.default)(slot.map_or(0.0, |s| s.default));
        Described { name: reference.display_name(None), reference, kind, min, max, default }
    }
}

/// Every field, described.
fn described() -> &'static [(Field, Described)] {
    static ALL: OnceLock<Vec<(Field, Described)>> = OnceLock::new();
    ALL.get_or_init(|| FIELDS.iter().map(|f| (*f, Described::of(f))).collect())
}

fn find(identifier: &str) -> Result<&'static (Field, Described), ParameterError> {
    described()
        .iter()
        .find(|(f, _)| f.identifier == identifier)
        .ok_or_else(|| ParameterError::Unknown(identifier.to_owned()))
}

fn parameter(preset: &Preset, (field, d): &(Field, Described)) -> Parameter {
    let value = (field.get)(preset);
    Parameter {
        identifier: field.identifier,
        name: d.name.clone(),
        kind: d.kind,
        value,
        text: params::format_value(&d.reference, value as f64, params::format::UnitText::Shown),
        min: d.min,
        max: d.max,
        default: d.default,
    }
}

impl Preset {
    /// Every scalar parameter, in the table's order.
    pub fn parameters(&self) -> Vec<Parameter> {
        described().iter().map(|p| parameter(self, p)).collect()
    }

    /// The scalar parameter `identifier`, with its value and range.
    ///
    /// # Errors
    ///
    /// [`ParameterError::Unknown`] for an identifier that is not one of the scalar parameters.
    pub fn parameter(&self, identifier: &str) -> Result<Parameter, ParameterError> {
        find(identifier).map(|p| parameter(self, p))
    }

    /// The value of the scalar parameter `identifier`.
    ///
    /// # Errors
    ///
    /// [`ParameterError::Unknown`] for an identifier that is not one of the scalar parameters.
    pub fn get(&self, identifier: &str) -> Result<f32, ParameterError> {
        find(identifier).map(|(f, _)| (f.get)(self))
    }

    /// Sets a scalar parameter. Values outside the table's range are
    /// rejected; integer and switch parameters take whole numbers.
    ///
    /// # Errors
    ///
    /// [`ParameterError::Unknown`] for an identifier that is not one of the scalar parameters,
    /// [`ParameterError::OutOfRange`] for a value that is not finite or lies outside the
    /// parameter's range, and [`ParameterError::NotWhole`] for a fraction or a negative number
    /// given to an integer or switch parameter.
    pub fn set(&mut self, identifier: &str, value: f32) -> Result<&mut Self, ParameterError> {
        let (field, d) = find(identifier)?;
        if !value.is_finite() || value < d.min || value > d.max {
            return Err(ParameterError::OutOfRange { identifier: field.identifier, value, min: d.min, max: d.max });
        }
        if d.kind != Kind::Continuous && (value.fract() != 0.0 || value < 0.0) {
            return Err(ParameterError::NotWhole { identifier: field.identifier, value });
        }
        (field.set)(self, value);
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every identifier is a scalar parameter of the table, once.
    #[test]
    fn every_field_is_a_table_parameter() {
        let all = described();
        assert_eq!(all.len(), 96);
        let mut ids: Vec<&str> = all.iter().map(|(f, _)| f.identifier).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all.len(), "identifiers are unique");
        let threshold = &find("damper_velocity_threshold").unwrap().1;
        assert_eq!((threshold.kind, threshold.default), (Kind::Continuous, 0.0), "off by default");
        assert_eq!(find("lid").unwrap().1.kind, Kind::Integer);
    }
}
