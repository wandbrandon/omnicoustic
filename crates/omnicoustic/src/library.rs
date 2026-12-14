//! Omnicoustic's instrument library: a folder of RON files and WAV samples
//! ([`library::files`]), kept in the repository's `library/`. The renderer
//! and the players read only these.
//!
//! The folder is the first of:
//! 1. `$OMNICOUSTIC_LIBRARY`, when set;
//! 2. `Contents/Resources/Library` in the bundle this code runs from (the
//!    app's or a plugin's), so that a bundle copied on its own plays;
//! 3. the repository's `library/`, for a build that runs from the checkout
//!    it was built in (its binary inside the repository, as under
//!    `target/`).
use crate::{Error, Instrument, Result};
use std::path::{Path, PathBuf};

/// The repository this code was built in.
const REPOSITORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// The library inside the bundle holding `binary`, whose layout is
/// `Contents/<platform>/binary` and `Contents/Resources/Library`.
fn bundled_dir(binary: &Path) -> Option<PathBuf> {
    let dir = binary.parent()?.parent()?.join("Resources").join("Library");
    dir.is_dir().then_some(dir)
}

/// The repository's library, when `binary` runs from inside the repository.
fn repository_dir(binary: &Path) -> Option<PathBuf> {
    let repository = Path::new(REPOSITORY).canonicalize().ok()?;
    let dir = repository.join("library");
    (binary.canonicalize().ok()?.starts_with(&repository) && dir.is_dir()).then_some(dir)
}

/// The library folder ([`self`]), `None` when there is none.
pub fn default_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OMNICOUSTIC_LIBRARY") {
        return Some(PathBuf::from(dir));
    }
    let binary = process_path::get_dylib_path()?;
    bundled_dir(&binary).or_else(|| repository_dir(&binary))
}

/// `Omnicoustic/Cache` in the system's cache folder.
pub fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("Omnicoustic").join("Cache")
}

/// Where the user's own presets go: `$OMNICOUSTIC_PRESETS` when set, else
/// `Omnicoustic/Presets` in the system's data folder (macOS
/// `~/Library/Application Support`, Linux `~/.local/share`, Windows
/// `%APPDATA%`); never inside the library, which a bundle's signature
/// covers and the repository keeps.
pub fn user_presets_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("OMNICOUSTIC_PRESETS") {
        return PathBuf::from(dir);
    }
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("Omnicoustic").join("Presets")
}

/// An open instrument library.
#[derive(Debug)]
pub struct Library {
    files: library::Library,
    rooms: Vec<library::Room>,
}

impl Library {
    /// Opening a library reads its index and rooms, and keeps the slow
    /// preparation results on disk ([`effects::cache::keep_on_disk`]) in
    /// [`cache_dir`], for this build of the running code.
    ///
    /// # Errors
    ///
    /// The folder has no index, or its index or rooms file does not read.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self> {
        let files = library::Library::open(dir)?;
        let rooms = files.rooms()?;
        if let Some(code) = process_path::get_dylib_path() {
            effects::cache::keep_on_disk(&cache_dir(), &code);
        }
        Ok(Library { files, rooms })
    }

    /// The library at [`default_dir`].
    ///
    /// # Errors
    ///
    /// [`Error::NoLibrary`] when there is no default folder; otherwise as [`Self::open`].
    pub fn open_default() -> Result<Self> {
        let dir = default_dir().ok_or(Error::NoLibrary)?;
        Self::open(dir)
    }

    pub fn dir(&self) -> &Path {
        self.files.dir()
    }

    /// The instruments' names (`steinwayny`, `ruckers`), in the library's
    /// order, the organs and then the violins last. An instrument with variants is one: the
    /// variants of a harpsichord are its registers, a hand pan's are hands
    /// and mallets.
    pub fn instruments(&self) -> Vec<&str> {
        let mut names: Vec<&str> = Vec::new();
        for entry in self.files.instruments().iter().chain(self.files.organs()).chain(self.files.violins()) {
            if !names.contains(&entry.identity.name.as_str()) {
                names.push(&entry.identity.name);
            }
        }
        names
    }

    /// The factory presets of instrument `name`, in the library's order.
    pub fn presets(&self, name: &str) -> Vec<&str> {
        self.factory(name).into_iter().map(|p| p.name.as_str()).collect()
    }

    /// The organs' names, in the library's order.
    pub fn organs(&self) -> Vec<&str> {
        self.files.organs().iter().map(|e| e.identity.name.as_str()).collect()
    }

    /// The violins' names.
    pub fn violins(&self) -> Vec<&str> {
        self.files.violins().iter().map(|e| e.identity.name.as_str()).collect()
    }

    /// The organ called `name`, if it is one.
    fn organ(&self, name: &str) -> Option<&library::files::InstrumentEntry> {
        self.files.organs().iter().find(|e| e.identity.name == name)
    }

    /// The violin called `name`, if it is one.
    fn violin(&self, name: &str) -> Option<&library::files::InstrumentEntry> {
        self.files.violins().iter().find(|e| e.identity.name == name)
    }

    /// Instrument `name`, with its variants, factory presets and the
    /// library's rooms.
    ///
    /// # Errors
    ///
    /// [`Error::NoInstrument`] for a name the library lacks, or a file of the instrument
    /// (its model, a factory preset, an organ's rooms) that does not read.
    pub fn instrument(&self, name: &str) -> Result<Instrument> {
        if let Some(entry) = self.organ(name) {
            return Ok(Instrument::of(name, crate::organ::OrganWorks::open(&self.files, entry)?));
        }
        if let Some(entry) = self.violin(name) {
            let mut instrument = Instrument::of(name, crate::violin::ViolinWorks::open(&self.files, entry)?);
            instrument.set_rooms(self.rooms.clone());
            return Ok(instrument);
        }
        let models =
            self.variants(name).map(|e| self.files.instrument(e)).collect::<std::result::Result<Vec<_>, _>>()?;
        if models.is_empty() {
            return Err(Error::NoInstrument { dir: self.dir().to_owned(), name: name.to_owned() });
        }
        let presets =
            self.factory(name).into_iter().map(|p| self.files.preset(p)).collect::<std::result::Result<_, _>>()?;
        let mut instrument = Instrument::new(name, models, presets);
        instrument.set_rooms(self.rooms.clone());
        Ok(instrument)
    }

    /// The instrument with a factory preset called `preset`.
    ///
    /// # Errors
    ///
    /// [`Error::NoPresetInstrument`] when no instrument has such a preset; otherwise as
    /// [`Self::instrument`].
    ///
    /// # Panics
    ///
    /// Only on a damaged index: one that lists a preset under an instrument it does not list.
    pub fn find(&self, preset: &str) -> Result<Instrument> {
        let listed = self.files.presets().iter().chain(self.files.organ_presets()).chain(self.files.violin_presets());
        let entry = listed.clone().find(|p| p.name == preset);
        let entry =
            entry.ok_or_else(|| Error::NoPresetInstrument { dir: self.dir().to_owned(), preset: preset.to_owned() })?;
        let instrument = self
            .files
            .instruments()
            .iter()
            .chain(self.files.organs())
            .chain(self.files.violins())
            .find(|e| e.folder == entry.instrument)
            .expect("the index lists the instrument of each preset");
        self.instrument(&instrument.identity.name)
    }

    /// The instrument that plays `preset`, a factory preset or not: the one
    /// whose variants hold the model the preset's identity picks among the
    /// library's ([`library::preset::Identity::instrument_in`]).
    ///
    /// # Errors
    ///
    /// [`Error::NoPlayingInstrument`] when no model matches the preset's identity; otherwise
    /// as [`Self::instrument`].
    pub fn playing(&self, preset: &crate::Preset) -> Result<Instrument> {
        let identities: Vec<library::instrument::Identity> =
            self.files.instruments().iter().map(|e| e.identity.clone()).collect();
        let i = preset.identity.instrument_in(&identities).ok_or_else(|| Error::NoPlayingInstrument {
            dir: self.dir().to_owned(),
            preset: preset.identity.name.clone(),
        })?;
        self.instrument(&identities[i].name)
    }

    /// The library's instruments called `name`: its variants, in order.
    fn variants<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a library::files::InstrumentEntry> {
        self.files.instruments().iter().filter(move |e| e.identity.name == name)
    }

    /// The factory presets of instrument `name`'s variants (or of the
    /// organ or violin `name`), in order.
    fn factory(&self, name: &str) -> Vec<&library::files::PresetEntry> {
        let own = self.variants(name).chain(self.organ(name)).chain(self.violin(name));
        let folders: Vec<&str> = own.map(|e| e.folder.as_str()).collect();
        let presets = self.files.presets().iter().chain(self.files.organ_presets()).chain(self.files.violin_presets());
        presets.filter(|p| folders.contains(&p.instrument.as_str())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_holds_its_library_beside_its_binary() {
        let bundle = std::env::temp_dir().join(format!("omnicoustic-bundle-{}", std::process::id()));
        let binary = bundle.join("Contents/MacOS/Omnicoustic");
        assert_eq!(bundled_dir(&binary), None, "no library yet");
        let library = bundle.join("Contents/Resources/Library");
        std::fs::create_dir_all(&library).unwrap();
        assert_eq!(bundled_dir(&binary), Some(library));
        std::fs::remove_dir_all(&bundle).unwrap();
    }

    #[test]
    fn only_a_build_inside_the_repository_reads_its_library() {
        let Some(test) = process_path::get_executable_path() else { return };
        if !Path::new(REPOSITORY).join("library").is_dir() {
            return;
        }
        assert!(repository_dir(&test).is_some(), "this test runs from the repository's target/");
        assert_eq!(repository_dir(&std::env::temp_dir()), None);
    }
}
