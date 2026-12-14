//! The tables in `data/`: RON files compiled into the crate and parsed on
//! first use.
use serde::Deserialize;
use std::ops::Deref;
use std::sync::LazyLock;

/// A table, read on first use; derefs to its rows.
#[derive(Debug)]
pub struct Rows<T: 'static>(LazyLock<Vec<T>>);

impl<T> Rows<T> {
    pub(crate) const fn new(read: fn() -> Vec<T>) -> Self {
        Rows(LazyLock::new(read))
    }
}

impl<T> Deref for Rows<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.0
    }
}

impl<'a, T> IntoIterator for &'a Rows<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// The rows of `data/{file}`, whose text is `text`. The files are part of
/// the build, so a malformed one is a bug, caught by the crate's tests.
pub(crate) fn parse<T: Deserialize<'static>>(file: &str, text: &'static str) -> Vec<T> {
    ron::from_str(text).unwrap_or_else(|e| panic!("params/data/{file}: {e}"))
}

/// The rows of a file in `data/`.
macro_rules! embedded {
    ($file:literal) => {
        $crate::rows::parse($file, include_str!(concat!("../data/", $file)))
    };
}
pub(crate) use embedded;
