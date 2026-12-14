//! The user's own presets, saved as RON of the library preset
//! ([`crate::Patch::to_ron`]).
use crate::{Patch, Preset, Result};

/// The RON a keyed instrument's preset is saved as.
///
/// # Errors
///
/// [`crate::Error::Write`] when the preset does not serialize.
pub fn to_ron(preset: &Preset) -> Result<String> {
    Ok(ron::ser::to_string_pretty(preset, ron::ser::PrettyConfig::default())?)
}

/// A keyed instrument's saved preset, from its RON.
///
/// # Errors
///
/// Text that is not a preset's RON, a curve that fails its checks, or a
/// number that is not finite.
pub fn from_ron(text: &str) -> Result<Preset> {
    let Patch::Keyed(preset) = checked(Patch::Keyed(ron::from_str(text)?))? else { unreachable!("a keyed patch") };
    Ok(preset)
}

/// An organ's saved preset, from its RON.
///
/// # Errors
///
/// As [`from_ron`].
pub fn organ_from_ron(text: &str) -> Result<Patch> {
    checked(Patch::Organ(ron::from_str(text)?))
}

/// A violin's saved preset, from its RON.
///
/// # Errors
///
/// As [`from_ron`].
pub fn violin_from_ron(text: &str) -> Result<Patch> {
    checked(Patch::Violin(ron::from_str(text)?))
}

fn checked(patch: Patch) -> Result<Patch> {
    patch.check()?;
    Ok(patch)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A preset reads back as saved. Skips without a library.
    #[test]
    fn a_saved_preset_reads_back() {
        let Ok(library) = crate::library::Library::open_default() else { return };
        let name = library.instruments()[0];
        let preset = library.instrument(name).unwrap().preset(library.presets(name)[0]).unwrap();
        assert_eq!(from_ron(&Patch::Keyed(preset.clone()).to_ron().unwrap()).unwrap(), preset);
        assert!(from_ron("(name: \"x\")").is_err());
    }
}
