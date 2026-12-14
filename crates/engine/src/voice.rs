//! A sounding voice: its state, planes and scratch buffers.
use super::*;

/// The release velocity of a note-off that gives none (velocity 0, or a
/// note-on of velocity 0). Under the flat Note-Off Velocity curve every
/// velocity releases at 127/128, which sets the damper's fall time to
/// fall_min·(128/127)^e (NY Steinway D: 10.14 ms, not 10 ms).
pub(crate) const DEFAULT_RELEASE_VELOCITY: u8 = 64;

/// What a voice is doing. A voice moves between phases only through its
/// transitions: `Voice::strike`, `Voice::hold_on_pedal`,
/// `Voice::release_key`, `Voice::release_undropped` and `Voice::free`.
///
/// ```text
/// Free ──strike──▶ Sounding ──hold_on_pedal──▶ Sustained
///   ▲                 │ release_key / release_undropped │
///   │                 ▼                                 ▼
///   └────free────── Released ◀───────────────────────────
/// ```
///
/// A strike also takes a live slot when none is free, and `free` ends a
/// voice from any phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VoicePhase {
    #[default]
    Free,
    /// Key held; damper off.
    Sounding,
    /// Key up but held by the sustain pedal or the sostenuto.
    Sustained,
    /// Key released (or the voice was replaced by a re-strike); the damper
    /// engages unless the key has none.
    Released,
}

/// A voice's phase, written only by the voice's transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Lifecycle(VoicePhase);

impl Voice {
    pub(crate) fn phase(&self) -> VoicePhase {
        self.life.0
    }

    /// Whether the voice holds a note (any phase but free).
    pub(crate) fn is_live(&self) -> bool {
        self.life.0 != VoicePhase::Free
    }

    /// A strike takes the slot: the key is down and the damper off.
    pub(crate) fn strike(&mut self) {
        self.life.0 = VoicePhase::Sounding;
    }

    /// The key of a sounding voice goes up while a pedal holds its damper.
    /// On a model holding the key's lift, a key let go while the damper
    /// stays up clears the drop's switch unless it already ran: the pedal's
    /// release then drops nothing (Clavinet D6 C4).
    pub(crate) fn hold_on_pedal(&mut self) {
        if self.life.0 != VoicePhase::Sounding {
            return;
        }
        self.life.0 = VoicePhase::Sustained;
        if self.held_lift {
            self.damper_drop.disarm();
        }
    }

    /// The voice is released and its damper falls (a released or free voice
    /// stays as it is); its damper drop starts once, at the key-off (not
    /// with the dampers' lag: a Pianet N G1 rings half a period of its
    /// fundamental against the string 512 samples later), at the gain of
    /// the samples held so far.
    /// PROVISIONAL: the start allocates the bank's arrays on the audio
    /// thread.
    pub(crate) fn release_key(&mut self, sample_rate: u32) {
        if !matches!(self.life.0, VoicePhase::Sounding | VoicePhase::Sustained) {
            return;
        }
        self.life.0 = VoicePhase::Released;
        // A muted voice's drop is string sound too (G. Giusti with both
        // registers off: silent through E4 re-strikes).
        self.damper_drop.fall(self.samples as f32, sample_rate as f32, self.muted);
        // On a model holding the key's lift, a key let go while its damper
        // stays up clears the drop's switch (0x1001de258); a key without a
        // damper is such a key.
        if self.held_lift {
            self.damper_drop.disarm();
        }
    }

    /// A live voice is released without its damper drop: a re-strike
    /// replaced it, or every note went off at once.
    pub(crate) fn release_undropped(&mut self) {
        if self.is_live() {
            self.life.0 = VoicePhase::Released;
        }
    }

    /// The voice ends and its slot is free.
    pub(crate) fn free(&mut self) {
        self.life.0 = VoicePhase::Free;
    }
}

/// How a block left a voice ([`Voice::render`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rendered {
    /// A plane failed: the voice ends.
    Failed,
    /// Its own output was `silent`; the diffusion may still ring on.
    Sounding { silent: bool },
    /// A muted voice, judged by its unheard strings' silence and what it
    /// still sends out: its second source, the noise buffer's key release
    /// among it.
    Muted { silent: bool },
}

/// A driven voice's sampled excitation: input n is
/// (1 − damper)·`gain`·`waveform[n]`, the first replaced by exactly 1.
#[derive(Clone)]
pub(crate) struct Drive {
    pub(crate) waveform: Arc<[f32]>,
    pub(crate) gain: f32,
}

/// A note-on's glide from `cents` off toward the note: the ramp `t` falls
/// from 1 by `step` each governor block, the offset following
/// smoothstep(t).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Portamento {
    pub(crate) cents: f32,
    pub(crate) t: f32,
    pub(crate) step: f32,
}

/// One strike's damper band, and the energy below which it weighs in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct StrikeBand {
    pub(crate) band: lc::DamperBand,
    pub(crate) threshold: f32,
}

/// The celeste equalizer's input gains while on: the first plane's, the
/// percussion channels' and the noise buffer's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CelesteGains {
    pub(crate) planes: f32,
    pub(crate) second: f32,
    pub(crate) noise: f32,
}

pub(crate) struct Voice {
    pub key: u8,
    pub life: Lifecycle,
    pub modes: usize,
    pub driven: bool,
    pub layout_shift: u32,
    /// Undamped feedback from the template.
    pub base_feedback: Vec<f32>,
    pub feedback: Vec<f32>,
    pub excitation: Vec<f32>,
    pub old: Vec<f32>,
    pub current: Vec<f32>,
    pub gain: f32,
    /// How far the damper has damped the voice, 0 to 1, and its climb per
    /// frame at the damper's current time.
    pub damping_ramp: f32,
    pub ramp_step: f32,
    /// The damper's last time T (0 before it first sets one): the ramp
    /// climbs at it to 1, the damper lifted again or not.
    pub ramp_time: f32,
    /// The strike's jack delay (the trial's voice +0x134): its register's
    /// jack plus the hammer's flight, in samples (0 for a bounce; 5645,
    /// 963 and 159 on Blüthner Felt I's C2 at velocities 1, 16 and 32).
    /// The note-off and the voice's damper read it.
    pub jack_wait: u32,
    /// A hammer bounce's voice, not its key's strike: no key press waits on
    /// its release ([`Voice::finish`]).
    pub bounce: bool,
    /// Read by the manager (the 1.5× rule, the re-strike carry) and by the
    /// driven input.
    pub damped: f32,
    /// Template voice gain times the velocity scale (action noise level).
    pub noise_gain: f32,
    /// Strike order; larger is newer.
    pub order: u64,
    pub string: Option<u8>,
    /// The harpsichord register (index in the engine's register banks)
    /// the voice plays; a strike only re-strikes its own register's voices.
    pub register: u8,
    /// Samples rendered since the strike and the max-age limit.
    pub samples: u64,
    pub max_age: u64,
    /// What has happened to the note since its strike.
    pub marks: Marks,
    /// Its start delay: the register delay ([`Register::delay`]), the key's
    /// flight time and the template's start delay. A voice's age counts
    /// from its note-on, the wait included.
    pub start: Start,
    /// The generator's sample count at the voice's first sounding sample.
    /// The generator renders whole 64-sample blocks from the start of the
    /// note-on's engine block, counting the waiting ones, and shifts its
    /// output by the rest of the wait: its blocks start where the voice
    /// does, at count 64·⌊(note-on offset in block + wait) / 64⌋.
    pub glide_origin: u64,
    /// The generator's count where the voice was set up: the samples of
    /// the note-on's engine block already past. While the voice waits out
    /// its start the generator counts on from here, and its governor runs
    /// at each 64-sample block ([`Voice::govern_waiting`]).
    pub process_lead: u64,
    /// See [`VoiceTemplate::bands`].
    pub bands: physics::note_on::BandFactors,
    pub plane_transfer: Option<PlaneTransfer>,
    /// The plane delay lines, one per plane.
    pub plane_delay: Vec<physics::plane_delay::Line>,
    pub second_fade: SecondFade,
    /// The sampled excitation of a driven voice (none drives it with
    /// silence), and its per-span input scratch.
    pub drive: Option<Drive>,
    pub drive_buf: Vec<f32>,
    /// The driven bank's per-sample lane sums (reused every block).
    pub bank_lanes: Vec<physics::mode_bank::Lanes>,
    /// The vibrato's pitch target, and the portamento while it glides.
    pub vibrato_target: f32,
    /// The NFX vibrato read at the last voice blocks, newest last: the pitch
    /// sum takes it in the manager's time, [`VOICE_LAG`] frames behind the
    /// voice, so a block's target is the vibrato of `VOICE_LAG / 64` blocks
    /// before (0 before the voice had any).
    pub vibrato_lag: std::collections::VecDeque<f32>,
    pub porta: Option<Portamento>,
    pub damper: VoiceDamper,
    pub governor: DamperGovernor,
    /// The damper band for this strike, the weight in force, and each
    /// mode's frequency.
    pub band: Option<StrikeBand>,
    pub band_weight: f32,
    pub mode_hz: Vec<f32>,
    /// Per mode: the damper coupling profile (empty without coupling) and a
    /// scratch of the modes' energies.
    pub profile: Vec<f32>,
    /// The profile with the damper touching the string at its end, which
    /// the buff stop sets ([`Voice::take_buff`]).
    pub buffed_profile: Vec<f32>,
    /// The buff stop has hold of the voice ([`lc::buffs`]).
    pub buffed: bool,
    pub mode_energy: Vec<f32>,
    /// Scratch of [`Voice::refold_damping`]: each lane's damping (1/s).
    pub(crate) damping_lanes: Vec<f32>,
    /// The coupling applied by the last refold.
    pub applied_coupling: f32,
    /// Damper rate currently folded into `feedback`, 1/s.
    pub applied_rate: f32,
    pub silence: SilenceDetector,
    /// The fade-out, once started.
    pub fade: Option<VoiceFade>,
    /// The fade's target and time the note-on stage sets: the reference
    /// row's slowest damping (at least 1) and at most 1 second.
    pub fade_setup: (f32, f32),
    /// `None` when the key's damper noise is silent.
    pub damper_noise: Option<DamperNoise>,
    pub damper_drop: DamperDrop,
    /// Blooming envelope, profile, the value applied and the last block's δ.
    pub bloom: Option<physics::blooming::Envelope>,
    pub bloom_profile: Vec<f32>,
    /// [`VoiceTemplate::floor`], each plane's first mode (its count is
    /// `plane_modes`, which pruning lowers), the energy stored at the last
    /// block's end (`None` before the first), whether a driven bank had
    /// input in this block, and its last input.
    pub floor: f32,
    pub plane_start: [usize; MAX_PLANES],
    pub stored_energy: Option<f32>,
    pub block_input: bool,
    pub last_input: f32,
    pub bloom_value: f32,
    pub bloom_delta: f32,
    pub strike: f32,
    pub restrike: RestrikeRamp,
    /// The super sostenuto holds the voice (set for every sounding voice
    /// when the pedal crosses 0.5; clear for a voice struck since): its
    /// damper stays lifted and a re-strike does not damp it.
    pub super_hold: bool,
    pub replay: ReplayFade,
    /// [`KeyParams::restrike_fade`], [`KeyParams::held_lift`].
    pub harp: bool,
    pub held_lift: bool,
    /// [`KeyParams::record`] of the voice's key.
    pub record: u8,
    /// A harpsichord voice struck with every register off: register 0 is
    /// still struck, whose strings, percussion and damper drop are not heard
    /// while the voice lives on its strings; its key-release noise is (G.
    /// Giusti, both registers off: C4 silent, its release −61 dB).
    pub muted: bool,
    /// The harp pedal's bend in cents (±100 on a white key), added to the
    /// smoothed pitch at once; `applied_bend` what the governor last took.
    pub bend: f32,
    pub applied_bend: f32,
    /// The MIDI channel it was struck on, whose wheel it follows.
    pub channel: u8,
    /// The level the per-string cap compares: sqrt((Σ x² over every plane +
    /// Σ x² over every second-source channel) / 64) after the attack
    /// envelope, taken over one 64-frame block every 17, 1 at the start.
    pub level: f32,
    /// Σ x² of the refresh block so far.
    pub level_energy: f64,
    /// The pitch glide; then the modes' tuning, the factor they are tuned
    /// to and the damping scale.
    pub glide: Glide,
    pub tuning: Vec<physics::coefficients::ModeTuning>,
    /// [`TemplateGlide::drive`].
    pub drive_cos: Vec<f32>,
    /// [`TemplateGlide::initial`] at the voice's scale, kept until the
    /// note's first build ([`Voice::refold_damping`]), which emits it.
    pub initial: Vec<[f32; 2]>,
    pub tuned_factor: f32,
    /// The governor's frequency factor for this block (generator +0x780):
    /// the modes are retuned to it when the glide or vibrato moves it, or
    /// else on the next block whose damping update changes anything.
    pub(crate) pitch_factor: f32,
    pub tuning_scale: f32,
    /// 2π/fs and 1/fs.
    pub angle_per_hz: f32,
    pub per_sample: f32,
    pub onset: Option<lc::OnsetEnvelope>,
    /// Modes per generator plane (bank segments), in mode order.
    pub plane_modes: [usize; MAX_PLANES],
    pub plane_count: usize,
    /// The soundboard group of each plane.
    pub plane_groups: [usize; MAX_PLANES],
    pub pickup: Option<physics::tine::Pickup>,
    pub quadratic: (f32, f32),
    pub send_weights: (f32, f32),
    /// The key-release player's release position offset.
    pub release_offset: f32,
    /// The key's scale on the release value (`KeyParams::release_sensitivity`).
    pub release_sensitivity: f32,
    /// The celeste equalizer of the planes and of the
    /// percussion channels, with their gains, while on.
    pub celeste: Option<CelesteGains>,
    pub celeste_planes: effects::eq::ParametricEq,
    /// The spectrum equalizer of the first plane, when on.
    pub spectrum_eq: Option<effects::eq::ParametricEq>,
    /// The rattle pedal's buzz, with a grain sample.
    pub rattle: Option<rattle::Rattle>,
    /// The rattle pedal, taken before each block, which the render hands the generator
    /// each block as the damper rate's extra term ([`lc::damper_rate`]).
    pub rattle_pedal: f32,
    pub celeste_second: effects::eq::ParametricEq,
    pub celeste_noise: effects::eq::ParametricEq,
    /// [`VoiceTemplate::string_gain`] and the equalizer of
    /// the first plane and of the percussion channels, while on.
    pub string_gain: (f32, f32),
    pub string_eq: Option<(effects::eq::ParametricEq, effects::eq::ParametricEq)>,
    /// The NFX LFO (tremolo, vibrato), when on.
    pub nfx: Option<nfx::Nfx>,
    /// The smoothed pitch sum (cents: vibrato, detune, wheel, portamento),
    /// once any of them moves, and its target (set at the start of each
    /// voice block).
    pub pitch: Option<nfx::PitchSmoother>,
    pub pitch_target: f32,
    /// The planes' high shelf under a raised smoothed pitch.
    pub bend_shelf: nfx::BendShelf,
    /// A guitar string's detune (cents), in the pitch sum.
    pub detune: f32,
    /// The channel's pitch wheel (cents), in the pitch sum: a held note
    /// glides to a new bend through the smoother.
    pub wheel: f32,
    /// The attack envelope while it runs.
    pub attack: Option<Attack>,
    /// Diffusion buffers, sized by [`AudioEngine::set_output`].
    pub spatap: Option<VoiceSpatap>,
    /// The key-release noise player.
    pub release: kr::Player,
    /// The onset player.
    pub onset_player: kr::Onset,
    /// The guitar's string event, when this strike fired it.
    pub string_event: Option<string_event::Event>,
    /// The voice side of the damper as the voice process holds it, without
    /// [`VOICE_LAG`]: its posts reach the voice at once and only the
    /// generator takes them late. The string event reads it (its cap and
    /// damped level); kept only while one is armed. The ramp, and its value
    /// before this block's climb.
    pub lead_damper: VoiceDamper,
    pub lead_ramp: f32,
    pub lead_before: f32,
    /// The percussion players and the second source's pan.
    pub percussion: Vec<percussion::Channel>,
    pub percussion_gain: f32,
    /// The players' own silence run, before any gain, and whether the
    /// second source is retired ([`Voice::retire_second`]).
    pub(crate) second_silence: SilenceDetector,
    pub(crate) second_retired: bool,
    pub second_pan: f32,
    /// Second-source channels rendered in the last block.
    pub second_channels: usize,
}

/// The engine block the MTConvolvers (soundboard, room) run at (`process`
/// lengths must be multiples of it with either).
pub const CONVOLVER_BLOCK: usize = 64;

/// Generator planes (string groups) a voice can render separately.
pub(crate) const MAX_PLANES: usize = 3;

/// The generator's planes (bank groups) take their count rounded up to
/// this many mode slots (NY Steinway D's 187, 29 and 29 modes at 0, 192 and
/// 224; U4 Tall's 244 in 248).
pub(crate) const PLANE_ALIGN: usize = 8;

/// Second-source channels (one per mic) a voice renders.
pub const MAX_SECOND: usize = 8;

/// One voice slot's work area for a span: its mono output, harp send,
/// damper-noise buffer, one buffer per generator plane and one per mic for
/// the second source. Allocated with the engine (second sources when the
/// output is set), never on the audio thread.
#[derive(Default)]
pub(crate) struct VoiceScratch {
    pub(crate) out: Vec<f32>,
    pub(crate) send: Vec<f32>,
    pub(crate) noise: Vec<f32>,
    pub(crate) planes: Vec<Vec<f32>>,
    pub(crate) second: Vec<Vec<f32>>,
    /// Work space for the percussion players' filters.
    pub(crate) percussion_lanes: Vec<percussion::Lanes>,
    /// The voice's diffused output per soundboard group and mic, and its
    /// second source's own route per mic, rendered with the voice and then
    /// added to the shared mics in slot order.
    pub(crate) mics: Vec<Vec<Vec<f32>>>,
    pub(crate) direct: Vec<Vec<f32>>,
    pub(crate) state: VoiceRun,
}

impl VoiceScratch {
    pub(crate) fn new(max_block: usize) -> Self {
        Self {
            out: vec![0.; max_block],
            send: vec![0.; max_block],
            noise: vec![0.; max_block],
            planes: vec![vec![0.; max_block]; MAX_PLANES],
            second: Vec::new(),
            percussion_lanes: Vec::with_capacity(max_block),
            mics: Vec::new(),
            direct: Vec::new(),
            state: VoiceRun::Idle,
        }
    }
}

/// What a voice slot did in the current span's render phase.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) enum VoiceRun {
    /// Free, or waiting out its start delay with nothing to play.
    #[default]
    Idle,
    /// Rendered into its work area; `alive` false frees it after mixing.
    /// `diffused`: it went through its diffusion (`mics` and `direct` hold
    /// it).
    Rendered { alive: bool, diffused: bool },
    /// Ended in its start delay, with nothing rendered: silent for the
    /// window and nothing to hold it ([`Voice::finish`]).
    Ended,
}

/// A voice's damper drop: armed at note-on when the model has one, running
/// once its damper falls, spent when it has rung out, was disarmed, or the
/// voice was muted when it fell. Until it has run the voice stays, however
/// quiet (0x10050b094 ends a voice whose drop switch +0x173a is set only
/// once the drop has run, +0x1739, and its players are done).
#[derive(Debug, Clone, Default)]
pub(crate) enum DamperDrop {
    Armed(Arc<physics::damper_drop::DamperDrop>),
    /// The key has no damper, so nothing ever drops: the voice waits for it
    /// until its maximum age (W1 Roomy's A6–C8, silent and still allocated
    /// 27 s after their strikes).
    Undamped,
    Running(physics::damper_drop::Running),
    #[default]
    Spent,
}

impl DamperDrop {
    /// The drop a strike arms: `drop` when the model has one, on a key with a
    /// damper or without.
    pub(crate) fn at_note_on(drop: Option<&Arc<physics::damper_drop::DamperDrop>>, has_damper: bool) -> Self {
        match drop {
            Some(d) if has_damper => DamperDrop::Armed(d.clone()),
            Some(_) => DamperDrop::Undamped,
            None => DamperDrop::Spent,
        }
    }

    /// The damper falls `held` samples into the note.
    pub(crate) fn fall(&mut self, held: f32, sample_rate: f32, muted: bool) {
        if let DamperDrop::Armed(d) = self {
            *self =
                if muted { None } else { d.start(held, sample_rate) }.map_or(DamperDrop::Spent, DamperDrop::Running);
        }
    }

    /// Clears a drop still waiting for its damper; a running one rings on.
    pub(crate) fn disarm(&mut self) {
        if let DamperDrop::Armed(_) | DamperDrop::Undamped = self {
            *self = DamperDrop::Spent;
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        matches!(self, DamperDrop::Running(_))
    }

    /// Still waiting for its damper: the voice stays. A running drop rings
    /// in the voice's noise buffer, so the voice's silence covers it.
    pub(crate) fn holds_voice(&self) -> bool {
        matches!(self, DamperDrop::Armed(_) | DamperDrop::Undamped)
    }

    /// Adds the running drop into `out`.
    pub(crate) fn render_add(&mut self, out: &mut [f32]) {
        if let DamperDrop::Running(d) = self
            && !d.render_add(out)
        {
            *self = DamperDrop::Spent;
        }
    }
}

/// A voice's start: waiting `left` of its `total` samples (only the
/// resonators and players wait; the voice process runs), or started after
/// `delayed` samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Start {
    Waiting { left: u32, total: u32 },
    Started { delayed: u32 },
}

impl Start {
    /// A start `total` samples away.
    pub(crate) fn after(total: u32) -> Start {
        if total > 0 { Start::Waiting { left: total, total } } else { Start::Started { delayed: 0 } }
    }

    /// Samples still to wait.
    pub(crate) fn left(self) -> u32 {
        match self {
            Start::Waiting { left, .. } => left,
            Start::Started { .. } => 0,
        }
    }

    /// Samples waited so far.
    pub(crate) fn waited(self) -> u32 {
        match self {
            Start::Waiting { left, total } => total - left,
            Start::Started { delayed } => delayed,
        }
    }

    /// `n` more samples waited (no more than are left).
    pub(crate) fn advance(&mut self, n: u32) {
        if let Start::Waiting { left, total } = *self {
            let left = left - n;
            *self = if left == 0 { Start::Started { delayed: total } } else { Start::Waiting { left, total } };
        }
    }
}

/// Marks on a live voice. They are independent of its phase and of each
/// other: a voice its note-off released can be detached later, and a
/// re-struck one too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Marks {
    /// Let go of by its key outside a note-off (a monophonic hand-over or
    /// a soft re-take), so the sustain pedal no longer holds it.
    pub(crate) detached: bool,
    /// Re-taken by a note under the damper velocity threshold; its
    /// note-off can end the network floor's hold early.
    pub(crate) retaken: bool,
    /// A later strike re-struck the key (the strike that armed the
    /// re-strike ramp).
    pub(crate) restruck: bool,
    /// The key was pressed again after its damper had been let go, on a
    /// model holding the key's lift: the voice stays on that damper, down
    /// ([`lc::VoiceDamperInputs::left_behind`]).
    pub(crate) left_behind: bool,
}

/// The attack envelope (1 − d) / 0.63 over `length` samples, d times `r`
/// every sample from 1; `position` samples are done.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Attack {
    length: u32,
    r: f64,
    d: f64,
    position: u32,
}

impl Attack {
    /// The envelope over `n` samples (none for 0): r = exp(−0.99425 / N),
    /// so (1 − d) / 0.63 reaches 1 after N samples.
    pub(crate) fn over(n: u32) -> Option<Attack> {
        (n > 0).then(|| Attack { length: n, r: (-0.994_252_273_343_866_9 / n as f64).exp(), d: 1.0, position: 0 })
    }

    /// The next sample's gain, none once the envelope is done.
    pub(crate) fn next_gain(&mut self) -> Option<f32> {
        if self.position >= self.length {
            return None;
        }
        self.d *= self.r;
        self.position += 1;
        Some(((1.0 - self.d) * 1.587_301_587_301_587_2) as f32)
    }

    pub(crate) fn done(&self) -> bool {
        self.position >= self.length
    }
}

/// A voice's pitch glide. On non-exponential models the damper ends it
/// with the factor `released` ([`lc::PitchGlide::released`]), also after
/// the glide's own term has run out; from then on only a vibrato moves
/// the factor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Glide {
    /// No glide, or an exponential one that has run out.
    Off,
    Running {
        law: lc::PitchGlide,
        released: Option<f32>,
    },
    /// The glide's own term has run out; the damper has not ended it yet.
    Expired {
        released: f32,
    },
    /// The damper ended it: the factor stays at `released`.
    Released(f32),
}

impl Glide {
    /// The factor the damper would end the glide on.
    pub(crate) fn released(self) -> Option<f32> {
        match self {
            Glide::Off => None,
            Glide::Running { released, .. } => released,
            Glide::Expired { released } | Glide::Released(released) => Some(released),
        }
    }

    /// Whether the glide can still move the pitch.
    pub(crate) fn moves(self) -> bool {
        matches!(self, Glide::Running { .. } | Glide::Expired { .. })
    }
}
