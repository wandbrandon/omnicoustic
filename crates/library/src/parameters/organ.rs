//! An organ preset's scalar settings by name. Those an organ has in common
//! with the keyed instruments (its volume, diapason, room and limiter) go by
//! the same identifiers and take the same table's ranges and wording; the
//! organ's own are described here: its noises and temperament, each
//! tremulant's motion, each keyboard's division, and the voicing of each
//! stop.
use super::Parameter;
use super::table::{self, Own};
use crate::error::ParameterError;
use crate::preset::organ::{Division, OrganPreset, Slot, Temperament, Tremulant};
use std::sync::LazyLock;

/// One field of the organ preset.
type Field = table::Field<OrganPreset>;

/// A field the keyed instruments' table describes.
macro_rules! shared {
    ($identifier:literal, $first:ident $(.$rest:ident)*) => {
        Field {
            identifier: $identifier,
            get: Box::new(|p| Some(super::Value::number(&p.$first$(.$rest)*))),
            set: Box::new(|p, v| p.$first$(.$rest)* = super::Value::from_number(v)),
            own: None,
        }
    };
}

/// How one number of a part is read and written.
type Access<T> = (fn(&T) -> f32, fn(&mut T, f32));

/// The [`Access`] of a field of a part.
macro_rules! access {
    ($part:ty, $($field:ident).+) => {
        (|part: &$part| part.$($field).+, |part: &mut $part, value: f32| part.$($field).+ = value)
    };
}

/// The tremulants a console has at most, its keyboards, and the stop slots
/// of a keyboard: the parts the numbered settings below are made for.
const TREMULANTS: usize = 4;
const KEYBOARDS: usize = 4;
const SLOTS: usize = 20;

/// The keyboards as the settings name them, the pedalboard first.
const KEYBOARD_NAMES: [&str; KEYBOARDS] = ["Pedal", "Manual I", "Manual II", "Manual III"];

/// The temperaments, in the order of [`Temperament::ALL`].
const TEMPERAMENTS: [&str; 14] = [
    "Equal",
    "Pythagorean",
    "Zarlino",
    "Meantone 1/4 comma",
    "Well temperament",
    "Werckmeister III",
    "Kirnberger III",
    "Silbermann 1/6 comma",
    "Rousseau d'Alembert",
    "Rameau",
    "Flat",
    "Vallotti",
    "Cavaillé-Coll 1/9 comma",
    "Cavaillé-Coll 1/10 comma",
];

/// A setting of the tremulant numbered `index`.
fn tremulant(
    index: usize,
    part: &str,
    name: &str,
    range: (f32, f32),
    unit: &'static str,
    (get, set): Access<Tremulant>,
) -> Field {
    Field {
        identifier: format!("tremulant_{}_{part}", index + 1).leak(),
        get: Box::new(move |p| p.tremulants.get(index).map(get)),
        set: Box::new(move |p, v| {
            if let Some(tremulant) = p.tremulants.get_mut(index) {
                set(tremulant, v);
            }
        }),
        own: Some(Own::new(format!("Tremulant {} {name}", index + 1), range, 0.0, unit)),
    }
}

/// A setting of the division of `keyboard`: all its stops together.
fn division(
    keyboard: usize,
    part: &str,
    name: &str,
    range: (f32, f32),
    unit: &'static str,
    (get, set): Access<Division>,
) -> Field {
    Field {
        identifier: format!("keyboard_{keyboard}_{part}").leak(),
        get: Box::new(move |p| p.divisions.get(keyboard).map(get)),
        set: Box::new(move |p, v| {
            if let Some(division) = p.divisions.get_mut(keyboard) {
                set(division, v);
            }
        }),
        own: Some(Own::new(format!("{} {name}", KEYBOARD_NAMES[keyboard]), range, 0.0, unit)),
    }
}

/// A voicing setting of the stop in `slot` of `keyboard`: none while the
/// slot is empty.
fn stop(
    (keyboard, slot): (usize, usize),
    part: &str,
    name: &str,
    range: (f32, f32),
    default: f32,
    unit: &'static str,
    (get, set): Access<Slot>,
) -> Field {
    let placed = move |p: &OrganPreset| {
        p.keyboards.get(keyboard).and_then(|k| k.slots.get(slot)).filter(|s| s.stop.is_some()).map(get)
    };
    Field {
        identifier: stop_identifier(keyboard, slot, part).leak(),
        get: Box::new(placed),
        set: Box::new(move |p, v| {
            if let Some(slot) = p.keyboards.get_mut(keyboard).and_then(|k| k.slots.get_mut(slot)) {
                set(slot, v);
            }
        }),
        own: Some(Own::new(format!("Stop {name}"), range, default, unit)),
    }
}

/// The identifier of a stop's voicing setting: `part` is `volume`,
/// `detune`, `air_noise`, `wind_jitter`, `chiff`, `brightness`,
/// `tremulant` or `reverb_mix`, `keyboard` counts from the pedalboard (0)
/// and `slot` from the keyboard's first.
pub fn stop_identifier(keyboard: usize, slot: usize, part: &str) -> String {
    format!("stop_{keyboard}_{slot}_{part}")
}

/// Every field: the console's own, then each tremulant's, each
/// keyboard's and each stop slot's. The ranges are the trial's (its
/// parameters at 0 and 1, read from the 2.1.2 trial on 2026-11-27).
static FIELDS: LazyLock<Vec<Field>> = LazyLock::new(|| {
    let mut fields = vec![
        shared!("volume", volume_db),
        shared!("diapason", tuning.diapason_hz),
        shared!("reverb_switch", reverb.on),
        shared!("reverb_mix", reverb.mix_db),
        shared!("reverb_duration", reverb.duration_s),
        shared!("room_dimensions", reverb.size_m),
        shared!("reverb_pre_delay", reverb.pre_delay_s),
        shared!("reverb_early_reflections", reverb.early_reflections_db),
        shared!("reverb_tone", reverb.tone),
        shared!("limiter_switch", output.limiter.on),
        shared!("limiter_sharpness", output.limiter.sharpness),
        shared!("limiter_threshold", output.limiter.threshold_db),
        shared!("limiter_gain", output.limiter.gain_db),
        Field {
            identifier: "noise_volume",
            get: Box::new(|p| Some(p.noise_volume_db)),
            set: Box::new(|p, v| p.noise_volume_db = v),
            own: Some(Own::new("Noise Volume", (-96.0, 12.0), 0.0, "dB")),
        },
        Field {
            identifier: "temperament",
            get: Box::new(|p| Some(p.tuning.temperament.index() as f32)),
            set: Box::new(|p, v| {
                if let Some(temperament) = Temperament::from_index(v as u32) {
                    p.tuning.temperament = temperament;
                }
            }),
            own: Some(Own::choice("Temperament", &TEMPERAMENTS, 0.0)),
        },
    ];
    for index in 0..TREMULANTS {
        fields.extend([
            tremulant(index, "rate", "Rate", (0.0, 10.0), "Hz", access!(Tremulant, rate_hz)),
            tremulant(index, "depth", "Depth", (0.0, 1.0), "", access!(Tremulant, amplitude)),
            tremulant(index, "shape", "Shape", (0.0, 2.0), "", access!(Tremulant, shape)),
            tremulant(index, "skew", "Skew", (-1.0, 1.0), "", access!(Tremulant, skew)),
        ]);
    }
    for keyboard in 0..KEYBOARDS {
        fields.extend([
            division(keyboard, "gain", "Gain", (-25.0, 25.0), "dB", access!(Division, gain_db)),
            division(keyboard, "presence", "Presence", (0.0, 1.0), "", access!(Division, box_presence)),
        ]);
        for slot in 0..SLOTS {
            let at = (keyboard, slot);
            fields.extend([
                stop(at, "volume", "Volume", (-96.0, 12.0), 0.0, "dB", access!(Slot, volume_db.value)),
                stop(at, "detune", "Detune", (-50.0, 50.0), 0.0, "cents", access!(Slot, detune_cents.value)),
                stop(at, "air_noise", "Air Noise", (-9.0, 9.0), 0.0, "dB", access!(Slot, air_noise_db.value)),
                stop(at, "wind_jitter", "Wind Jitter", (0.0, 1.0), 0.3, "", access!(Slot, wind_jitter.value)),
                stop(at, "chiff", "Chiff", (-50.0, 9.0), 0.0, "dB", access!(Slot, chiff_db.value)),
                stop(at, "brightness", "Brightness", (0.0, 1.0), 0.5, "", access!(Slot, brightness.value)),
                stop(at, "tremulant", "Tremulant", (0.0, 1.0), 1.0, "", access!(Slot, tremulant_depth.value)),
                stop(at, "reverb_mix", "Reverb Mix", (-96.0, 50.0), 0.0, "dB", access!(Slot, reverb_mix_db)),
            ]);
        }
    }
    fields
});

impl OrganPreset {
    /// Every scalar parameter of the preset: the console's, each
    /// tremulant's and keyboard's, and the voicing of each stop placed.
    pub fn parameters(&self) -> Vec<Parameter> {
        table::parameters(&FIELDS, self)
    }

    /// The scalar parameter `identifier`, with its value and range.
    ///
    /// # Errors
    ///
    /// [`ParameterError::Unknown`] for an identifier that is not one of the scalar parameters,
    /// or names a part the preset does not have.
    pub fn parameter(&self, identifier: &str) -> Result<Parameter, ParameterError> {
        table::parameter(&FIELDS, self, identifier)
    }

    /// Sets a scalar parameter. Values outside its range are rejected;
    /// a switch takes 0 or 1.
    ///
    /// # Errors
    ///
    /// [`ParameterError::Unknown`] for an identifier that is not one of the scalar parameters,
    /// [`ParameterError::OutOfRange`] for a value that is not finite or lies outside the
    /// parameter's range, and [`ParameterError::NotWhole`] for a fraction given to an integer
    /// or switch parameter.
    pub fn set(&mut self, identifier: &str, value: f32) -> Result<&mut Self, ParameterError> {
        table::set(&FIELDS, self, identifier, value)?;
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every shared identifier is in the keyed instruments' table.
    #[test]
    fn shared_fields_are_table_parameters() {
        assert_eq!(table::undescribed(&FIELDS), [""; 0]);
    }
}
