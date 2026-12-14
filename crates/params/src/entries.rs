//! The 9.2.5 trial's parameter name table, `data/entries.ron`.
use crate::Rows;
use crate::rows::embedded;
use crate::table::Entry;

/// The parameter name table (index = internal parameter id).
pub static ENTRIES: Rows<Entry> = Rows::new(|| embedded!("entries.ron"));
