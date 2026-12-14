//! The note record's per-partial dB lists, from the preset's spectrum
//! profile (a keyed table at the record pitch, plus a vector) and the model's
//! voicing table.
//!
//! * weights: added to the mode weights; the profile plus the voicing table,
//!   clamped to [−192, 192] dB and closed with a 0;
//! * preset: the profile alone (not clamped), trailing zeros removed;
//! * spectrum: empty.
//!
//! For model kind 5 the profile goes to the spectrum list instead
//! (untrimmed), the preset list is zeros and the weights hold the voicing
//! table alone.
use crate::Error;
use library::{Instrument, InstrumentKind, Preset};

/// One record's lists (see the module notes).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PartialLevels {
    pub(crate) weights_db: Vec<f32>,
    pub(crate) preset_db: Vec<f32>,
    pub(crate) spectrum_db: Vec<f32>,
}

/// The lists for the record at `pitch` (the MIDI key).
pub(crate) fn partial_levels(inst: &Instrument, preset: &Preset, pitch: f32) -> Result<PartialLevels, Error> {
    let mut profile = Vec::new();
    preset
        .hammer
        .spectrum_profile_per_key
        .add_at(pitch, &mut profile)
        .map_err(|error| Error::Curve { what: "keyed table curve", error })?;
    let v = &preset.hammer.spectrum_profile;
    if profile.len() < v.len() {
        profile.resize(v.len(), 0.0);
    }
    for (o, x) in profile.iter_mut().zip(v) {
        *o += x;
    }
    let (mut weights_db, mut preset_db, spectrum_db) = if inst.kind == InstrumentKind::SpectrumEqElectricPiano {
        (vec![0.0; profile.len()], vec![0.0; profile.len()], profile)
    } else {
        (profile.clone(), profile, Vec::new())
    };
    inst.hammer
        .voicing
        .add_at(pitch, &mut weights_db)
        .map_err(|error| Error::Curve { what: "voicing curve", error })?;
    for v in &mut weights_db {
        *v = v.max(-192.0).min(192.0);
    }
    if weights_db.last().is_some_and(|&v| v != 0.0) {
        weights_db.push(0.0);
    }
    while preset_db.last() == Some(&0.0) {
        preset_db.pop();
    }
    Ok(PartialLevels { weights_db, preset_db, spectrum_db })
}
