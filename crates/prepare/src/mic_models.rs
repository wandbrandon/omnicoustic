//! Microphone model table: id, name, pressure-to-gradient mix, whitening
//! exponent, and a 200-point response in dB over Hz. Entries also carry a
//! second 200-point curve that the soundboard path does not read.
//!
//! The table is `data/mic_models.ron`, compiled in and read on first use.

use physics::mic_model::MicModel;
use serde::{Deserialize, Deserializer, de::Error};
use std::sync::LazyLock;

/// A mic table entry: id, menu name, pressure-to-gradient mix, whitening
/// exponent and response in dB over [`KNOTS`];
/// `None` where the entry's curve is flat (all 0 dB). The line-out and ear
/// entries hold no response (no knots, values {440, 0}).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub(crate) struct MicEntry {
    pub(crate) id: u32,
    pub(crate) name: &'static str,
    pub(crate) mix: f32,
    pub(crate) whiten: f32,
    #[serde(deserialize_with = "optional_curve")]
    pub(crate) response: Option<[f32; 200]>,
}

/// The table as stored: the knots and the entries in table order.
#[derive(Debug, Deserialize)]
#[serde(bound(deserialize = "'de: 'static"))]
struct MicTable {
    #[serde(deserialize_with = "curve")]
    knots: [f32; 200],
    models: Vec<MicEntry>,
}

/// A RON list of 200 values.
fn curve<'de, D: Deserializer<'de>>(d: D) -> Result<[f32; 200], D::Error> {
    Vec::<f32>::deserialize(d)?.try_into().map_err(|v: Vec<f32>| D::Error::invalid_length(v.len(), &"200 values"))
}

fn optional_curve<'de, D: Deserializer<'de>>(d: D) -> Result<Option<[f32; 200]>, D::Error> {
    #[derive(Deserialize)]
    #[serde(transparent)]
    struct Curve(#[serde(deserialize_with = "curve")] [f32; 200]);
    Ok(Option::<Curve>::deserialize(d)?.map(|c| c.0))
}

static FILE: LazyLock<MicTable> = LazyLock::new(|| {
    ron::from_str(include_str!("../data/mic_models.ron")).expect("instrument/data/mic_models.ron parses")
});

/// The shared 20 Hz .. 22 050 Hz knots.
pub(crate) static KNOTS: LazyLock<&'static [f32; 200]> = LazyLock::new(|| &FILE.knots);

/// The table, in its order.
pub(crate) static TABLE: LazyLock<&'static [MicEntry]> = LazyLock::new(|| &FILE.models);

/// The table id looked up for mic model `model`: the ears as 0.
pub(crate) fn table_id(model: MicModel) -> u32 {
    if model.is_ear() { 0 } else { model.0 }
}

/// The entry for mic model `model`: [`table_id`]'s, or the
/// entry of id 0 when the table holds no such id.
pub(crate) fn entry(model: MicModel) -> &'static MicEntry {
    let id = table_id(model);
    TABLE.iter().find(|e| e.id == id).unwrap_or(&TABLE[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_holds_25_models_with_unique_ids() {
        assert_eq!(TABLE.len(), 25);
        assert_eq!(TABLE[0].id, 0, "the fallback entry comes first");
        let mut ids: Vec<u32> = TABLE.iter().map(|e| e.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), TABLE.len());
    }
}
