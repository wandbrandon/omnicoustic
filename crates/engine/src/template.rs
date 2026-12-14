//! Per-note voice templates: the prepared resonator bank of one key and
//! velocity layer, its glide and its celeste equalizer.
use super::*;

/// The celeste equalizer of one strike (see `prepare::celeste`): the
/// band spec and the linear gains of the planes and of the second source's
/// percussion channels.
#[derive(Debug, Clone, PartialEq)]
pub struct CelesteEq {
    pub spec: effects::eq::EqSpec,
    pub plane_gain: f32,
    pub second_gain: f32,
    /// The noise buffer's gain while it is equalized.
    pub noise_gain: f32,
}

/// One prepared voice: exactly the inputs [`ModeBank`] needs (mirrors
/// `prepare::note::reference_note::PreparedVoice`).
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceTemplate {
    pub feedback: Vec<f32>,
    pub excitation: Vec<f32>,
    pub old: Vec<f32>,
    pub current: Vec<f32>,
    pub layout_shift: u32,
    pub driven: bool,
    /// The amplitude floor below which (squared, as an energy) the voice
    /// drops a mode (`Voice::prune`); 0: never.
    pub floor: f32,
    /// The most modes any strike of this key can keep (the merged table's
    /// size, rounded up to the layout width): voices are sized by it, as a
    /// strike's own perturbation can keep more modes than the prepared
    /// layer at its velocity.
    pub max_modes: usize,
    /// The smallest damping (1/s, at least 1) among the components of the
    /// reference row, read by the damper governor setup. `None` falls back
    /// to the smallest over all modes.
    pub reference_damping: Option<f32>,
    /// The gain the template was prepared at; the action noise sample of
    /// the voice is scaled by it (with the velocity scale).
    pub voice_gain: f32,
    /// The strike value, compared at a re-strike.
    pub strike: f32,
    /// The strike's pitch glide, `None` when it is below its threshold
    /// from the start. The template's feedback is already at the factor
    /// of the first block.
    pub glide: Option<TemplateGlide>,
    /// The onset window the string output is multiplied by, sample by
    /// sample from the voice's first sample.
    pub onset: Option<lc::OnsetEnvelope>,
    /// The plane delay lines' setup (`physics::plane_delay`), one line per
    /// plane.
    pub plane_delay: Option<physics::plane_delay::Setup>,
    /// Modes per generator plane, in mode order. Each plane feeds its own
    /// soundboard group (kept apart when the counts match). Empty: one plane
    /// of all modes.
    pub planes: Vec<usize>,
    /// The soundboard group each plane feeds; empty: plane p feeds group
    /// p (the last group for planes beyond the count).
    pub plane_groups: Vec<usize>,
    /// The pickup chain the first plane runs through after the voice gain
    /// (electric pianos), `None` elsewhere.
    pub pickup: Option<physics::tine::Pickup>,
    /// Before the diffusion: the folded plane becomes `s + k1·s²` and the
    /// bus output (the harp send) `m + k2·m²`, with `m` = the folded plane
    /// plus second-source channel 0 taken before the plane's term.
    pub quadratic: (f32, f32),
    /// The bus output's weights of the folded plane and of second-source
    /// channel 0: 2(1 − b) and 2(a(1 − b) + b(1 − a)) with a the second
    /// source's share on plane 0 and b a second per-voice share ((1, 1) for
    /// b = 0.5).
    pub send_weights: (f32, f32),
    /// The key-release player's level offset (dB, applied as 10^(d/40))
    /// and release position offset, drawn at its arming.
    pub release_offsets: (f32, f32),
    /// The band factors a later carried strike takes over
    /// (`physics::mode_preparation::walk_carried_bands`).
    pub bands: physics::note_on::BandFactors,
    /// The celeste equalizer, when the celeste is on.
    pub celeste_eq: Option<Arc<CelesteEq>>,
    /// After the celeste equalizer: the gains of the first plane and of the
    /// percussion channels; a guitar legato note's (by its direction), 1
    /// otherwise.
    pub string_gain: (f32, f32),
    /// The equalizer before the gains: a guitar note off its default string
    /// runs the first plane and the percussion channels through the string
    /// table's bands scaled by [`GuitarNote::eq`].
    pub string_eq: Option<Arc<effects::eq::EqSpec>>,
    /// The voice equalizer that kind-5 models build from the
    /// spectrum profile (`prepare::spectrum_eq`), run on the first plane
    /// after the pickup chain.
    pub spectrum_eq: Option<Arc<effects::eq::EqSpec>>,
    /// The attack envelope's length in samples (Attack Envelope · rate; 0 =
    /// off).
    pub attack_samples: u32,
    /// The same for a bounce re-strike (Bounce Envelope).
    pub bounce_attack_samples: u32,
    /// The diffusion filters (design A), one per active mic in mic order;
    /// `None` when the key's amount leaves it off. Each plane runs through
    /// every filter.
    pub spatap: Option<Arc<Vec<sp::Filter>>>,
    /// The percussion players, channel c for mic c, armed for this strike;
    /// their start is set at note-on.
    pub percussion: Vec<percussion::Channel>,
    /// The players' velocity gain, with [`Self::voice_gain`] on their output
    /// (1 except on the harpsichords).
    pub percussion_gain: f32,
    /// The share of the second source that joins plane 0.
    pub second_pan: f32,
    /// The start delay (samples): rate · max(a curve at the strike value −
    /// a per-key offset, 0) · (1 + jitter·(u − ½)). Both the percussion
    /// players and the generator start this late, so the whole voice waits.
    pub start_delay: u32,
    /// The strike's damping time, seconds, when a modifier redraws it;
    /// otherwise [`KeyParams::damping_time`].
    pub damping_time: Option<f32>,
    /// The key's flight time (`physics::note_on::flight`): the samples the
    /// voice starts later (with the register delay), and the note-on damper
    /// lift speed (per second).
    pub flight: u32,
    pub lift: f32,
    /// The onset player (`physics::key_release::Onset`) armed for this
    /// strike: it plays through the start delay.
    pub onset_player: Option<Arc<kr::OnsetSetup>>,
    /// The damper noise's level variation for this strike (dB; drawn from
    /// the voice state after the percussion players).
    pub damper_noise_db: f32,
    /// The guitar's string event, when it fired at this strike
    /// ([`string_event`]).
    pub string_event: Option<Arc<string_event::Setup>>,
    /// Per mode: the table frequency (Hz) and merged-table index, and the
    /// primary array's row count, for the damper's per-mode laws. Empty:
    /// frequencies are read back from the feedback and no mode is coupled.
    pub mode_hz: Vec<f32>,
    pub mode_index: Vec<u32>,
    pub base_rows: u32,
    /// The merged table's reference-row frequency (component 0), the damper
    /// profile's f0; 0 falls back to the key's.
    pub reference_hz: f32,
    /// The damper drop (electric pianos): the bank that rings
    /// once when the voice's damper falls (`physics::damper_drop`).
    pub damper_drop: Option<Arc<physics::damper_drop::DamperDrop>>,
    /// Blooming (`physics::blooming`): the strike's envelope state and the
    /// per-mode damping profile b_m, or `None`.
    pub blooming: Option<(physics::blooming::Envelope, Arc<Vec<f32>>)>,
}

/// A voice's pitch glide: the law, the factor the modes are tuned to at
/// note-on, the damping scale and each mode's tuning, in template order; a
/// new factor retunes them every [`lc::GLIDE_BLOCK`] samples.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateGlide {
    pub law: lc::PitchGlide,
    pub factor: f32,
    pub scale: f32,
    pub modes: Vec<physics::coefficients::ModeTuning>,
    /// A driven bank's a·cos φ per mode (empty on a free bank).
    pub drive: Vec<f32>,
    /// A free bank's (amplitude·gain, phase) per mode (empty on a driven
    /// bank).
    pub initial: Vec<[f32; 2]>,
}

impl VoiceTemplate {
    pub fn modes(&self) -> usize {
        self.old.len()
    }

    /// Fallback for [`VoiceTemplate::reference_damping`]: the smallest mode
    /// damping (1/s) of the voice, read back from the feedback `-r²` of each
    /// mode (`r = exp(-damping / sr)`).
    pub fn min_damping(&self, sample_rate: u32) -> Option<f32> {
        let width = 2usize.pow(self.layout_shift);
        (0..self.modes())
            .filter_map(|m| {
                let r2 = -*self.feedback.get((m / width) * 2 * width + m % width)?;
                (r2 > 0.).then(|| -0.5 * r2.ln() * sample_rate as f32)
            })
            .reduce(f32::min)
    }
}
