#![forbid(unsafe_code)]
//! A small API over the synthesis: open the instrument library, pick an
//! instrument and a factory preset, then render a [`Score`] offline or
//! stream the player to a host that pulls blocks ([`Player::stream`]).
//!
//! ```no_run
//! let library = omnicoustic::library::Library::open_default()?; // Omnicoustic's own library
//! let inst = library.instrument("k2")?;
//! let mut preset = inst.preset(inst.preset_names()[0])?;
//! preset.set("diapason", 415.0)?.set("character", 1.5)?;
//! let player = inst.player(&preset, 48_000)?;
//! let score = omnicoustic::Score::new(80.0).note(0.0, 1.0, "A4", 80)?;
//! player.render(&score).write_wav("a4.wav")?;
//! # Ok::<(), omnicoustic::Error>(())
//! ```
//!
//! Voices come from the recovered note path (`prepare::note::reference_note`)
//! and play through the real-time `runtime` runtime, the same code
//! as live playback. What is still a stand-in is listed by
//! [`provisional_report`]; nothing here adds new stand-ins.
pub use ::library::Preset;
pub use ::library::parameters::effects::{EFFECT_SLOTS, EFFECT_TYPES, EffectControl, EffectType, EffectValue};
pub use ::library::parameters::{self, Parameter};
pub use ::library::preset::{BinauralHead, Bus, MicSend, Microphone, Microphones, OutputMode};
pub use engine::{PedalInput, SAMPLE_RATES};
pub use prepare::mic_setup::{self, MicModel};

mod activity;
mod audio;
pub mod cli;
mod control;
mod keyboards;
mod keyed;
pub mod library;
mod organ;
mod patch;
mod player;
mod preset;
mod score;
pub mod session;
mod stream;
pub mod user_presets;
mod violin;
pub use ::library::preset::organ::OrganPreset;
pub use ::violin::preset::Preset as ViolinPreset;
pub use activity::Activity;
pub use audio::Audio;
pub use control::{Control, ControlId, ControlKind, Panel, Place, Setting};
pub use keyboards::{Keyboards, MAIN_KEYBOARD, Mapping};
pub use patch::Patch;
/// An organ's console as its preset holds it: whether a keyboard has a
/// stop to play.
pub mod console {
    pub use ::organ::engine::registration::speaks;
}
pub use player::{LIVE_BLOCK, Player, Timing};
pub use prepare::Reverb;
pub use preset::Instrument;
pub use score::{MidiFile, PERCUSSION_CHANNEL, Score, midi_note};
pub use stream::{Controls, MAX_STREAM_BLOCK, MidiMessage, Renderer};

/// Why the library, an instrument, a preset, a score or an output failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Library(#[from] ::library::Error),
    #[error(transparent)]
    Parameter(#[from] ::library::ParameterError),
    #[error(transparent)]
    Wav(#[from] ::library::WavError),
    #[error(transparent)]
    Prepare(#[from] prepare::Error),
    #[error(transparent)]
    Organ(#[from] ::organ::engine::EngineError),
    #[error(transparent)]
    Write(Box<ron::Error>),
    #[error(transparent)]
    Read(Box<ron::error::SpannedError>),
    /// A saved preset with a `NaN` or an infinity among its numbers.
    #[error(transparent)]
    NotFinite(#[from] ::library::NotFinite),
    #[error("cannot read {path}: {source}")]
    ReadFile { path: String, source: std::io::Error },
    #[error(
        "no instrument library: set $OMNICOUSTIC_LIBRARY to one, or build from the repository, which holds library/"
    )]
    NoLibrary,
    #[error("{} has no instrument {name:?}", .dir.display())]
    NoInstrument { dir: std::path::PathBuf, name: String },
    #[error("no instrument in {} has a preset named {preset:?}", .dir.display())]
    NoPresetInstrument { dir: std::path::PathBuf, preset: String },
    #[error("no instrument in {} plays preset {preset:?}", .dir.display())]
    NoPlayingInstrument { dir: std::path::PathBuf, preset: String },
    #[error("{0} has no factory presets")]
    NoPresets(String),
    /// A saved preset's file.
    #[error("{}: {source}", .path.display())]
    Saved { path: std::path::PathBuf, source: Box<Error> },
    #[error("{instrument}: no factory preset named {name:?}")]
    NoFactoryPreset { instrument: String, name: String },
    #[error("{instrument}: no model matches preset {preset:?} (identity {identity:?})")]
    NoModel { instrument: String, preset: String, identity: Box<[String; 3]> },
    #[error("layer {index} ({preset}): {source}")]
    Layer { index: usize, preset: String, source: Box<Error> },
    #[error("note {key} velocity {velocity} out of range")]
    Velocity { key: u8, velocity: u8 },
    #[error("note {key}: start {start} / duration {duration} invalid")]
    NoteTime { key: u8, start: f64, duration: f64 },
    #[error("bad note name {0:?}")]
    NoteName(String),
    #[error("MIDI file: {0}")]
    Midi(&'static str),
    #[error("cannot write {path}: {source}")]
    WriteFile { path: String, source: std::io::Error },
    /// The audio output's own failure, from the host that provides it.
    #[error(transparent)]
    Output(Box<dyn std::error::Error + Send + Sync>),
    /// A preparation that panicked, with the panic's message.
    #[error("the preparation failed: {0}")]
    Panicked(String),
    /// An argument or a state this cannot use, and how.
    #[error("{0}")]
    Unusable(&'static str),
}

impl Error {
    /// [`Error::Panicked`] with the message of a caught panic's `payload`.
    pub(crate) fn panicked(payload: &(dyn std::any::Any + Send)) -> Self {
        let message = payload
            .downcast_ref::<&str>()
            .map(std::string::ToString::to_string)
            .or_else(|| payload.downcast_ref::<String>().cloned());
        Error::Panicked(message.unwrap_or_else(|| "a panic without a message".to_owned()))
    }
}

impl From<ron::Error> for Error {
    fn from(source: ron::Error) -> Self {
        Error::Write(Box::new(source))
    }
}

impl From<ron::error::SpannedError> for Error {
    fn from(source: ron::error::SpannedError) -> Self {
        Error::Read(Box::new(source))
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Remaining stand-ins, voice path first. Printed by the examples so a
/// render is never mistaken for a finished reconstruction.
pub fn provisional_report() -> &'static [&'static str] {
    &[
        "velocity: celeste and humanisation off; the host's global velocity curves unused",
        "note-on: the velocity-layer fallback fixes the perturbation seed per key and velocity; blooming: the envelope's (1 − x) factor is held at 0; hammer bounce: the bounce reset a note-on can request is not yet sent, Bounce Sync takes the host tempo as 120 BPM, and strikes are scheduled at block starts after this block's key events",
        "spectrum inputs: the weight log offset sits in the original's protected value store and is left at 0 rather than decoded; host ln for two log leaves",
        "coupled-solver configuration and diapason scale use self-check / unit values",
        "dampers: released-key damper band and coupling applied per block (the extra-damper d³ term is not, the energy gate is checked per 64-frame block); damper noise: the voice gate bit that switches the noise is not traced (ours runs the noise whenever its level is nonzero), and the noise takes its plane at the voice gain and divides it out",
        "polyphony: Max Polyphony is a host option (Player::set_polyphony, default 96; match the original's own setting when comparing renders)",
        "harp: output gain over keys 21..108 with the soundboard on, 1 without it; update frames 64; the HarpReverb is one instance (the original crossfades two); the harp's velocity scaling is not applied; the damper woosh runs at the celeste factor with the pedal up (the celeste pedal held up); HarpReverb: the FIR design is taken as a windowed sinc (the original's least-squares design is not translated), its level averages Impedance over keys 21..108, and the pedal measure averages max(sustain, lift) over damped keys",
        "room reverb: the Binaural pair mics' (models 10010 and 10011) forced level compensation not modelled; Legacy reverb and Custom impulse rooms not translated; needs the library's rooms (Instrument::set_rooms)",
        "microphones: per-key mic delays and per-mic soundboard impulses (plate model) applied, with the trial's 25-entry mic table; the Binaural pair sits on the preset's head and goes through the package's six-channel head response (three beams per ear)",
        "action noises: recorded percussion (percu*.dat) at the traced voice gain; what selects the recorded key per voice is untraced, so the nearest recorded key's first knock plays at every note-on; 9.2.5 hammer percussion synthesised from the model recipes (the model's recipe list) and played per mic into the voice's second source (variants used = min(mics, variants), level randomiser and pedal/soft voice inputs untraced, start up to 3 samples late); key-release slices (9.2.5 key noise player) at release value 127/128 into the second source; random variation not applied; pedal wooshes start up to one block late, and a nonzero model celeste-woosh depth (needing the untraced celeste pedal state) drops them; the six-channel / mic-response sample types not applied",
        "mode phase offsets: the obfuscated degree scale held at pi",
        "math leaves from the host's libm (log10f, log2, tan, log, pow, expf): the trial's own on macOS, possibly a last bit apart elsewhere",
        "model per preset chosen by its identity (name and variant, else the longest name prefix); the loader's selection code is not traced",
        "not reconstructed, and reached by no factory preset (a scan of all 800 presets): the second-array merge (a note array's merge flag above 0), the primary/secondary string blend (a model blend strictly between 0 and 1) and the banded-noise excitation",
    ]
}
