//! Why an effect, an impulse or a mic setting could not be built.

/// Why an effect could not be built from its settings.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("harp reverb needs 1 or 2 channels, not {0}")]
    HarpReverbChannels(usize),
    #[error("harp reverb allpass gains and delays differ in length")]
    HarpReverbAllpasses,
    #[error("harp reverb channel without combs")]
    HarpReverbNoCombs,
    /// A comb, allpass or predelay shorter than a block.
    #[error("harp reverb line of {line} samples is shorter than a block of {block}")]
    HarpReverbShortLine { line: usize, block: usize },
    #[error("pan {0} outside [-1, 1)")]
    Pan(f32),
    #[error("gain {0} outside the archive range")]
    PanGain(f32),
    #[error("mic send {send}: {source}")]
    MicSend { send: usize, source: Box<Error> },
    #[error("{0} buses: the source accepts 1..=8")]
    Buses(usize),
    #[error("model gain index {0} out of range")]
    ModelGainIndex(u32),
    #[error("gain ramp: non-finite value")]
    GainNotFinite,
    #[error("gain ramp: value out of range")]
    GainOutOfRange,
    #[error("reverb definition has an empty slice group")]
    EmptySliceGroup,
    #[error("reverb synthesis: group without slices")]
    NoSlices,
    /// A filter asked for on fewer than two frequencies: no band to fit.
    #[error("a filter design needs two or more frequencies, not {0}")]
    FilterGrid(usize),
    #[error("a spectrum of {spectrum} values for a grid of {grid} frequencies")]
    SpectrumLength { spectrum: usize, grid: usize },
    #[error("soundboard grid: CFL number must be 1 or 0.5")]
    Cfl,
    #[error("soundboard grid: bridge spans no rows")]
    BridgeRows,
    #[error("soundboard grid: no excitation node on the bridge")]
    NoExcitation,
    #[error("reverb high-pass {0} Hz < 19.9 Hz")]
    ReverbHighpass(f32),
    #[error("mic gain must be positive")]
    MicGain,
    #[error("convolver: zero block")]
    ZeroBlock,
    #[error("convolver: empty plan")]
    EmptyPlan,
    #[error("cannot start the convolver's background thread: {0}")]
    Spawn(std::io::ErrorKind),
}
