//! Per-key physical parameters: damping, dampers, release noise and the
//! rattle pedal's buzz.
use super::*;

/// Per-key lifecycle inputs, prepared off the audio thread from the note
/// record and the key-state table.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyParams {
    /// The note record the key plays: the key itself, or on
    /// a retuned preset the record its pitch falls on (the Syngular basses:
    /// key − 24). The output stage's per-key buses (mic delays, soundboard
    /// gains, diffusion) are the record's.
    pub record: u8,
    pub damper: KeyDamperConfig,
    /// The strike value's gains under the pinch-harmonic and glissando
    /// pedals, read from curves at the key's pitch ([`lc::voice_gain`]).
    pub pedal_gains: [f32; 2],
    /// The strike point's factor while the pinch-harmonic pedal is down.
    pub pinch_point: f32,
    /// The rattle pedal's record fields ([`RattleParams`]).
    pub rattle: RattleParams,
    /// Seconds: with the damper down the string loses 90 dB in this time
    /// (after [`lc::voice_damping_time`]).
    pub damping_time: f32,
    /// The damping time grows with lift⁴ through this polynomial.
    pub lift_poly: [f32; 4],
    /// Seconds; a voice fades out after three times this.
    pub max_seconds: f32,
    /// Damper noise of the key, or `None` when it is silent.
    pub damper_noise: Option<DamperNoiseConfig>,
    /// dB: how far a re-strike pulls an older voice down over 50 ms.
    pub restrike_db: f32,
    /// Seconds: a strike within this time of the key's last voice carries
    /// some of it over.
    pub restrike_window: f32,
    /// Seconds, on harps: max(2 / fundamental, a per-key curve). A re-strike
    /// fades every older voice of the key 90 dB over it (`ReplayFade`).
    /// `None` on other models.
    pub restrike_fade: Option<f32>,
    /// While the key is held the damper noise sees the damper lifted.
    pub held_lift: bool,
    /// The sampled excitation's gain: 10^(L/20) for a curve level L in dB,
    /// times 44100 / sample rate.
    pub excitation_gain: f32,
    /// The percussion's level factor s under the glissando pedal g, which
    /// also scales the sampled excitation: ((s − 1)·g + 1).
    pub glissando_level: f32,
    /// Seconds: the plane transfer's time, 0 for none (`PlaneTransfer`).
    pub plane_transfer: f32,
    /// The second source fades 90 dB over the damper time divided by this
    /// (`SecondFade`); 0 on most models.
    pub second_fade: f32,
    /// The record's pitch (semitones), for the portamento.
    pub pitch: f32,
    /// Voices a string may hold before the quietest is faded out; 0 for no
    /// cap.
    pub string_cap: Option<u32>,
    /// The key-release noise player gain.
    pub release_level: f32,
    /// The key's scale on the release value (1 in mint condition).
    pub release_sensitivity: f32,
    /// The damper's low band, or `None` when the model has none.
    pub damper_band: Option<DamperBandConfig>,
    /// The damper's per-mode coupling, or `None` without it.
    pub damper_coupling: Option<DamperCouplingConfig>,
    /// The key's NFX fields, when the preset sets a vibrato or a tremolo.
    pub nfx: Option<nfx::NfxParams>,
}

/// The damper coupling profile of a mode at `hz`: −cos(2π·hz·x / f₀)·exp(−hz / rolloff).
pub(crate) fn damper_profile(hz: f32, position: f32, f0: f32, rolloff: f32) -> f32 {
    -(hz * (position * std::f32::consts::TAU / f0)).cos() * (hz * (-1.0 / rolloff)).exp()
}

/// The released-key damper coupling of one key. While the damper is down
/// the coupling is c = (1 − lift)·`lift_coupling`. Each mode m whose
/// merged-table index is below the primary row count gets the profile
/// p = −cos(f·2π·x / f0)·exp(−f / `rolloff`), x the damper position, f0 the
/// voice's reference-row frequency (`fundamental` without one). Its damping
/// becomes d + c·p + δ, where δ keeps the summed mode energy over one
/// 64-frame block what it was without the coupling:
/// δ = −ln(E₀/E₁)/(2τ), Eₓ = Σ eₘ·exp(−2τ·dₘ(ₓ)).
/// With the damper position below 1/8, every mode's profile also gets
/// `curve(f)·(1 − 8x)`, the curve being over Hz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamperCouplingConfig {
    pub position: f32,
    pub fundamental: f32,
    pub rolloff: f32,
    pub lift_coupling: f32,
    /// The curve over Hz: its first `curve_len` knots and values (the
    /// Clavinet D6's has 14; the trial follows all of them).
    pub curve_knots: [f32; 16],
    pub curve_values: [f32; 16],
    pub curve_len: usize,
}

/// The released-key damper band of one key (`lo` capped at 0.99·`hi`).
/// While the damper is engaged and the string's energy (the sum of its
/// modes' squared phasor magnitudes at amplitude 1) is below
/// `threshold / max(1e-4, v²)` (v the strike value), the damper rate of
/// modes below `hi` is multiplied by `weight`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamperBandConfig {
    pub threshold: f32,
    pub weight: f32,
    pub lo: f32,
    pub hi: f32,
}

/// The key-release noise: the sample at the engine rate and the slice list.
#[derive(Debug, Clone, Default)]
pub struct KeyReleaseNoise {
    pub samples: Vec<f32>,
    pub slices: Vec<kr::Slice>,
}

/// Per-key damper noise inputs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamperNoiseConfig {
    /// Linear level.
    pub level: f32,
    /// Knee of the contact nonlinearity.
    pub knee: f32,
    /// Seconds: the fastest lift change follows the damper's shortest fall
    /// time.
    pub fall_min: f32,
    /// Hz: the noise is modulated at the string's fundamental.
    pub fundamental: f32,
    /// The equalizer bands (kind, Hz, dB, q).
    pub bands: [(effects::eq::BandKind, f32, f32, f32); 3],
}

/// Keys at or above this MIDI note have no damper in banks without
/// per-key data ([`KeyParams::provisional`]).
pub const FIRST_UNDAMPED_KEY: u8 = 89;

/// Damping time of [`KeyParams::provisional`] (about 25/s of added damping).
pub(crate) const PROVISIONAL_DAMPING_TIME: f32 = 0.4;

/// Damper fall time of [`KeyParams::provisional`].
pub(crate) const PROVISIONAL_FALL_SECONDS: f32 = 0.004;

impl KeyParams {
    /// Stand-in values for banks that carry no recovered per-key data
    /// (hand-built test banks).
    pub fn provisional(key: u8) -> Self {
        Self {
            record: key,
            pedal_gains: [1.0; 2],
            pinch_point: 1.0,
            rattle: RattleParams::default(),
            damper: KeyDamperConfig {
                has_damper: key < FIRST_UNDAMPED_KEY,
                mute_offset: 0.,
                buff_offset: 0.,
                fall_min: PROVISIONAL_FALL_SECONDS,
                fall_max: PROVISIONAL_FALL_SECONDS,
                level_shape: 1.,
            },
            damping_time: PROVISIONAL_DAMPING_TIME,
            lift_poly: [0.; 4],
            max_seconds: 120.,
            damper_noise: None,
            release_level: 0.,
            release_sensitivity: 1.,
            restrike_db: 0.,
            restrike_window: 0.,
            restrike_fade: None,
            held_lift: false,
            excitation_gain: 0.,
            glissando_level: 1.,
            plane_transfer: 0.,
            second_fade: 0.,
            pitch: key as f32,
            string_cap: None,
            damper_band: None,
            damper_coupling: None,
            nfx: None,
        }
    }
}

/// The rattle pedal's note-record fields, curves read at the record's
/// pitch: the fundamental; the grain gain (dB) and the threshold step of
/// the buzz (`rattle::Rattle`); the damper governor's gain and coupling
/// of the pedal's cube ([`lc::damper_rate`]).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RattleParams {
    pub fundamental: f32,
    pub gain_db: f32,
    pub step: f32,
    pub damping: f32,
    pub coupling: f32,
}

#[cfg(test)]
mod damper_profile_tests {
    #[test]
    fn profile_matches_the_trial_for_a0() {
        // An A0 voice: x 0.13210598, f0 27.145422, rolloff 3000.
        for (hz, want) in
            [(27.15f32, -0.6688f32), (54.64, 0.0980), (81.80, 0.7803), (109.23, 0.9453), (191.51, -0.8539)]
        {
            let p = super::damper_profile(hz, 0.132_105_98, 27.145_422, 3000.0);
            assert!((p - want).abs() < 2e-3, "{hz}: {p} vs {want}");
        }
    }
}
