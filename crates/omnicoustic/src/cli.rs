//! The command lines of the renderers and probes: flags read the same way,
//! the library opened and the instrument and preset found the same way.
use crate::library::Library;
use crate::{Instrument, Patch, Preset};
use std::str::FromStr;

/// Why a command line could not be carried out: what it lacks or gets
/// wrong, or the engine's own failure.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("give {0}")]
    Missing(String),
    /// A flag used in a way it cannot be, and how to use it.
    #[error("{0}")]
    Usage(&'static str),
    #[error("{flag} {value}: not a number")]
    NotANumber { flag: String, value: String },
    #[error("--bit-depth {0}: only 32 (float) is written")]
    BitDepth(String),
    #[error("--layer {index}: the preset has {parts} parts")]
    NoLayer { index: usize, parts: usize },
    #[error(transparent)]
    Engine(#[from] crate::Error),
}

/// A probe that prepares a key itself reports the preparation's failure
/// as the engine would.
impl From<prepare::Error> for Error {
    fn from(source: prepare::Error) -> Self {
        Error::Engine(source.into())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// A saved preset and the instrument it plays on: the keyed instrument its
/// identity names, else the organ or violin that reads it.
fn saved_anywhere(library: &Library, text: &str) -> Result<(Instrument, Patch)> {
    let keyed = match crate::user_presets::from_ron(text) {
        Ok(preset) => return Ok((library.playing(&preset)?, Patch::Keyed(preset))),
        Err(error) => error,
    };
    for name in library.organs().into_iter().chain(library.violins()) {
        let inst = library.instrument(name)?;
        if let Ok(patch) = inst.saved(text) {
            return Ok((inst, patch));
        }
    }
    Err(keyed.into())
}

/// A program's arguments, without its name.
#[derive(Debug)]
pub struct Args(Vec<String>);

impl Args {
    /// This process's arguments.
    pub fn from_env() -> Self {
        Args(std::env::args().skip(1).collect())
    }

    /// Whether `flag` is given.
    pub fn flag(&self, flag: &str) -> bool {
        self.0.iter().any(|a| a == flag)
    }

    /// The token after position `i`, unless it is another flag (starts with
    /// `--`; a negative number such as `-3.5` is a value).
    fn after(&self, i: usize) -> Option<&str> {
        self.0.get(i + 1).map(String::as_str).filter(|v| !v.starts_with("--"))
    }

    /// What follows the first `flag`: `None` when the flag is not given or
    /// is followed by nothing or by another flag (`--preset --dry`).
    pub fn value(&self, flag: &str) -> Option<String> {
        self.0.iter().position(|a| a == flag).and_then(|i| self.after(i)).map(str::to_owned)
    }

    /// The arguments that are neither flags nor the values of the flags in
    /// `with_value` (the other flags are switches).
    pub fn positional(&self, with_value: &[&str]) -> Vec<&str> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.0.len() {
            let a = self.0[i].as_str();
            if with_value.contains(&a) && self.after(i).is_some() {
                i += 1;
            } else if !a.starts_with("--") {
                out.push(a);
            }
            i += 1;
        }
        out
    }

    /// What follows `flag`, which must be given ("give FLAG").
    ///
    /// # Errors
    ///
    /// [`Error::Missing`] when the flag is not given.
    pub fn need(&self, flag: &str) -> Result<String> {
        self.value(flag).ok_or_else(|| Error::Missing(flag.to_owned()))
    }

    /// What follows each `flag`, for a flag given more than once (`None`
    /// for one with nothing or another flag after it).
    pub fn values<'a>(&'a self, flag: &'a str) -> impl Iterator<Item = Option<&'a str>> + 'a {
        self.0.iter().enumerate().filter(move |(_, a)| *a == flag).map(|(i, _)| self.after(i))
    }

    /// The number following `flag`, if it is given ("FLAG V: not a number").
    ///
    /// # Errors
    ///
    /// [`Error::NotANumber`] when what follows the flag does not read as a `T`.
    pub fn number<T: FromStr>(&self, flag: &str) -> Result<Option<T>> {
        self.value(flag)
            .map(|v| v.parse().map_err(|_| Error::NotANumber { flag: flag.to_owned(), value: v }))
            .transpose()
    }

    /// The instrument library: `--library DIR`, else the default one.
    ///
    /// # Errors
    ///
    /// No library at the folder given or at the default place, or one whose index does not read.
    pub fn library(&self) -> Result<Library> {
        match self.value("--library") {
            Some(dir) => Ok(Library::open(dir)?),
            None => Ok(Library::open_default()?),
        }
    }

    /// The patch the command line names, and the instrument it plays on,
    /// keyed or organ: `--preset-file FILE.ron` (a saved preset, on the
    /// instrument its identity names), else the factory preset
    /// `--preset NAME` (looked for across the library). `--instrument NAME`
    /// names the instrument instead. `None` when neither preset is given.
    /// The switches are applied.
    ///
    /// # Errors
    ///
    /// A preset file that does not read, a preset no instrument of the library has or plays,
    /// or an instrument the library lacks.
    pub fn patch(&self, library: &Library) -> Result<Option<(Instrument, Patch)>> {
        let named = self.value("--instrument").map(|name| library.instrument(&name)).transpose()?;
        let (mut inst, patch) = match (self.value("--preset-file"), self.value("--preset")) {
            (Some(path), _) => {
                let text = std::fs::read_to_string(&path).map_err(|source| crate::Error::ReadFile { path, source })?;
                match named {
                    Some(inst) => {
                        let patch = inst.saved(&text)?;
                        (inst, patch)
                    }
                    None => saved_anywhere(library, &text)?,
                }
            }
            (None, Some(name)) => {
                let inst = match named {
                    Some(inst) => inst,
                    None => library.find(&name)?,
                };
                let patch = inst.patch(&name)?;
                (inst, patch)
            }
            (None, None) => return Ok(None),
        };
        self.switch(&mut inst);
        Ok(Some((inst, patch)))
    }

    /// [`Self::patch`] for a program that plays keyed instruments only.
    ///
    /// # Errors
    ///
    /// As [`Self::patch`], and an organ's or a violin's preset.
    pub fn preset(&self, library: &Library) -> Result<Option<(Instrument, Preset)>> {
        match self.patch(library)? {
            Some((inst, Patch::Keyed(preset))) => Ok(Some((inst, preset))),
            Some((_, Patch::Organ(_) | Patch::Violin(_))) => {
                Err(Error::Usage("this program plays keyed instruments, not an organ's or a violin's preset"))
            }
            None => Ok(None),
        }
    }

    /// Applies the switches to `inst`'s players: `--dry` (no rooms),
    /// `--no-soundboard` (no per-mic soundboard impulses), `--no-noises`
    /// (no recorded action noises) and `--trial-mute` (an organ's demo-muted
    /// keys stay silent). A switch for a part the instrument lacks does
    /// nothing.
    pub fn switch(&self, inst: &mut Instrument) {
        inst.set_trial_mute(self.flag("--trial-mute"));
        if self.flag("--dry") {
            inst.set_rooms(Vec::new());
        }
        if self.flag("--no-soundboard") {
            inst.set_soundboard(false);
        }
        if self.flag("--no-noises") {
            inst.set_noises(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Args {
        Args(words.iter().map(|w| (*w).to_owned()).collect())
    }

    #[test]
    fn a_flag_after_a_flag_is_not_its_value() {
        let a = args(&["--preset", "--dry", "--midi", "song.mid", "--gain", "-3.5", "--last"]);
        assert_eq!(a.value("--preset"), None);
        assert!(a.flag("--dry"));
        assert_eq!(a.value("--midi").as_deref(), Some("song.mid"));
        assert_eq!(a.number::<f64>("--gain").unwrap(), Some(-3.5));
        assert_eq!(a.value("--last"), None);
        assert!(matches!(a.need("--preset"), Err(Error::Missing(_))));
        assert_eq!(a.values("--preset").collect::<Vec<_>>(), [None]);
    }

    #[test]
    fn positional_arguments_skip_flags_and_their_values() {
        let a = args(&["a.wav", "--midi", "m.mid", "--dry", "b.wav", "--only", "--dry"]);
        assert_eq!(a.positional(&["--midi", "--only"]), ["a.wav", "b.wav"]);
        assert_eq!(a.positional(&[]), ["a.wav", "m.mid", "b.wav"]);
    }
}
