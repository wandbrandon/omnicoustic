//! The effect rack's settings by name: each effect's settings, their kind,
//! and the parameter table's range, default and unit for them.
use super::{Kind, Value};
use crate::Preset;
use crate::preset::{Effect, EffectSlot};
use params::ParamRef;
use params::curve::CurveSpec;
use params::table::{ARRAY_INDEX_BASE, ID_EFFECT};

/// The rack's slots, in signal order.
pub const EFFECT_SLOTS: usize = 3;
/// Where a new equalizer's bands start, as the factory's do: frequency and
/// filter (low shelf, peaks, high shelf). The table's defaults leave them at 0 Hz.
const BANDS: [(f32, i32); 5] = [(120., 2), (400., 1), (1000., 1), (2500., 1), (8000., 3)];
const BAND_Q: f32 = 0.7;

/// One setting of an effect.
#[derive(Debug, Clone, Copy)]
pub struct EffectControl {
    pub name: &'static str,
    pub kind: Kind,
    /// Its parameter, for range, default and unit.
    id: u16,
    get: fn(&Effect) -> Option<f32>,
    set: fn(&mut Effect, f32),
}

impl PartialEq for EffectControl {
    fn eq(&self, other: &Self) -> bool {
        (self.name, self.id) == (other.name, other.id)
    }
}

/// An effect, first its settings the small node shows.
#[derive(Debug, Clone, Copy)]
pub struct EffectType {
    pub name: &'static str,
    /// How many of its settings the small node shows.
    pub main: usize,
    pub controls: &'static [EffectControl],
    /// The effect with every setting at zero.
    empty: fn() -> Effect,
    holds: fn(&Effect) -> bool,
}

impl PartialEq for EffectType {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

/// An effect and its settings: `Variant "Name" main N [Kind "Setting" table id => field, ...]`.
macro_rules! effect {
    ($variant:ident $name:literal main $main:literal [$($kind:ident $label:literal $id:literal => $field:ident $([$index:literal])? $(.$sub:ident)*,)*]) => {
        EffectType {
            name: $name,
            main: $main,
            empty: || Effect::$variant(Default::default()),
            holds: |e| matches!(e, Effect::$variant(_)),
            controls: &[$(EffectControl {
                name: $label,
                kind: Kind::$kind,
                id: $id,
                get: |e| match e {
                    Effect::$variant(s) => Some(Value::number(&s.$field$([$index])?$(.$sub)*)),
                    _ => None,
                },
                set: |e, v| {
                    if let Effect::$variant(s) = e {
                        s.$field$([$index])?$(.$sub)* = Value::from_number(v);
                    }
                },
            }),*],
        }
    };
}

pub const EFFECT_TYPES: [EffectType; 11] = [
    effect!(Delay "Delay" main 6 [
        Continuous "Mix" 208 => mix,
        Continuous "Time" 210 => time_ms,
        Continuous "Feedback" 211 => feedback,
        Continuous "Tone" 212 => tone,
        Switch "Polarity" 209 => polarity_inverted,
        Switch "Ping-pong" 213 => ping_pong,
    ]),
    effect!(Equalizer "Equalizer" main 5 [
        Continuous "Band 1" 229 => bands[0].gain_db,
        Continuous "Band 2" 234 => bands[1].gain_db,
        Continuous "Band 3" 239 => bands[2].gain_db,
        Continuous "Band 4" 244 => bands[3].gain_db,
        Continuous "Band 5" 249 => bands[4].gain_db,
        Continuous "Freq 1" 227 => bands[0].frequency_hz,
        Continuous "Freq 2" 232 => bands[1].frequency_hz,
        Continuous "Freq 3" 237 => bands[2].frequency_hz,
        Continuous "Freq 4" 242 => bands[3].frequency_hz,
        Continuous "Freq 5" 247 => bands[4].frequency_hz,
        Continuous "Q 1" 228 => bands[0].q,
        Continuous "Q 2" 233 => bands[1].q,
        Continuous "Q 3" 238 => bands[2].q,
        Continuous "Q 4" 243 => bands[3].q,
        Continuous "Q 5" 248 => bands[4].q,
        Integer "Type 1" 230 => bands[0].filter,
        Integer "Type 2" 235 => bands[1].filter,
        Integer "Type 3" 240 => bands[2].filter,
        Integer "Type 4" 245 => bands[3].filter,
        Integer "Type 5" 250 => bands[4].filter,
        Switch "On 1" 231 => bands[0].on,
        Switch "On 2" 236 => bands[1].on,
        Switch "On 3" 241 => bands[2].on,
        Switch "On 4" 246 => bands[3].on,
        Switch "On 5" 251 => bands[4].on,
    ]),
    effect!(Compressor "Compressor" main 6 [
        Continuous "Mix" 214 => mix,
        Continuous "Ratio" 215 => ratio,
        Continuous "Threshold" 216 => threshold_db,
        Continuous "Attack" 218 => attack_ms,
        Continuous "Release" 219 => release_ms,
        Continuous "Makeup" 220 => makeup_db,
        Continuous "Knee" 217 => knee_db,
    ]),
    effect!(Compressor2 "Compressor 2" main 6 [
        Continuous "Mix" 221 => mix,
        Continuous "Ratio" 222 => ratio,
        Continuous "Threshold" 223 => threshold_db,
        Continuous "Attack" 224 => attack_ms,
        Continuous "Release" 225 => release_ms,
        Continuous "Makeup" 226 => makeup_db,
    ]),
    effect!(Chorus "Chorus" main 4 [
        Continuous "Mix" 177 => mix,
        Continuous "Rate" 178 => rate_hz,
        Continuous "Depth" 179 => depth,
        Continuous "Stereo" 180 => stereo,
    ]),
    effect!(Flanger "Flanger" main 6 [
        Continuous "Mix" 182 => mix,
        Continuous "Rate" 183 => rate_hz,
        Continuous "Depth" 184 => depth,
        Continuous "Delay" 181 => delay_ms,
        Continuous "Feedback" 186 => feedback,
        Continuous "Stereo" 185 => stereo,
    ]),
    effect!(Phaser "Phaser" main 6 [
        Continuous "Mix" 188 => mix,
        Continuous "Rate" 192 => rate_hz,
        Continuous "Intensity" 193 => intensity,
        Continuous "Feedback" 190 => feedback,
        Continuous "Spread" 189 => spread,
        Continuous "Pedal" 187 => pedal,
        Integer "Stages" 191 => stages,
    ]),
    effect!(Tremolo "Tremolo" main 5 [
        Continuous "Depth" 167 => depth_db,
        Continuous "Rate" 168 => rate_hz,
        Integer "Shape" 170 => shape,
        Continuous "Skew" 171 => skew,
        Switch "Mono" 169 => mono,
    ]),
    effect!(Wah "Wah" main 5 [
        Continuous "Mix" 172 => mix,
        Continuous "Pedal" 173 => pedal,
        Continuous "Rate" 175 => rate_hz,
        Continuous "Depth" 176 => depth,
        Continuous "Threshold" 174 => threshold_db,
    ]),
    effect!(Fuzz "Fuzz" main 3 [
        Continuous "Mix" 205 => mix,
        Continuous "Drive" 207 => drive,
        Continuous "Level" 206 => level_db,
    ]),
    effect!(Amp "Amp" main 5 [
        Continuous "Mix" 200 => mix,
        Continuous "Drive" 201 => drive_db,
        Continuous "Bass" 202 => bass,
        Continuous "Middle" 203 => middle,
        Continuous "Treble" 204 => treble,
    ]),
];

/// A setting's value and what the table says about it.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectValue {
    pub value: f32,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub text: String,
}

/// The parameter of a setting in a slot.
fn parameter(slot: usize, control: &EffectControl) -> ParamRef {
    ParamRef::new(&[ID_EFFECT, ARRAY_INDEX_BASE + slot as u16, control.id])
}

impl Preset {
    /// The effect in a slot, if the slot has one.
    pub fn effect(&self, slot: usize) -> Option<&'static EffectType> {
        EFFECT_TYPES.iter().find(|t| (t.holds)(&self.effects[slot].effect))
    }

    pub fn effect_on(&self, slot: usize) -> bool {
        self.effects[slot].on
    }

    pub fn set_effect_on(&mut self, slot: usize, on: bool) {
        self.effects[slot].on = on;
    }

    /// Puts an effect in a slot, on and at its defaults, or empties the slot.
    /// Where the defaults alone would be silent, it starts where it can be
    /// heard: bands on and placed, a mix of nothing at half, a ratio of none
    /// at 4. The slot keeps its tempo sync.
    pub fn set_effect(&mut self, slot: usize, effect: Option<&EffectType>) {
        let EffectSlot { effect: held, on, .. } = &mut self.effects[slot];
        *on = effect.is_some();
        *held = effect.map_or(Effect::None, |e| (e.empty)());
        for control in effect.map_or(&[][..], |e| e.controls) {
            let table = parameter(slot, control).slot();
            let default = table.map_or(0., |s| s.default);
            let band_switch = control.kind == Kind::Switch && control.name.starts_with("On ");
            let value = if band_switch {
                1.
            } else if control.name == "Mix" && default == 0. {
                table.and_then(|s| s.interpolator().ok()).map_or(0.5, |c| (c.min() + c.max()) / 2.)
            } else if control.name == "Ratio" && default <= 1. {
                4.
            } else {
                default
            };
            (control.set)(held, value);
        }
        if let Effect::Equalizer(eq) = held {
            for (band, (frequency, filter)) in eq.bands.iter_mut().zip(BANDS) {
                band.frequency_hz = frequency;
                band.q = BAND_Q;
                band.filter = filter;
            }
        }
    }

    /// Swaps what two slots hold: their order in the rack.
    pub fn swap_effects(&mut self, a: usize, b: usize) {
        self.effects.swap(a, b);
    }

    /// A setting of the effect in a slot; `None` when the slot holds
    /// another effect.
    pub fn effect_value(&self, slot: usize, control: &EffectControl) -> Option<EffectValue> {
        let reference = parameter(slot, control);
        let table = reference.slot()?;
        let curve = table.interpolator().ok()?;
        let value = (control.get)(&self.effects[slot].effect)?;
        Some(EffectValue {
            value,
            min: curve.min(),
            max: curve.max(),
            default: table.default,
            text: params::format_value(&reference, value as f64, params::format::UnitText::Shown),
        })
    }

    pub fn set_effect_value(&mut self, slot: usize, control: &EffectControl, value: f32) {
        // A choice takes only the values it offers.
        let value = match parameter(slot, control).slot().map(|s| &s.curve) {
            Some(CurveSpec::Discrete(choices)) => {
                choices.iter().copied().min_by(|a, b| (a - value).abs().total_cmp(&(b - value).abs())).unwrap_or(value)
            }
            _ => value,
        };
        (control.set)(&mut self.effects[slot].effect, value);
    }
}
