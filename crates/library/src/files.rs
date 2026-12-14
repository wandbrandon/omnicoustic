//! The library on disk, a folder of RON files and WAV samples:
//!
//! ```text
//! index.ron                                the instruments and the presets, in order
//! rooms.ron                                every reverb room (the keyed model's)
//! organ-rooms.ron                          the organ's rooms: those of rooms.ron it
//!                                          names, and the ones it has of its own
//! instruments/<instrument>/instrument.ron  its physical model
//! instruments/<instrument>/presets/*.ron   its factory presets, one per file
//! instruments/<instrument>/samples/        its recorded samples: samples.ron lists
//!                                          each one's kind, key, gain and WAV file
//! ```
//!
//! An instrument's folder is its identity's name, then its variant after a
//! `-` when it has one (`steinwayny`, `ruckers-a`); a preset's file is its
//! name, with the characters some systems refuse in a file name replaced
//! ([`file_name`]). The names themselves are inside the files.
//!
//! The index keeps what the files cannot say by themselves: the order of
//! the instruments (an instrument's registers are the instruments of its
//! name, in that order) and of the presets, each preset's name and
//! instrument, and each instrument's [`ModelKind`] (which engine plays it,
//! and so which type its files hold), so that listing the library reads
//! one small file. [`Writer`] writes it with the rest, and
//! [`Library::open`] checks it against the folders: a folder or preset
//! file added, removed or renamed without it is an error, not a preset that
//! goes missing.
//!
//! The library holds instruments of several models side by side. Each
//! listing names its model: [`Library::instruments`] and
//! [`Library::presets`] are the keyed instruments (the piano engine's),
//! [`Library::organs`] and [`Library::organ_presets`] the organs,
//! [`Library::violins`] and [`Library::violin_presets`] the violins. A writer
//! writes one model's part and keeps the others'.
use crate::error::{Error, Mismatch};
use crate::instrument::Identity;
use crate::instrument::organ::Organ;
use crate::preset::organ::OrganPreset;
use crate::room::RoomRef;
use crate::sample::{Sample, SampleKind};
use crate::{Instrument, Preset, Room, wav};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};

pub(crate) const INDEX: &str = "index.ron";
const ROOMS: &str = "rooms.ron";
const ORGAN_ROOMS: &str = "organ-rooms.ron";
const INSTRUMENTS: &str = "instruments";
const INSTRUMENT: &str = "instrument.ron";
const PRESETS: &str = "presets";
const SAMPLES: &str = "samples";
const SAMPLE_LIST: &str = "samples.ron";

/// The index file.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
struct Index {
    instruments: Vec<InstrumentEntry>,
    presets: Vec<PresetEntry>,
}

/// Which engine plays an instrument, and so what its files hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub enum ModelKind {
    /// The keyed model (pianos and the other the trial-derived
    /// instruments): an [`Instrument`] and [`Preset`]s.
    #[default]
    Keyed,
    /// A pipe organ: an [`Organ`] and [`OrganPreset`]s.
    Organ,
    /// A violin: its engine's own model and presets, read with
    /// [`Library::model`] and [`Library::preset_of`].
    Violin,
}

impl ModelKind {
    #[expect(clippy::trivially_copy_pass_by_ref, reason = "serde's skip_serializing_if passes a reference")]
    fn is_keyed(&self) -> bool {
        *self == ModelKind::Keyed
    }
}

/// An instrument, as the index lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstrumentEntry {
    /// Its folder in `instruments/`.
    pub folder: String,
    /// The identity in its `instrument.ron`.
    pub identity: Identity,
    /// Its model; absent from the index for the keyed one.
    #[serde(default, skip_serializing_if = "ModelKind::is_keyed")]
    pub model: ModelKind,
}

/// A factory preset, as the index lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetEntry {
    /// The name inside its file.
    pub name: String,
    /// The folder of the instrument it plays.
    pub instrument: String,
    /// Its file in that instrument's `presets/`.
    pub(crate) file: String,
}

/// A sample, as `samples.ron` lists it: its audio is in `file`, without
/// the gain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SampleEntry {
    kind: SampleKind,
    key: u32,
    gain: f32,
    file: String,
}

/// An open library folder.
#[derive(Debug, Clone)]
pub struct Library {
    dir: PathBuf,
    index: Index,
    /// The index's entries of each model, in its order.
    keyed: Listing,
    organs: Listing,
    violins: Listing,
}

/// One model's part of the index.
#[derive(Debug, Clone, Default)]
struct Listing {
    instruments: Vec<InstrumentEntry>,
    presets: Vec<PresetEntry>,
}

impl Listing {
    fn of(index: &Index, model: ModelKind) -> Self {
        let instruments: Vec<InstrumentEntry> =
            index.instruments.iter().filter(|e| e.model == model).cloned().collect();
        let presets =
            index.presets.iter().filter(|p| instruments.iter().any(|e| e.folder == p.instrument)).cloned().collect();
        Listing { instruments, presets }
    }
}

impl Library {
    /// Reads the library's index and checks it against its folders.
    ///
    /// # Errors
    ///
    /// An index that is missing or is not a library index's RON ([`Error::Read`],
    /// [`Error::Parse`], [`Error::NotFinite`]), or an index that no longer matches the
    /// instrument folders and preset files on disk ([`Error::Stale`]).
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, Error> {
        let dir = dir.into();
        let index: Index = read_ron(&dir.join(INDEX))?;
        let keyed = Listing::of(&index, ModelKind::Keyed);
        let organs = Listing::of(&index, ModelKind::Organ);
        let violins = Listing::of(&index, ModelKind::Violin);
        let library = Library { dir, index, keyed, organs, violins };
        library.check()?;
        Ok(library)
    }

    /// Every listed instrument and preset file is there, and nothing else is.
    fn check(&self) -> Result<(), Error> {
        let stale = |why: Mismatch| Err(Error::Stale { dir: self.dir.clone(), why });
        let folders = self.dir.join(INSTRUMENTS);
        if count(&folders, std::path::Path::is_dir)? != self.index.instruments.len() {
            return stale(Mismatch::InstrumentCount { listed: self.index.instruments.len(), folders });
        }
        for entry in &self.index.instruments {
            let folder = folders.join(&entry.folder);
            if !folder.join(INSTRUMENT).is_file() {
                return stale(Mismatch::Missing(folder.join(INSTRUMENT)));
            }
            let presets = folder.join(PRESETS);
            let listed = self.index.presets.iter().filter(|p| p.instrument == entry.folder).count();
            let files =
                if presets.is_dir() { count(&presets, |p| p.extension().is_some_and(|x| x == "ron"))? } else { 0 };
            if files != listed {
                return stale(Mismatch::PresetCount {
                    listed,
                    instrument: entry.folder.clone(),
                    folder: presets,
                    files,
                });
            }
        }
        for preset in &self.index.presets {
            if !self.index.instruments.iter().any(|e| e.folder == preset.instrument) {
                return stale(Mismatch::UnlistedInstrument {
                    preset: preset.name.clone(),
                    instrument: preset.instrument.clone(),
                });
            }
            let path = folders.join(&preset.instrument).join(PRESETS).join(&preset.file);
            if !path.is_file() {
                return stale(Mismatch::Missing(path));
            }
        }
        Ok(())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The keyed instruments (the ones [`Self::instrument`] reads), in the
    /// index's order. Organs are not among them ([`Self::organs`]).
    pub fn instruments(&self) -> &[InstrumentEntry] {
        &self.keyed.instruments
    }

    /// The keyed instruments' factory presets, in the index's order.
    pub fn presets(&self) -> &[PresetEntry] {
        &self.keyed.presets
    }

    /// The organs, in the index's order.
    pub fn organs(&self) -> &[InstrumentEntry] {
        &self.organs.instruments
    }

    /// The organs' factory presets, in the index's order.
    pub fn organ_presets(&self) -> &[PresetEntry] {
        &self.organs.presets
    }

    /// The violins, in the index's order.
    pub fn violins(&self) -> &[InstrumentEntry] {
        &self.violins.instruments
    }

    /// The violins' factory presets, in the index's order.
    pub fn violin_presets(&self) -> &[PresetEntry] {
        &self.violins.presets
    }

    /// The model of `entry`, an instrument of `kind` whose type is its
    /// engine's own; `identity` reads the identity it holds.
    ///
    /// # Errors
    ///
    /// An entry of another kind ([`Error::Model`]), an `instrument.ron` that is missing,
    /// does not parse or has a non-finite number ([`Error::Read`], [`Error::Parse`],
    /// [`Error::NotFinite`]), or a model whose identity differs from the entry's
    /// ([`Error::InstrumentIdentity`]).
    pub fn model<T: DeserializeOwned + Serialize>(
        &self,
        entry: &InstrumentEntry,
        kind: ModelKind,
        identity: impl Fn(&T) -> &Identity,
    ) -> Result<T, Error> {
        let path = self.instrument_file(entry, kind)?;
        let model: T = read_ron(&path)?;
        check_identity(&path, identity(&model), entry)?;
        Ok(model)
    }

    /// The factory preset `entry` of an instrument of `kind`; `name` reads
    /// the name it holds.
    ///
    /// # Errors
    ///
    /// An entry whose instrument is of another kind ([`Error::Model`]), a preset file that
    /// is missing, does not parse or has a non-finite number ([`Error::Read`],
    /// [`Error::Parse`], [`Error::NotFinite`]), or a preset whose name differs from the
    /// entry's ([`Error::PresetName`]).
    pub fn preset_of<T: DeserializeOwned + Serialize>(
        &self,
        entry: &PresetEntry,
        kind: ModelKind,
        name: impl Fn(&T) -> &str,
    ) -> Result<T, Error> {
        let path = self.preset_file(entry, kind)?;
        let preset: T = read_ron(&path)?;
        check_name(path, name(&preset).to_owned(), entry)?;
        Ok(preset)
    }

    /// The keyed instrument `entry`, with its samples.
    ///
    /// # Errors
    ///
    /// An entry that lists an organ ([`Error::Model`]), an `instrument.ron` or
    /// `samples.ron` that is missing or does not parse or has a non-finite number
    /// ([`Error::Read`], [`Error::Parse`], [`Error::NotFinite`]), an instrument whose
    /// identity differs from the entry's ([`Error::InstrumentIdentity`]), or a sample WAV
    /// that is missing or not a 32-bit float WAV ([`Error::Read`], [`Error::Sample`]).
    pub fn instrument(&self, entry: &InstrumentEntry) -> Result<Instrument, Error> {
        let path = self.instrument_file(entry, ModelKind::Keyed)?;
        let mut instrument: Instrument = read_ron(&path)?;
        check_identity(&path, &instrument.identity, entry)?;
        instrument.samples = read_samples(&self.dir.join(INSTRUMENTS).join(&entry.folder).join(SAMPLES))?;
        Ok(instrument)
    }

    /// The organ `entry`.
    ///
    /// # Errors
    ///
    /// An entry that lists a keyed instrument ([`Error::Model`]), an `instrument.ron` that
    /// is missing, does not parse or has a non-finite number ([`Error::Read`],
    /// [`Error::Parse`], [`Error::NotFinite`]), or an organ whose identity differs from the
    /// entry's ([`Error::InstrumentIdentity`]).
    pub fn organ(&self, entry: &InstrumentEntry) -> Result<Organ, Error> {
        self.model(entry, ModelKind::Organ, |organ: &Organ| &organ.identity)
    }

    /// The keyed instrument's factory preset `entry`.
    ///
    /// # Errors
    ///
    /// An entry whose instrument is an organ ([`Error::Model`]), a preset file that is
    /// missing, does not parse or has a non-finite number ([`Error::Read`],
    /// [`Error::Parse`], [`Error::NotFinite`]), or a preset whose name differs from the
    /// entry's ([`Error::PresetName`]).
    pub fn preset(&self, entry: &PresetEntry) -> Result<Preset, Error> {
        let path = self.preset_file(entry, ModelKind::Keyed)?;
        let preset: Preset = read_ron(&path)?;
        check_name(path, preset.identity.name.clone(), entry)?;
        Ok(preset)
    }

    /// The organ's factory preset `entry`.
    ///
    /// # Errors
    ///
    /// An entry whose instrument is a keyed one ([`Error::Model`]), a preset file that is
    /// missing, does not parse or has a non-finite number ([`Error::Read`],
    /// [`Error::Parse`], [`Error::NotFinite`]), or a preset whose name differs from the
    /// entry's ([`Error::PresetName`]).
    pub fn organ_preset(&self, entry: &PresetEntry) -> Result<OrganPreset, Error> {
        self.preset_of(entry, ModelKind::Organ, |preset: &OrganPreset| &preset.identity.name)
    }

    /// The `instrument.ron` of `entry`, which must be of `model`.
    fn instrument_file(&self, entry: &InstrumentEntry, model: ModelKind) -> Result<PathBuf, Error> {
        let path = self.dir.join(INSTRUMENTS).join(&entry.folder).join(INSTRUMENT);
        if entry.model != model {
            return Err(Error::Model { path, found: entry.model, asked: model });
        }
        Ok(path)
    }

    /// The file of preset `entry`, whose instrument must be of `model`.
    fn preset_file(&self, entry: &PresetEntry, model: ModelKind) -> Result<PathBuf, Error> {
        let path = self.dir.join(INSTRUMENTS).join(&entry.instrument).join(PRESETS).join(&entry.file);
        let found = self.index.instruments.iter().find(|e| e.folder == entry.instrument).map(|e| e.model);
        match found {
            Some(found) if found != model => Err(Error::Model { path, found, asked: model }),
            _ => Ok(path),
        }
    }

    /// The reverb rooms; none when the library has no rooms file.
    ///
    /// # Errors
    ///
    /// A `rooms.ron` that cannot be read, is not a list of rooms' RON, or holds a non-
    /// finite number ([`Error::Read`], [`Error::Parse`], [`Error::NotFinite`]).
    pub fn rooms(&self) -> Result<Vec<Room>, Error> {
        let path = self.dir.join(ROOMS);
        if !path.exists() {
            return Ok(Vec::new());
        }
        read_ron(&path)
    }

    /// The organ's reverb rooms: its own list, with each room of
    /// `rooms.ron` it names looked up there; none when the library has no
    /// organ rooms file.
    ///
    /// # Errors
    ///
    /// An `organ-rooms.ron` that cannot be read, does not parse or holds a non-finite
    /// number ([`Error::Read`], [`Error::Parse`], [`Error::NotFinite`]), a room it shares
    /// by name that `rooms.ron` does not hold ([`Error::UnknownRoom`]), or a `rooms.ron`
    /// that is needed and fails the same way.
    pub fn organ_rooms(&self) -> Result<Vec<Room>, Error> {
        let path = self.dir.join(ORGAN_ROOMS);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let entries: Vec<RoomRef> = read_ron(&path)?;
        let shared = if entries.iter().any(|e| matches!(e, RoomRef::Shared(_))) { self.rooms()? } else { Vec::new() };
        entries
            .into_iter()
            .map(|entry| match entry {
                RoomRef::Own(room) => Ok(room),
                RoomRef::Shared(name) => shared
                    .iter()
                    .find(|r| r.name == name)
                    .cloned()
                    .ok_or_else(|| Error::UnknownRoom { path: path.clone(), name }),
            })
            .collect()
    }
}

fn check_identity(path: &Path, found: &Identity, entry: &InstrumentEntry) -> Result<(), Error> {
    if *found != entry.identity {
        return Err(Error::InstrumentIdentity {
            path: path.to_owned(),
            found: Box::new(found.clone()),
            listed: Box::new(entry.identity.clone()),
        });
    }
    Ok(())
}

fn check_name(path: PathBuf, found: String, entry: &PresetEntry) -> Result<(), Error> {
    if found != entry.name {
        return Err(Error::PresetName { path, found, listed: entry.name.clone() });
    }
    Ok(())
}

/// The entries of `dir` that `keep` keeps.
fn count(dir: &Path, keep: impl Fn(&Path) -> bool) -> Result<usize, Error> {
    let entries = std::fs::read_dir(dir).map_err(|source| Error::List { path: dir.to_owned(), source })?;
    Ok(entries.filter_map(|e| Some(e.ok()?.path())).filter(|p| keep(p)).count())
}

/// A file's value, with every number in it finite (its curves are checked
/// as they are read).
fn read_ron<T: DeserializeOwned + Serialize>(path: &Path) -> Result<T, Error> {
    let text = std::fs::read_to_string(path).map_err(|source| Error::Read { path: path.to_owned(), source })?;
    let value: T =
        ron::from_str(&text).map_err(|source| Error::Parse { path: path.to_owned(), source: Box::new(source) })?;
    crate::finite::check(&value).map_err(|source| Error::NotFinite { path: path.to_owned(), source })?;
    Ok(value)
}

fn read_samples(dir: &Path) -> Result<Vec<Sample>, Error> {
    let list = dir.join(SAMPLE_LIST);
    if !list.exists() {
        return Ok(Vec::new());
    }
    let entries: Vec<SampleEntry> = read_ron(&list)?;
    entries
        .into_iter()
        .map(|e| {
            let path = dir.join(&e.file);
            let bytes = std::fs::read(&path).map_err(|source| Error::Read { path: path.clone(), source })?;
            let audio = wav::from_bytes(&bytes).map_err(|source| Error::Sample { path, source })?;
            Ok(Sample { kind: e.kind, key: e.key, gain: e.gain, audio })
        })
        .collect()
}

/// The RON the library's files hold: indented, with lists of numbers on one line.
///
/// # Errors
///
/// A value RON cannot write ([`Error::Serialize`]).
pub fn to_ron<T: Serialize>(value: &T) -> Result<String, Error> {
    let config = ron::ser::PrettyConfig::new().compact_arrays(true);
    Ok(ron::ser::to_string_pretty(value, config)?)
}

/// `name` as a file name every system takes: the characters Windows refuses
/// (`< > : " / \ | ? *` and control characters) become `_`, trailing dots
/// and spaces go, and a name Windows reserves (`CON`, `COM1`...) gets a `_`
/// in front.
pub fn file_name(name: &str) -> String {
    let mut out: String =
        name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    out.truncate(out.trim_end_matches(['.', ' ']).len());
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if out.is_empty() || reserved {
        out.insert(0, '_');
    }
    out
}

/// An instrument's folder name ([`files`](self)).
fn folder_name(identity: &Identity) -> String {
    match identity.variant.as_str() {
        "" => file_name(&identity.name),
        variant => file_name(&format!("{}-{variant}", identity.name)),
    }
}

/// A sample's file name: its place in the list, kind and key.
fn sample_file(i: usize, sample: &Sample) -> String {
    let kind = match sample.kind {
        SampleKind::HammerKnock => "hammer-knock",
        SampleKind::KeyRelease => "key-release",
        SampleKind::Onset => "onset",
        SampleKind::PedalDown => "pedal-down",
        SampleKind::PedalUp => "pedal-up",
        SampleKind::Excitation => "excitation",
        SampleKind::Rattle => "rattle",
        SampleKind::Head => "head",
        SampleKind::PressThump => "press-thump",
        SampleKind::ReleaseThump => "release-thump",
    };
    format!("{i:02}-{kind}-{}.wav", sample.key)
}

/// Writes one model's part of a library: its instruments (with their
/// samples), their presets, for the keyed model the rooms, and last the
/// index, which keeps the other models' entries.
#[derive(Debug)]
pub struct Writer {
    dir: PathBuf,
    model: ModelKind,
    index: Index,
}

impl Writer {
    /// Starts writing the `model` part of the library in `dir`. The
    /// folders of that model's instruments the index lists, and any folder
    /// of `instruments/` it does not list, are removed, and that model's
    /// rooms file; the other models' folders and entries are kept.
    /// Without an index, `instruments/` is emptied. Nothing else in `dir`
    /// is touched.
    ///
    /// # Errors
    ///
    /// An existing index that cannot be read or parsed ([`Error::Read`], [`Error::Parse`],
    /// [`Error::NotFinite`]), or a folder or file of the library that cannot be listed,
    /// removed or created ([`Error::List`], [`Error::Remove`], [`Error::Create`]).
    pub fn create(dir: impl Into<PathBuf>, model: ModelKind) -> Result<Self, Error> {
        let dir = dir.into();
        let instruments = dir.join(INSTRUMENTS);
        let previous: Option<Index> = if dir.join(INDEX).exists() { Some(read_ron(&dir.join(INDEX))?) } else { None };
        let mut index = Index::default();
        match previous {
            Some(previous) => {
                index.instruments = previous.instruments.into_iter().filter(|e| e.model != model).collect();
                let kept = |folder: &str| index.instruments.iter().any(|e| e.folder == folder);
                index.presets = previous.presets.into_iter().filter(|p| kept(&p.instrument)).collect();
                if instruments.is_dir() {
                    let entries = std::fs::read_dir(&instruments)
                        .map_err(|source| Error::List { path: instruments.clone(), source })?;
                    for path in entries.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.is_dir()) {
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        if !kept(&name) {
                            std::fs::remove_dir_all(&path)
                                .map_err(|source| Error::Remove { path: path.clone(), source })?;
                        }
                    }
                }
            }
            None if instruments.exists() => {
                std::fs::remove_dir_all(&instruments)
                    .map_err(|source| Error::Remove { path: instruments.clone(), source })?;
            }
            None => {}
        }
        // A violin plays in the keyed model's rooms and has no file of its own.
        let rooms = match model {
            ModelKind::Keyed => Some(ROOMS),
            ModelKind::Organ => Some(ORGAN_ROOMS),
            ModelKind::Violin => None,
        };
        if let Some(path) = rooms.map(|rooms| dir.join(rooms)).filter(|path| path.exists()) {
            std::fs::remove_file(&path).map_err(|source| Error::Remove { path, source })?;
        }
        create_dir(&instruments)?;
        Ok(Writer { dir, model, index })
    }

    /// Fails unless this writer writes `model`.
    fn writes(&self, model: ModelKind) -> Result<(), Error> {
        if self.model != model {
            return Err(Error::Writing { writing: self.model, asked: model });
        }
        Ok(())
    }

    /// A new instrument folder for `identity`, listed after the instruments
    /// added so far.
    fn add_folder(&mut self, identity: &Identity) -> Result<(String, PathBuf), Error> {
        let folder = folder_name(identity);
        if self.index.instruments.iter().any(|e| e.folder.eq_ignore_ascii_case(&folder)) {
            return Err(Error::SameFolder(folder));
        }
        let path = self.dir.join(INSTRUMENTS).join(&folder);
        create_dir(&path)?;
        self.index.instruments.push(InstrumentEntry {
            folder: folder.clone(),
            identity: identity.clone(),
            model: self.model,
        });
        Ok((folder, path))
    }

    /// Adds the keyed `instrument` and its samples after the instruments
    /// added so far.
    ///
    /// # Errors
    ///
    /// A writer of the organs ([`Error::Writing`]), an instrument whose folder name matches
    /// one already added ([`Error::SameFolder`]), a sample whose audio cannot be a WAV file
    /// ([`Error::SampleAudio`]), a value RON cannot write ([`Error::Serialize`]), or a
    /// folder or file that cannot be created or written ([`Error::Create`],
    /// [`Error::Write`]).
    pub fn instrument(&mut self, instrument: &Instrument) -> Result<(), Error> {
        self.writes(ModelKind::Keyed)?;
        let (folder, path) = self.add_folder(&instrument.identity)?;
        write(&path.join(INSTRUMENT), &to_ron(instrument)?)?;
        if !instrument.samples.is_empty() {
            let samples = path.join(SAMPLES);
            create_dir(&samples)?;
            let mut list = Vec::new();
            for (i, sample) in instrument.samples.iter().enumerate() {
                let file = sample_file(i, sample);
                let wav = wav::to_bytes(&sample.audio).map_err(|source| Error::SampleAudio {
                    folder: folder.clone(),
                    index: i,
                    source,
                })?;
                std::fs::write(samples.join(&file), wav)
                    .map_err(|source| Error::Write { path: samples.join(&file), source })?;
                list.push(SampleEntry { kind: sample.kind, key: sample.key, gain: sample.gain, file });
            }
            write(&samples.join(SAMPLE_LIST), &to_ron(&list)?)?;
        }
        Ok(())
    }

    /// Adds `organ` after the instruments added so far.
    ///
    /// # Errors
    ///
    /// A writer of the keyed instruments ([`Error::Writing`]), an organ whose folder name
    /// matches one already added ([`Error::SameFolder`]), a value RON cannot write
    /// ([`Error::Serialize`]), or a folder or file that cannot be created or written
    /// ([`Error::Create`], [`Error::Write`]).
    pub fn organ(&mut self, organ: &Organ) -> Result<(), Error> {
        self.writes(ModelKind::Organ)?;
        self.model(&organ.identity, organ)
    }

    /// Adds `model`, this writer's kind of instrument with `identity`,
    /// after the instruments added so far.
    ///
    /// # Errors
    ///
    /// A folder name that matches one already added ([`Error::SameFolder`]), a value RON
    /// cannot write ([`Error::Serialize`]), or a folder or file that cannot be created or
    /// written ([`Error::Create`], [`Error::Write`]).
    pub fn model<T: Serialize>(&mut self, identity: &Identity, model: &T) -> Result<(), Error> {
        let (_, path) = self.add_folder(identity)?;
        write(&path.join(INSTRUMENT), &to_ron(model)?)
    }

    /// Adds `preset` called `name`, played by this writer's instrument
    /// with `identity` (added before), after the presets so far.
    ///
    /// # Errors
    ///
    /// An instrument `identity` that was not added to this writer ([`Error::NoInstrument`]),
    /// a preset whose name, or whose file name in that instrument's folder, is already
    /// taken ([`Error::SamePreset`]), a value RON cannot write ([`Error::Serialize`]), or a
    /// folder or file that cannot be created or written ([`Error::Create`],
    /// [`Error::Write`]).
    pub fn preset_of<T: Serialize>(&mut self, identity: &Identity, name: &str, preset: &T) -> Result<(), Error> {
        self.add_preset(identity, name, &to_ron(preset)?)
    }

    /// Adds the keyed `preset`, played by the instrument with `identity`
    /// (added before), after the presets so far.
    ///
    /// # Errors
    ///
    /// A writer of the organs ([`Error::Writing`]), an instrument `identity` that was not
    /// added to this writer ([`Error::NoInstrument`]), a preset whose name, or whose file
    /// name in that instrument's folder, is already taken ([`Error::SamePreset`]), a value
    /// RON cannot write ([`Error::Serialize`]), or a folder or file that cannot be created
    /// or written ([`Error::Create`], [`Error::Write`]).
    pub fn preset(&mut self, identity: &Identity, preset: &Preset) -> Result<(), Error> {
        self.writes(ModelKind::Keyed)?;
        self.add_preset(identity, &preset.identity.name, &to_ron(preset)?)
    }

    /// Adds `preset`, played by the organ with `identity` (added before),
    /// after the presets so far.
    ///
    /// # Errors
    ///
    /// A writer of the keyed instruments ([`Error::Writing`]), an instrument `identity`
    /// that was not added to this writer ([`Error::NoInstrument`]), a preset whose name, or
    /// whose file name in that instrument's folder, is already taken
    /// ([`Error::SamePreset`]), a value RON cannot write ([`Error::Serialize`]), or a
    /// folder or file that cannot be created or written ([`Error::Create`],
    /// [`Error::Write`]).
    pub fn organ_preset(&mut self, identity: &Identity, preset: &OrganPreset) -> Result<(), Error> {
        self.writes(ModelKind::Organ)?;
        self.add_preset(identity, &preset.identity.name, &to_ron(preset)?)
    }

    fn add_preset(&mut self, identity: &Identity, name: &str, text: &str) -> Result<(), Error> {
        let entry = self
            .index
            .instruments
            .iter()
            .find(|e| e.model == self.model && e.identity == *identity)
            .ok_or_else(|| Error::NoInstrument { identity: Box::new(identity.clone()), name: name.to_owned() })?;
        let file = format!("{}.ron", file_name(name));
        if self
            .index
            .presets
            .iter()
            .any(|p| p.name == name || (p.instrument == entry.folder && p.file.eq_ignore_ascii_case(&file)))
        {
            return Err(Error::SamePreset { name: name.to_owned(), folder: entry.folder.clone(), file });
        }
        let folder = entry.folder.clone();
        let presets = self.dir.join(INSTRUMENTS).join(&folder).join(PRESETS);
        create_dir(&presets)?;
        write(&presets.join(&file), text)?;
        self.index.presets.push(PresetEntry { name: name.to_owned(), instrument: folder, file });
        Ok(())
    }

    /// Writes the reverb rooms (the keyed model's).
    ///
    /// # Errors
    ///
    /// A writer of the organs ([`Error::Writing`]), a value RON cannot write
    /// ([`Error::Serialize`]), or a file that cannot be written ([`Error::Write`]).
    pub fn rooms(&self, rooms: &[Room]) -> Result<(), Error> {
        self.writes(ModelKind::Keyed)?;
        write(&self.dir.join(ROOMS), &to_ron(&rooms)?)
    }

    /// Writes the organ's room list: the rooms of `rooms.ron` it shares by
    /// name and the ones it holds itself.
    ///
    /// # Errors
    ///
    /// A writer of the keyed instruments ([`Error::Writing`]), a value RON cannot write
    /// ([`Error::Serialize`]), or a file that cannot be written ([`Error::Write`]).
    pub fn organ_rooms(&self, rooms: &[RoomRef]) -> Result<(), Error> {
        self.writes(ModelKind::Organ)?;
        write(&self.dir.join(ORGAN_ROOMS), &to_ron(&rooms)?)
    }

    /// Writes the index, which makes the library readable: the keyed
    /// instruments first, then the organs, each model in the order it was
    /// written; the presets in the order of their instruments' models.
    ///
    /// # Errors
    ///
    /// An index that cannot be written ([`Error::Serialize`], [`Error::Write`]), or a
    /// library that fails to open again as [`Library::open`] checks it.
    pub fn finish(mut self) -> Result<Library, Error> {
        self.index.instruments.sort_by_key(|e| e.model);
        let model_of = |p: &PresetEntry, index: &Index| {
            index.instruments.iter().find(|e| e.folder == p.instrument).map(|e| e.model)
        };
        let mut presets = std::mem::take(&mut self.index.presets);
        presets.sort_by_key(|p| model_of(p, &self.index));
        self.index.presets = presets;
        write(&self.dir.join(INDEX), &to_ron(&self.index)?)?;
        Library::open(self.dir)
    }
}

fn create_dir(path: &Path) -> Result<(), Error> {
    std::fs::create_dir_all(path).map_err(|source| Error::Create { path: path.to_owned(), source })
}

fn write(path: &Path, text: &str) -> Result<(), Error> {
    std::fs::write(path, text).map_err(|source| Error::Write { path: path.to_owned(), source })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_valid_everywhere() {
        assert_eq!(file_name("NY Steinway D Classical"), "NY Steinway D Classical");
        assert_eq!(file_name("A/B: \"x\"?"), "A_B_ _x__");
        assert_eq!(file_name("Ruckers L8'."), "Ruckers L8'");
        assert_eq!(file_name("con"), "_con");
        assert_eq!(file_name("COM3.txt"), "_COM3.txt");
        assert_eq!(file_name("Console"), "Console");
        assert_eq!(file_name(""), "_");
    }

    /// A library in a fresh temporary folder: keyed instrument `a` with a
    /// preset, organ `o` with a preset, and a stray folder `x`.
    fn mixed_library(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("library-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (folder, preset) in [("a", "A"), ("o", "O")] {
            std::fs::create_dir_all(dir.join(INSTRUMENTS).join(folder).join(PRESETS)).unwrap();
            std::fs::write(dir.join(INSTRUMENTS).join(folder).join(INSTRUMENT), "()").unwrap();
            std::fs::write(dir.join(INSTRUMENTS).join(folder).join(PRESETS).join(format!("{preset}.ron")), "()")
                .unwrap();
        }
        std::fs::create_dir_all(dir.join(INSTRUMENTS).join("x")).unwrap();
        let entry = |folder: &str, model| InstrumentEntry {
            folder: folder.into(),
            identity: Identity { name: folder.into(), variant: String::new() },
            model,
        };
        let preset = |name: &str, folder: &str| PresetEntry {
            name: name.into(),
            instrument: folder.into(),
            file: format!("{name}.ron"),
        };
        let index = Index {
            instruments: vec![entry("o", ModelKind::Organ), entry("a", ModelKind::Keyed)],
            presets: vec![preset("O", "o"), preset("A", "a")],
        };
        std::fs::write(dir.join(INDEX), to_ron(&index).unwrap()).unwrap();
        dir
    }

    #[test]
    fn a_writer_replaces_its_own_model_and_keeps_the_others() {
        let dir = mixed_library("replace");
        let library = Writer::create(&dir, ModelKind::Organ).unwrap().finish().unwrap();
        assert_eq!(library.instruments().iter().map(|e| e.folder.as_str()).collect::<Vec<_>>(), ["a"]);
        assert_eq!(library.presets().iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["A"]);
        assert!(library.organs().is_empty() && library.organ_presets().is_empty());
        assert!(!dir.join(INSTRUMENTS).join("o").exists() && !dir.join(INSTRUMENTS).join("x").exists());
        let library = Writer::create(&dir, ModelKind::Keyed).unwrap().finish().unwrap();
        assert!(library.instruments().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn listings_split_by_model() {
        let dir = mixed_library("split");
        std::fs::remove_dir_all(dir.join(INSTRUMENTS).join("x")).unwrap();
        let library = Library::open(&dir).unwrap();
        assert_eq!(library.instruments()[0].folder, "a");
        assert_eq!(library.organs()[0].folder, "o");
        assert_eq!(library.organ_presets()[0].name, "O");
        assert!(matches!(library.instrument(&library.organs()[0]), Err(Error::Model { .. })));
        assert!(matches!(library.organ_preset(&library.presets()[0]), Err(Error::Model { .. })));
        let organs = Writer::create(&dir, ModelKind::Organ).unwrap();
        assert!(matches!(organs.rooms(&[]), Err(Error::Writing { .. })));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_organ_names_the_rooms_it_shares() {
        use crate::room::RoomSource;
        let room = |name: &str| Room { name: name.into(), mix_scale: 1.0, source: RoomSource::Legacy };
        let dir = mixed_library("organ-rooms");
        let keyed = Writer::create(&dir, ModelKind::Keyed).unwrap();
        assert!(matches!(keyed.organ_rooms(&[]), Err(Error::Writing { .. })));
        keyed.rooms(&[room("Hall"), room("Plate")]).unwrap();
        assert!(keyed.finish().unwrap().organ_rooms().unwrap().is_empty());
        // An organ writer starts its rooms over, and a keyed one leaves them.
        let organs = Writer::create(&dir, ModelKind::Organ).unwrap();
        organs.organ_rooms(&[RoomRef::Shared("Plate".into()), RoomRef::Own(room("Nave"))]).unwrap();
        let library = organs.finish().unwrap();
        let names: Vec<_> = library.organ_rooms().unwrap().into_iter().map(|r| r.name).collect();
        assert_eq!(names, ["Plate", "Nave"]);
        assert_eq!(library.rooms().unwrap().len(), 2);
        std::fs::write(dir.join(ORGAN_ROOMS), to_ron(&vec![RoomRef::Shared("Abbey".into())]).unwrap()).unwrap();
        assert!(matches!(library.organ_rooms(), Err(Error::UnknownRoom { .. })));
        let library = Writer::create(&dir, ModelKind::Organ).unwrap().finish().unwrap();
        assert!(library.organ_rooms().unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn folders_name_the_identity() {
        let id = |name: &str, variant: &str| Identity { name: name.into(), variant: variant.into() };
        assert_eq!(folder_name(&id("steinwayny", "")), "steinwayny");
        assert_eq!(folder_name(&id("ruckers", "a")), "ruckers-a");
    }
}
