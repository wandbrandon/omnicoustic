//! A table of a preset's scalar settings, for the kinds of preset whose
//! settings the keyed instruments' table ([`params`]) does not list: each
//! field by its identifier, how it is read and written, and its
//! description, its own or the keyed table's under the same identifier.
use super::{Kind, Parameter};
use crate::error::ParameterError;

/// One field of a preset `P`, by identifier.
pub struct Field<P> {
    pub identifier: &'static str,
    /// Its value; `None` when the preset has no such part.
    pub get: Box<dyn Fn(&P) -> Option<f32> + Send + Sync>,
    pub set: Box<dyn Fn(&mut P, f32) + Send + Sync>,
    /// Its description, when the keyed instruments' table has none.
    pub own: Option<Own>,
}

impl<P> std::fmt::Debug for Field<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Field").field("identifier", &self.identifier).field("own", &self.own).finish_non_exhaustive()
    }
}

/// A setting the keyed instruments' table does not describe.
#[derive(Debug)]
pub struct Own {
    pub name: String,
    pub kind: Kind,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unit: &'static str,
    /// What a whole value is called (a temperament), in place of the number.
    pub names: &'static [&'static str],
}

impl Own {
    /// A continuous setting.
    pub fn new(name: impl Into<String>, (min, max): (f32, f32), default: f32, unit: &'static str) -> Self {
        Own { name: name.into(), kind: Kind::Continuous, min, max, default, unit, names: &[] }
    }

    /// A choice among `names`, by its number.
    pub fn choice(name: impl Into<String>, names: &'static [&'static str], default: f32) -> Self {
        Own { kind: Kind::Integer, names, ..Own::new(name, (0.0, names.len().saturating_sub(1) as f32), default, "") }
    }

    /// A whole number in a range.
    pub fn count(name: impl Into<String>, range: (f32, f32), default: f32, unit: &'static str) -> Self {
        Own { kind: Kind::Integer, ..Own::new(name, range, default, unit) }
    }

    /// A switch, 0 or 1.
    pub fn switch(name: impl Into<String>, default: bool) -> Self {
        Own { kind: Kind::Switch, ..Own::new(name, (0.0, 1.0), f32::from(u8::from(default)), "") }
    }
}

impl<P> Field<P> {
    /// The field as a parameter at `value`.
    ///
    /// # Panics
    ///
    /// A field without a description of its own whose identifier the keyed table lacks:
    /// a mistake in the table, which its kind's tests catch.
    fn parameter(&self, value: f32) -> Parameter {
        match &self.own {
            Some(own) => Parameter {
                identifier: self.identifier,
                name: own.name.clone(),
                kind: own.kind,
                value,
                text: match own.names.get(value as usize) {
                    Some(name) if own.kind == Kind::Integer => (*name).to_owned(),
                    _ if own.kind == Kind::Switch => (if value == 0.0 { "Off" } else { "On" }).to_owned(),
                    _ if own.kind == Kind::Integer && own.unit.is_empty() => format!("{value:.0}"),
                    _ if own.kind == Kind::Integer => format!("{value:.0} {}", own.unit),
                    _ if value <= own.min && own.unit == "dB" => "Off".to_owned(),
                    _ if own.unit.is_empty() => format!("{value:.2}"),
                    _ => format!("{value:.1} {}", own.unit),
                },
                min: own.min,
                max: own.max,
                default: own.default,
            },
            None => {
                let (_, d) = super::find(self.identifier).expect("a shared field is in the keyed table");
                Parameter {
                    identifier: self.identifier,
                    name: d.name.clone(),
                    kind: d.kind,
                    value,
                    text: params::format_value(&d.reference, f64::from(value), params::format::UnitText::Shown),
                    min: d.min,
                    max: d.max,
                    default: d.default,
                }
            }
        }
    }
}

/// The field `identifier` names, with its value in `preset`.
fn find<'a, P>(fields: &'a [Field<P>], preset: &P, identifier: &str) -> Result<(&'a Field<P>, f32), ParameterError> {
    let field = fields.iter().find(|f| f.identifier == identifier);
    field
        .and_then(|field| Some((field, (field.get)(preset)?)))
        .ok_or_else(|| ParameterError::Unknown(identifier.to_owned()))
}

/// Every parameter of `fields` that `preset` has.
pub fn parameters<P>(fields: &[Field<P>], preset: &P) -> Vec<Parameter> {
    fields.iter().filter_map(|f| Some(f.parameter((f.get)(preset)?))).collect()
}

/// The parameter `identifier`, with its value and range.
///
/// # Errors
///
/// [`ParameterError::Unknown`] for an identifier that is not among `fields`, or names a
/// part the preset does not have.
pub fn parameter<P>(fields: &[Field<P>], preset: &P, identifier: &str) -> Result<Parameter, ParameterError> {
    find(fields, preset, identifier).map(|(field, value)| field.parameter(value))
}

/// Sets a parameter. Values outside its range are rejected; a switch takes
/// 0 or 1.
///
/// # Errors
///
/// [`ParameterError::Unknown`] as [`parameter`], [`ParameterError::OutOfRange`] for a
/// value that is not finite or lies outside the parameter's range, and
/// [`ParameterError::NotWhole`] for a fraction given to an integer or switch parameter.
pub fn set<P>(fields: &[Field<P>], preset: &mut P, identifier: &str, value: f32) -> Result<(), ParameterError> {
    let (field, now) = find(fields, preset, identifier)?;
    let p = field.parameter(now);
    if !value.is_finite() || value < p.min || value > p.max {
        return Err(ParameterError::OutOfRange { identifier: field.identifier, value, min: p.min, max: p.max });
    }
    if p.kind != Kind::Continuous && value.fract() != 0.0 {
        return Err(ParameterError::NotWhole { identifier: field.identifier, value });
    }
    (field.set)(preset, value);
    Ok(())
}

/// The fields without a description of their own that the keyed table
/// lacks: none in a sound table.
pub fn undescribed<P>(fields: &[Field<P>]) -> Vec<&'static str> {
    let shared = fields.iter().filter(|f| f.own.is_none());
    shared.filter(|f| super::find(f.identifier).is_err()).map(|f| f.identifier).collect()
}
