//! Why a library could not be read or written, a sample decoded or a
//! parameter set.
use crate::instrument::Identity;
use std::path::PathBuf;

/// Why [`crate::Library`] or [`crate::files::Writer`] failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot read {}: {source}", .path.display())]
    Read { path: PathBuf, source: std::io::Error },
    #[error("cannot list {}: {source}", .path.display())]
    List { path: PathBuf, source: std::io::Error },
    #[error("cannot create {}: {source}", .path.display())]
    Create { path: PathBuf, source: std::io::Error },
    #[error("cannot write {}: {source}", .path.display())]
    Write { path: PathBuf, source: std::io::Error },
    #[error("cannot remove {}: {source}", .path.display())]
    Remove { path: PathBuf, source: std::io::Error },
    /// A file that is not RON of its type.
    #[error("{}: {source}", .path.display())]
    Parse { path: PathBuf, source: Box<ron::error::SpannedError> },
    /// A file with a `NaN` or an infinity among its numbers.
    #[error("{}: {source}", .path.display())]
    NotFinite { path: PathBuf, source: crate::finite::NotFinite },
    #[error("{0}")]
    Serialize(#[source] Box<ron::Error>),
    #[error("{}: {source}", .path.display())]
    Sample { path: PathBuf, source: WavError },
    /// The index and the folders disagree.
    #[error("{}: {why}; the index no longer matches the files (write the library again)", .dir.display())]
    Stale { dir: PathBuf, why: Mismatch },
    #[error("{}: the instrument {found:?} where {} lists {listed:?}", .path.display(), crate::files::INDEX)]
    InstrumentIdentity { path: PathBuf, found: Box<Identity>, listed: Box<Identity> },
    #[error("{}: the preset {found:?} where {} lists {listed:?}", .path.display(), crate::files::INDEX)]
    PresetName { path: PathBuf, found: String, listed: String },
    #[error("two instruments go in the folder {0:?}")]
    SameFolder(String),
    #[error("no instrument {identity:?} for preset {name:?}")]
    NoInstrument { identity: Box<Identity>, name: String },
    #[error("two presets named {name:?}, or kept in {folder}/{file}")]
    SamePreset { name: String, folder: String, file: String },
    #[error("{folder} sample {index}: {source}")]
    SampleAudio { folder: String, index: usize, source: WavError },
    /// An instrument or preset read as another model's.
    #[error("{}: a {found:?} instrument's file, read as a {asked:?} one", .path.display())]
    Model { path: PathBuf, found: crate::files::ModelKind, asked: crate::files::ModelKind },
    /// An organ's room list names a shared room `rooms.ron` lacks.
    #[error("{}: the room {name:?} is not in rooms.ron", .path.display())]
    UnknownRoom { path: PathBuf, name: String },
    #[error("a writer of the {writing:?} instruments asked to write a {asked:?} one")]
    Writing { writing: crate::files::ModelKind, asked: crate::files::ModelKind },
}

impl From<ron::Error> for Error {
    fn from(source: ron::Error) -> Self {
        Error::Serialize(Box::new(source))
    }
}

/// How the index and the library's folders disagree.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Mismatch {
    #[error("{} lists {listed} instruments, {} holds another number of folders", crate::files::INDEX, .folders.display())]
    InstrumentCount { listed: usize, folders: PathBuf },
    #[error("no {}", .0.display())]
    Missing(PathBuf),
    #[error("{} lists {listed} presets of {instrument}, {} holds {files}", crate::files::INDEX, .folder.display())]
    PresetCount { listed: usize, instrument: String, folder: PathBuf, files: usize },
    #[error("{} has preset {preset:?} play {instrument:?}, which it does not list", crate::files::INDEX)]
    UnlistedInstrument { preset: String, instrument: String },
}

/// Why audio could not be written as, or read from, a 32-bit float WAV.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WavError {
    #[error("a WAV file holds 1 to {max} channels, not {0}", max = u16::MAX)]
    Channels(usize),
    #[error("channels of different lengths")]
    UnequalChannels,
    #[error("too long for a WAV file")]
    TooLong,
    #[error("not a WAV file")]
    NotWav,
    #[error("a WAV chunk runs past the end")]
    Truncated,
    #[error("a WAV file without its format")]
    NoFormat,
    #[error("a WAV file without data")]
    NoData,
    #[error("a WAV file of format {tag}, {bits} bits and {channels} channels, not 32-bit float")]
    Format { tag: u16, bits: u16, channels: usize },
    #[error("WAV data that is not whole frames")]
    PartialFrame,
}

/// Why a preset parameter could not be read or set.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ParameterError {
    #[error("no scalar parameter {0:?}")]
    Unknown(String),
    #[error("{identifier} = {value} is outside {min}..={max}")]
    OutOfRange { identifier: &'static str, value: f32, min: f32, max: f32 },
    #[error("{identifier} takes whole numbers, got {value}")]
    NotWhole { identifier: &'static str, value: f32 },
}
