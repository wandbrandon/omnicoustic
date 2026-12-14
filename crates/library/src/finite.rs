//! A scan of any stored value for numbers that are not finite. A file's
//! shape is checked as it is read; this checks what the shape allows and
//! the engine cannot use: a `NaN` or an infinity among the values.
use serde::ser::{self, Serialize};
use std::fmt;

/// The first number of a value that is not finite, by the fields that
/// lead to it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field} is not a finite number")]
pub struct NotFinite {
    /// The fields from the value down to the number, joined by dots.
    pub(crate) field: String,
}

/// Checks that every number in `value` is finite.
///
/// # Errors
///
/// [`NotFinite`] naming the first `NaN` or infinity.
pub fn check<T: Serialize + ?Sized>(value: &T) -> Result<(), NotFinite> {
    let mut scan = Scan { path: Vec::new() };
    value.serialize(&mut scan).map_err(|Found(field)| NotFinite { field })
}

/// The scan's own error: the path of the number it stopped at.
#[derive(Debug)]
struct Found(String);

impl fmt::Display for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Found {}

impl ser::Error for Found {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Found(message.to_string())
    }
}

struct Scan {
    path: Vec<&'static str>,
}

impl Scan {
    fn number(&self, finite: bool) -> Result<(), Found> {
        if finite {
            return Ok(());
        }
        Err(Found(if self.path.is_empty() { "the value".to_owned() } else { self.path.join(".") }))
    }

    fn under<T: Serialize + ?Sized>(&mut self, field: &'static str, value: &T) -> Result<(), Found> {
        self.path.push(field);
        value.serialize(&mut *self)?;
        self.path.pop();
        Ok(())
    }
}

/// Every serde method that carries no number.
macro_rules! pass {
    ($($method:ident($type:ty)),*) => {
        $(fn $method(self, _: $type) -> Result<(), Found> { Ok(()) })*
    };
}

impl ser::Serializer for &mut Scan {
    type Ok = ();
    type Error = Found;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    pass!(
        serialize_bool(bool),
        serialize_i8(i8),
        serialize_i16(i16),
        serialize_i32(i32),
        serialize_i64(i64),
        serialize_u8(u8),
        serialize_u16(u16),
        serialize_u32(u32),
        serialize_u64(u64),
        serialize_char(char),
        serialize_str(&str),
        serialize_bytes(&[u8]),
        serialize_unit_struct(&'static str)
    );

    fn serialize_f32(self, v: f32) -> Result<(), Found> {
        self.number(v.is_finite())
    }

    fn serialize_f64(self, v: f64) -> Result<(), Found> {
        self.number(v.is_finite())
    }

    fn serialize_none(self) -> Result<(), Found> {
        Ok(())
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<(), Found> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), Found> {
        Ok(())
    }

    fn serialize_unit_variant(self, _: &'static str, _: u32, _: &'static str) -> Result<(), Found> {
        Ok(())
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &'static str, value: &T) -> Result<(), Found> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), Found> {
        self.under(variant, value)
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Self, Found> {
        Ok(self)
    }

    fn serialize_tuple(self, _: usize) -> Result<Self, Found> {
        Ok(self)
    }

    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self, Found> {
        Ok(self)
    }

    fn serialize_tuple_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Self, Found> {
        Ok(self)
    }

    fn serialize_map(self, _: Option<usize>) -> Result<Self, Found> {
        Ok(self)
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self, Found> {
        Ok(self)
    }

    fn serialize_struct_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Self, Found> {
        Ok(self)
    }
}

/// The compound forms whose elements have no name of their own.
macro_rules! elements {
    ($($trait:ident $method:ident),*) => {
        $(impl ser::$trait for &mut Scan {
            type Ok = ();
            type Error = Found;
            fn $method<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Found> {
                value.serialize(&mut **self)
            }
            fn end(self) -> Result<(), Found> {
                Ok(())
            }
        })*
    };
}

elements!(SerializeSeq serialize_element, SerializeTuple serialize_element, SerializeTupleStruct serialize_field, SerializeTupleVariant serialize_field);

impl ser::SerializeMap for &mut Scan {
    type Ok = ();
    type Error = Found;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Found> {
        key.serialize(&mut **self)
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Found> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), Found> {
        Ok(())
    }
}

impl ser::SerializeStruct for &mut Scan {
    type Ok = ();
    type Error = Found;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, field: &'static str, value: &T) -> Result<(), Found> {
        self.under(field, value)
    }
    fn end(self) -> Result<(), Found> {
        Ok(())
    }
}

impl ser::SerializeStructVariant for &mut Scan {
    type Ok = ();
    type Error = Found;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, field: &'static str, value: &T) -> Result<(), Found> {
        self.under(field, value)
    }
    fn end(self) -> Result<(), Found> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Serialize;

    #[derive(Serialize)]
    struct Inner {
        gains: Vec<f32>,
        level: Option<f64>,
    }

    #[derive(Serialize)]
    struct Outer {
        name: String,
        inner: Inner,
    }

    #[test]
    fn names_the_field_of_the_first_number_that_is_not_finite() {
        let good = Outer { name: "x".into(), inner: Inner { gains: vec![0.0, -1.5], level: Some(1.0) } };
        assert_eq!(check(&good), Ok(()));
        let nan = Outer { name: "x".into(), inner: Inner { gains: vec![0.0, f32::NAN], level: None } };
        assert_eq!(check(&nan).unwrap_err().field, "inner.gains");
        let infinite = Outer { name: "x".into(), inner: Inner { gains: Vec::new(), level: Some(f64::INFINITY) } };
        assert_eq!(check(&infinite).unwrap_err().to_string(), "inner.level is not a finite number");
        assert_eq!(check(&f32::NAN).unwrap_err().field, "the value");
    }
}
