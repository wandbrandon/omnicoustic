//! Why the plugin could not start, play or keep its state. The host gets
//! each as a `PluginError` holding it.

/// What went wrong outside the editor.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("no thread for the engine: {0}")]
    EngineThread(#[source] std::io::Error),
    #[error("a sample rate of {0} Hz is outside 8 to 384 kHz")]
    SampleRate(f64),
    #[error("no output port")]
    NoOutputPort,
    #[error("the output is not 32-bit float")]
    OutputFormat,
    #[error("the output is not stereo")]
    NotStereo,
    #[error("not an Omnicoustic state")]
    NotOurState,
    #[error("the state is cut short")]
    TruncatedState,
    #[error("state version {0} is not known")]
    StateVersion(u32),
    #[error("the preset could not be written: {0}")]
    WritePreset(#[source] ron::Error),
    #[error("the saved preset is not text: {0}")]
    PresetText(#[source] std::str::Utf8Error),
    #[error("the saved preset could not be read: {0}")]
    ReadPreset(#[source] ron::error::SpannedError),
    #[error("the saved preset: {0}")]
    Preset(#[source] omnicoustic::Error),
}
