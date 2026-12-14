//! Why a preparation failed.

/// Why [`crate::prepare`], or one of its stages, could not prepare a preset
/// or a key.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    /// The bank of the instrument's model.
    #[error("{instrument}: model {model:?}: {source}")]
    Model { instrument: String, model: String, source: Box<Error> },
    /// Every key failed; `source` is the first key's reason.
    #[error("preset {preset:?} prepared no keys: {source}")]
    NoKeys { preset: String, source: Box<Error> },
    #[error("preset {preset:?} output stage: {source}")]
    Output { preset: String, source: Box<Error> },
    /// A harpsichord register's model.
    #[error("register {index} ({name:?} {variant:?}): {source}")]
    Register { index: usize, name: String, variant: String, source: Box<Error> },
    /// A stage of the preparation, named.
    #[error("{what}: {source}")]
    Stage { what: &'static str, source: Box<Error> },
    /// A model or preset curve that can't be read.
    #[error("{what}: {error}")]
    Curve {
        what: &'static str,
        #[source]
        error: library::CurveError,
    },
    #[error("model curve {what}: {error}")]
    ModelCurve {
        what: &'static str,
        #[source]
        error: library::CurveError,
    },
    #[error("preset {what}: {error}")]
    PresetCurve {
        what: &'static str,
        #[source]
        error: library::CurveError,
    },
    #[error("model curve {0} is empty")]
    EmptyModelCurve(&'static str),
    /// A curve, list or table with fewer components than the stage reads.
    #[error("{what} must have {count} components")]
    Components { what: &'static str, count: &'static str },
    #[error("{0} curve: two components expected")]
    TwoComponents(&'static str),
    #[error("{what}: {pitches} pitches for {curves} curves")]
    Family { what: &'static str, pitches: usize, curves: usize },
    #[error("{what} has no key {key}")]
    NoKey { what: &'static str, key: u32 },
    #[error("{0} shorter than the key grid")]
    ShorterThanGrid(&'static str),
    #[error("key damping time has no entry for key {0}")]
    KeyDampingTime(u8),
    #[error("key {0} has no tuning descriptor")]
    NoTuning(i32),
    #[error("mode array {0} does not exist")]
    NoModeArray(usize),
    #[error("secondary strings: {components} components but {ratios} ratios")]
    SecondaryStrings { components: usize, ratios: usize },
    #[error("generator plane count {0} outside 1..=3")]
    Planes(usize),
    #[error("excitation mode {0:?} is not translated")]
    ExcitationMode(physics::excitation::Mode),
    #[error("model string primary share = {0}: the primary/secondary string blend is not translated")]
    StringShare(f32),
    #[error("the head response has {0} channels, not 6 (\"Wrong shb\")")]
    HeadChannels(usize),
    #[error("no built-in room named {0:?}")]
    NoRoom(String),
    #[error("room {0:?} is the legacy reverb (only synthesized rooms are translated)")]
    LegacyRoom(String),
    #[error("room {0:?} is an impulse file (only synthesized rooms are translated)")]
    ImpulseRoom(String),
    #[error("Bounce Sync Speed {0} is not a note value")]
    BounceSync(i32),
    #[error("model has no key rows")]
    NoKeyRows,
    /// A model, preset or argument this stage cannot use, and how.
    #[error("{0}")]
    Unusable(&'static str),
    #[error("{stage}: {source}")]
    Domain { stage: &'static str, source: dsp::math::DomainError },
    #[error("{stage}: {source}")]
    HarpDescription { stage: &'static str, source: physics::harp_description::Error },
    #[error("{0}")]
    NoteRecord(#[source] physics::note_record::Error),
    #[error("{stage}: {source}")]
    RowLevels { stage: &'static str, source: physics::note_record::RowLevelError },
    #[error("{stage}: {source}")]
    NoteOn { stage: &'static str, source: physics::note_on::Error },
    #[error("{stage}: {source}")]
    ModePreparation { stage: &'static str, source: physics::mode_preparation::Error },
    #[error("mode amplitudes (array {array}): {source}")]
    ArrayAmplitudes { array: usize, source: physics::mode_amplitudes::Error },
    #[error("mode amplitudes (string {string}): {source}")]
    StringAmplitudes { string: usize, source: physics::mode_amplitudes::Error },
    #[error("{stage}: {source}")]
    ModeWeights { stage: &'static str, source: physics::mode_weights::Error },
    #[error("{stage}: {source}")]
    PhysicalInputs { stage: &'static str, source: physics::physical_inputs::Error },
    #[error("physical mode construction failed: {0}")]
    PhysicalModes(#[source] physics::physical_modes::Error<Box<Error>>),
    #[error("{stage}: {source}")]
    KeyPhysics { stage: &'static str, source: physics::key_physics::Error },
    #[error("{stage}: {source}")]
    BoundaryResponse { stage: &'static str, source: physics::boundary_response::Error },
    #[error("{stage}: {source}")]
    StretchTuning { stage: &'static str, source: physics::stretch_tuning::Error },
    #[error("{stage}: {source}")]
    Tuning { stage: &'static str, source: physics::tuning::Error },
    #[error(transparent)]
    Effect(#[from] effects::Error),
    #[error(transparent)]
    Engine(#[from] engine::Error),
    #[error("model key rows reach key {0}, past MIDI's 127")]
    KeyRows(u32),
}

impl From<&'static str> for Error {
    fn from(why: &'static str) -> Self {
        Error::Unusable(why)
    }
}

impl Error {
    /// This error as the cause of stage `what`.
    pub(crate) fn during(self, what: &'static str) -> Self {
        Error::Stage { what, source: Box::new(self) }
    }
}
