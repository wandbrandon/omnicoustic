//! Why the engine refused an output stage or a harp network.

/// Why a [`crate::Config`], [`crate::AudioEngine::set_output`] or
/// [`crate::AudioEngine::set_harp`] was refused.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("sample rate {0} Hz is outside 8 to 384 kHz")]
    SampleRate(u32),
    #[error("an engine without voices or block frames")]
    Empty,
    #[error("the harp's tables do not cover 128 keys and every string")]
    HarpKeys,
    #[error("mic delays do not cover 128 keys and every mic")]
    MicDelayCoverage,
    #[error("mic delays are not finite")]
    MicDelaysNotFinite,
    #[error("soundboard gains must cover 129 sources and every group")]
    SoundboardGains,
    #[error("harp: {0:?}")]
    HarpNetwork(#[source] physics::soundboard::Error),
    #[error(transparent)]
    Effect(#[from] effects::Error),
}
