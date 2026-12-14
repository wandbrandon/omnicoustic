//! Engine configuration: output, effects, soundboard, mic delays and room.
use super::*;

#[derive(Debug, Clone)]
pub struct Config {
    pub sample_rate: u32,
    pub max_voices: usize,
    /// Soft polyphony (the Max Polyphony option; 1 when the preset is
    /// monophonic): above it the quietest stealable voice fades out
    /// (`lc::soft_steal`).
    pub polyphony: usize,
    /// Largest prepared voice (modes); slots are allocated to this size.
    pub max_modes: usize,
    pub max_block: usize,
    pub queue_capacity: usize,
    /// Threads rendering voices, the audio thread included (0: one per
    /// available core, at most [`DEFAULT_THREADS`]).
    pub threads: usize,
    /// The priority of the threads the audio thread waits for.
    pub priority: Priority,
}

/// The sample rates the engine runs at.
pub const SAMPLE_RATES: std::ops::RangeInclusive<u32> = 8_000..=384_000;

impl Config {
    /// The default configuration at `sample_rate`, with `max_voices` voice
    /// slots and blocks of up to `max_block` frames: refused outside
    /// [`SAMPLE_RATES`] and without voices or frames.
    ///
    /// # Errors
    ///
    /// [`Error::SampleRate`] for a rate outside 8 to 384 kHz; [`Error::Empty`]
    /// for no voice slots or a block of no frames.
    pub fn new(sample_rate: u32, max_voices: usize, max_block: usize) -> Result<Self, Error> {
        if !SAMPLE_RATES.contains(&sample_rate) {
            return Err(Error::SampleRate(sample_rate));
        }
        if max_voices == 0 || max_block == 0 {
            return Err(Error::Empty);
        }
        Ok(Self { sample_rate, max_voices, max_block, ..Default::default() })
    }
}

/// The thread count `threads: 0` stops at: past it the work outside the
/// voices, which runs on one thread, limits the speed (stress song, M3 Pro:
/// 4 threads 7.1 s, 8 threads 8.2 s).
pub const DEFAULT_THREADS: usize = 4;

impl Default for Config {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            max_voices: 64,
            polyphony: 64,
            max_modes: 256,
            max_block: 2048,
            queue_capacity: 1024,
            threads: 0,
            priority: Priority::default(),
        }
    }
}

/// The output chain after the voices, run at the engine rate (internal
/// rate = host rate, so no resampler).
#[derive(Debug, Clone)]
pub struct OutputConfig {
    /// Routes the active mics (`sends[mic]`) to the bus channels.
    pub mixer: FinalMixerConfig,
    /// Global output gain (dB).
    pub gain_db: f32,
    /// The master gain's linear factor: a layered preset's
    /// part level, so each part's limiter sees the part at its level
    /// (*inferred*: Syngular Keys Flash of Wisdom nulls at −61 dB at the
    /// attack with the level here, −41 dB with it after the limiter); 1
    /// otherwise.
    pub level: f32,
    pub limiter: PeakLimiterConfig,
    /// Room reverb, or `None` when the preset's reverb is off.
    pub reverb: Option<RoomReverbConfig>,
    /// Per-key, per-mic delays, or `None` to feed every mic the same mono
    /// mix.
    pub mic_delays: Option<MicDelayConfig>,
    /// The polynet's soundboard convolution per string group, after the
    /// mic delays; `None` leaves the mics dry.
    pub soundboard: Option<Arc<SoundboardConfig>>,
    /// Per mic (dry, wet) of the room stage (`effects::reverb::mix_gains`);
    /// the dry gain applies with the reverb off too. `None`: (1, 1).
    pub mic_mix: Option<Vec<(f32, f32)>>,
    /// The harp output diffusion (style "ultra"), one filter per active
    /// mic; `None` feeds the harp bus to every mic as is. Used with per-key
    /// delays only.
    pub harp_spatap: Option<Arc<Vec<sp::Filter>>>,
    /// The three effect slots, run on the mic channels after the mic EQ and
    /// before the room reverb.
    pub effects: Option<EffectsConfig>,
}

/// What the effect chain needs besides the rate and layout.
#[derive(Debug, Clone)]
pub struct EffectsConfig {
    pub slots: Vec<effects::chain::SlotConfig>,
    pub wah: effects::WahModel,
}

/// Each source feeds each string group at its gain, and group `g` reaches
/// mic `m` through `impulses[g][m]` (mic gain applied).
#[derive(Debug, Clone)]
pub struct SoundboardConfig {
    pub impulses: Vec<Vec<Vec<f32>>>,
    /// `gains[source][group]`: keys 0..128, then the soundboard / harp bus.
    pub gains: Vec<Vec<f32>>,
    /// Whether the harp also reaches the mics directly. Off for pickup
    /// soundboards, where the direct share and the convolution
    /// together amount to the harp through the group responses.
    pub harp_direct: bool,
}

/// Delays in seconds from `prepare::polynet`: a voice of key `k`
/// reaches mic `m` after `per_key[k][m]`, the soundboard output after
/// `harp[m]`.
#[derive(Debug, Clone)]
pub struct MicDelayConfig {
    pub per_key: Arc<Vec<Vec<f32>>>,
    pub harp: Vec<f32>,
}

/// The room reverb: runs in place on each mic channel before the final mixer, mic `i` convolved with impulse
/// `i % impulses.len()`, then the output high-pass, mixed at the
/// [`OutputConfig::mic_mix`] gains.
#[derive(Debug, Clone)]
pub struct RoomReverbConfig {
    pub impulses: Arc<Vec<Vec<f32>>>,
    pub highpass_hz: f32,
}
