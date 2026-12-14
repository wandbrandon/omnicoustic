//! The voice bank: every key solved once, one voice per MIDI velocity, with
//! each key's lifecycle data, damper noise, percussion and the strikes the
//! engine asks for at note-on.
use crate::guitar::string_event;
use crate::harp::{BuiltHarp, harp_setup};
use crate::note::key_lifecycle::key_lifecycle;
use crate::note::key_note_on::variation;
use crate::note::reference_note::{PreparedKey, PreparedVoice, Provisional, Strike, prepare_key};
use crate::{Error, celeste, mic_models, mic_setup, nfx, noises, note, percussion, polynet, soundboard, spectrum_eq};
use dsp::math::db_to_gain;
use effects::microphones::active_mics;
use engine::{DamperNoiseConfig, KeyParams, VoiceBank, VoiceTemplate, WooshConfig};
use library::preset::{Bounce, DiatonicSwitch, Microphones};
use library::{Boundary, Instrument, InstrumentKind, Preset};
use physics::harp_description::HarpKey;
use std::sync::Arc;

/// Every MIDI velocity gets its own prepared voice.
const VELOCITY_LAYERS: std::ops::RangeInclusive<u8> = 1..=127;

#[derive(Debug, Clone)]
pub struct BankReport {
    pub prepared: usize,
    pub keys: Vec<u8>,
    pub failed: Vec<(u8, Error)>,
    pub(crate) max_modes: usize,
    pub(crate) gain: f32,
    pub(crate) millis: u128,
    /// The sympathetic-string / soundboard network, or why it is missing.
    pub harp: Result<BuiltHarp, Error>,
    /// The pedal woosh levels (`None` when the model has none), or why
    /// they are missing.
    pub woosh: Result<Option<WooshConfig>, Error>,
    /// Keys with percussion players (`percussion`).
    pub(crate) percussion: usize,
}

impl Default for BankReport {
    fn default() -> Self {
        BankReport {
            prepared: 0,
            keys: Vec::new(),
            failed: Vec::new(),
            max_modes: 0,
            gain: 0.,
            millis: 0,
            harp: Err(Error::Unusable("not built")),
            woosh: Ok(None),
            percussion: 0,
        }
    }
}

fn template(v: PreparedVoice, spatap: Option<Arc<Vec<physics::spatap::Filter>>>) -> VoiceTemplate {
    VoiceTemplate {
        percussion: Vec::new(),
        percussion_gain: 1.0,
        second_pan: 0.0,
        start_delay: 0,
        damping_time: None,
        onset_player: None,
        max_modes: 0,
        damper_noise_db: 0.0,
        string_event: None,
        feedback: v.feedback,
        excitation: v.excitation,
        floor: v.floor,
        old: v.old,
        current: v.current,
        layout_shift: v.layout_shift,
        driven: v.excitation_mode.drives_bank(),
        reference_damping: Some(v.reference_damping),
        voice_gain: v.gain,
        strike: v.strike,
        onset: v.onset,
        plane_delay: v.plane_delay,
        flight: v.flight,
        lift: v.lift,
        planes: v.planes,
        plane_groups: v.plane_groups,
        pickup: v.pickup,
        quadratic: v.quadratic,
        send_weights: (1.0, 1.0),
        release_offsets: v.release_offsets,
        bands: v.bands,
        celeste_eq: None,
        string_gain: (1.0, 1.0),
        string_eq: None,
        spectrum_eq: None,
        attack_samples: 0,
        bounce_attack_samples: 0,
        mode_hz: v.mode_hz,
        mode_index: v.mode_index,
        base_rows: v.base_rows,
        reference_hz: v.reference_hz,
        glide: v.glide.map(|g| {
            let (drive, initial) = match g.start {
                crate::note::reference_note::BankStart::Driven(drive) => (drive, Vec::new()),
                crate::note::reference_note::BankStart::Free(initial) => (Vec::new(), initial),
            };
            engine::TemplateGlide { law: g.law, factor: g.factor, scale: g.scale, modes: g.modes, drive, initial }
        }),
        spatap,
        damper_drop: None,
        blooming: v.blooming,
    }
}

/// The damper drop's per-key part. `damping_time` is the record's
/// ([`record_damping_time`]); `key` is the MIDI key.
fn key_damper_drop(
    inst: &Instrument,
    pk: &PreparedKey,
    key: u8,
    damping_time: f32,
    damper_level: f32,
) -> Option<physics::damper_drop::KeyDrop> {
    let d = &inst.dampers;
    let k = pk.note_on();
    physics::damper_drop::KeyDrop::new(
        inst.kind.is_electric_piano(),
        held_lift(inst),
        d.drop_frequency_scale,
        d.drop_time_scale,
        damping_time,
        key as f32,
        k.onset_square,
        damper_level,
        k.volume,
        k.record.hammer_tine_noise_nepers,
    )
}

/// The Clavinet with its pickup mode set: a held key's damper noise sees
/// the damper lifted.
fn held_lift(inst: &Instrument) -> bool {
    inst.kind == InstrumentKind::Clavinet && inst.clavinet.pickup_mode != 0
}

/// The voice diffusion filters of MIDI key `key`, one per active mic, or
/// `None` when the amount (the model's curve at the key) is at most 0.01,
/// the model turns diffusion off or the preset has no mics. See `physics::spatap`.
fn key_spatap(
    inst: &Instrument,
    preset: &Preset,
    key: u8,
    sample_rate: u32,
) -> Result<Option<Arc<Vec<physics::spatap::Filter>>>, Error> {
    use physics::spatap as sp;
    // The diffusion's curves at the key (the amount is read, then the jitter).
    let at_key = |c: &library::Curve, what: &'static str| {
        c.at(key as f32, Boundary::Clamp).map_err(|error| Error::Curve { what, error })
    };
    let amount = at_key(&inst.diffusion.amount, "diffusion amount")?;
    if (amount as f64) <= 0.01 || inst.diffusion.off {
        return Ok(None);
    }
    let setup = &preset.microphones;
    let active = active_mics(&mic_setup::mixer_mics(setup), 0, effects::microphones::Pickups::Allowed);
    if active.is_empty() {
        return Ok(None);
    }
    let jitter = at_key(&inst.diffusion.jitter, "diffusion jitter")?;
    let style = sp::Style::at_amount(amount, jitter);
    let filters =
        active.iter().map(|&i| sp::design(&style, sample_rate as f32, spatap_mic_seed(setup, i, key as f32))).collect();
    Ok(Some(Arc::new(filters)))
}

/// The voice diffusion seed of preset mic `i` at `key`: its position, its
/// unturned gradient axis and its model's pattern; see `physics::spatap::mic_seed`.
pub fn spatap_mic_seed(setup: &Microphones, i: usize, key: f32) -> u32 {
    let m = &setup.mics[i];
    let axis = soundboard::mic_axis(m.azimuth, m.elevation);
    let model = mic_setup::model(m);
    let pattern = mic_models::entry(model).mix;
    physics::spatap::mic_seed(mic_setup::position(setup, i), axis, model, pattern, key)
}

/// The damping time: max(2 / fundamental, the damping duration), the floor
/// 0 without a fundamental.
fn record_damping_time(duration: f32, fundamental: f32) -> f32 {
    physics::lifecycle::record_damping_time(if fundamental > 0.0 { 2.0 / fundamental } else { 0.0 }, duration)
}

/// One key's voices per strike.
struct KeyStrikes {
    key: PreparedKey,
    spatap: Option<Arc<Vec<physics::spatap::Filter>>>,
    percussion: Option<Arc<percussion::KeyPercussion>>,
    damper_drop: Option<physics::damper_drop::KeyDrop>,
    send_weights: (f32, f32),
    /// Seconds (`KeyParams::damping_time`).
    damping_time: f32,
}

/// One key's preparation (in parallel with the others'), for the bank to
/// take in key order.
struct KeyOutcome {
    slot: u8,
    key: u8,
    reached: KeyReached,
}

/// How far a key's preparation got. The record's damping time and the
/// woosh level count as soon as they are known, even when a later stage
/// of the key fails.
enum KeyReached {
    /// The key's lifecycle failed.
    NoLifecycle(Error),
    /// A later stage failed, after the damping time and, if the key's
    /// voice was solved, the woosh level.
    Failed {
        damping: f32,
        woosh: Option<Result<f32, Error>>,
        error: Error,
    },
    Prepared {
        damping: f32,
        woosh: Result<f32, Error>,
        parts: KeyPrepared,
    },
}

struct KeyPrepared {
    /// The key's string in the network; `None` for a key rebuilt from a
    /// demo model's stripped row, which stays out of it so the other keys
    /// sound as the trial's (whose network never had it).
    harp: Option<HarpKey>,
    params: KeyParams,
    layers: Vec<(u8, VoiceTemplate)>,
    strikes: KeyStrikes,
}

impl KeyStrikes {
    /// The template of one strike, with its percussion players armed from the
    /// strike's voice fields and RNG and its damper drop set up from the
    /// strike's merged table.
    fn strike_template(&self, strike: Strike<'_>) -> Result<VoiceTemplate, Error> {
        let pk = &self.key;
        let sample_rate = pk.sample_rate;
        let (string, pedals) = (strike.string, strike.pedals);
        let stage = pk.voice_stage(strike)?;
        let (mut rng, gain, p5, timbre) = (stage.rng_after_phases.0, stage.level_gain, stage.p5, stage.timbre);
        let damper_drop = self
            .damper_drop
            .as_ref()
            .and_then(|d| d.at_strike(&stage.modes, stage.components, stage.extra.clone(), stage.reference_row, gain))
            .map(Arc::new);
        let width = 1usize << stage.voice.layout_shift;
        let max_modes = stage.modes.len().div_ceil(width) * width;
        let mut t = template(stage.voice, self.spatap.clone());
        t.max_modes = max_modes;
        t.damper_drop = damper_drop;
        t.percussion_gain = stage.percussion_gain;
        t.send_weights = self.send_weights;
        t.attack_samples = (pk.note_on().attack * sample_rate as f32) as u32;
        t.bounce_attack_samples = (pk.note_on().bounce_attack * sample_rate as f32) as u32;
        let celeste = pk.note_on().celeste.factor(pedals.celeste);
        t.celeste_eq =
            celeste::celeste_eq(celeste, &pk.note_on().celeste_bands, pk.note_on().celeste_gains_db).map(Arc::new);
        t.string_eq = (string.eq != 0.0 && !pk.note_on().string_eq.is_empty()).then(|| {
            Arc::new(effects::eq::EqSpec {
                master_gain: 1.0,
                bands: pk
                    .note_on()
                    .string_eq
                    .iter()
                    .map(|&(kind, hz, db, q)| effects::eq::BandSpec::new(kind, hz, string.eq * db, q))
                    .collect(),
                zero_gain_without_gain_control: false,
            })
        });
        t.string_gain = string.legato.table().map_or((1.0, 1.0), |i| pk.note_on().record.legato_gain[i]);
        t.spectrum_eq =
            spectrum_eq::spectrum_eq(&pk.note_on().spectrum_db, &pk.note_on().row_frequencies, sample_rate as f32)
                .map(Arc::new);
        if let Some(p) = self.percussion.as_deref() {
            let strike = engine::percussion::Strike {
                level_gain: gain,
                hardness: timbre.hardness_b,
                slope: timbre.slope_b,
                p4: if p5 <= pedals.soft { pedals.soft } else { p5 },
                p5: pedals.pinch,
                p6: pedals.glissando,
                p7: celeste,
            };
            let a = p.arm(
                &strike,
                t.strike,
                pk.note_on().attack,
                rng,
                sample_rate,
                string.legato != physics::note_on::Legato::Plucked,
                string.string,
            );
            t.percussion = a.channels;
            t.start_delay = a.start;
            // Under the glissando value the damper noise is left silent.
            t.damper_noise_db = if pedals.glissando != 0.0 { f32::NEG_INFINITY } else { a.damper_noise_db };
            t.string_event = a.string_event;
            t.onset_player = a.onset.map(Arc::new);
            t.second_pan = p.pan;
            rng = a.rng;
        }
        // The damping time through its random modifier, from the voice state
        // after the percussion arming.
        t.damping_time = pk.note_on().damping_modifier.map(|m| {
            let mut state = dsp::rng::Xorshift128(rng);
            physics::mode_preparation::random_range(self.damping_time, Some(m), &mut state)
        });
        Ok(t)
    }
}

impl engine::StrikeVoice for KeyStrikes {
    fn strike_point(&self, draw: &mut dyn FnMut() -> u32, point: engine::PointInput) -> Option<f32> {
        self.key.draw_strike_point(draw, point)
    }

    fn strike_value(&self, input: f32, pedals: physics::note_on::StrikePedals) -> Option<f32> {
        Some(self.key.strike_value(input, pedals).1)
    }

    fn voice(
        &self,
        input: f32,
        seed: u32,
        strike_point: Option<f32>,
        coherence: Option<physics::coherence::Timing<'_>>,
        carry: physics::note_on::Carry,
        pedals: physics::note_on::StrikePedals,
    ) -> Option<VoiceTemplate> {
        self.voice_on_string(input, seed, strike_point, coherence, carry, None, pedals)
    }

    /// On guitar string `s` (0..6) the mode damping is scaled by the model's
    /// vector curve at the key's pitch, component `s` (1 past the end of the
    /// vector); a legato note takes the legato hammer and row levels, draws
    /// no start delay and arms no onset player.
    fn voice_on_string(
        &self,
        input: f32,
        seed: u32,
        strike_point: Option<f32>,
        coherence: Option<physics::coherence::Timing<'_>>,
        carry: physics::note_on::Carry,
        note: Option<engine::GuitarNote>,
        pedals: physics::note_on::StrikePedals,
    ) -> Option<VoiceTemplate> {
        let string = physics::note_on::StringPlacement {
            damping: note
                .and_then(|n| self.key.note_on().string_damping.get(n.string as usize).copied())
                .unwrap_or(1.0),
            legato: note.map_or(physics::note_on::Legato::Plucked, |n| n.legato),
            eq: note.map_or(0.0, |n| n.eq),
            string: note.map(|n| (n.string, n.open)),
        };
        self.strike_template(Strike { input, seed, point: strike_point, coherence, carry, string, pedals }).ok()
    }
}

/// A sample (rate, waveform) at the engine rate, through the quality-10
/// resampler ([`effects::pqresample`]) when the rates differ.
fn at_engine_rate((rate, w): &(f32, Vec<f32>), sample_rate: u32) -> Arc<[f32]> {
    let rate_out = sample_rate as f32;
    let y = if *rate == rate_out { w.clone() } else { effects::pqresample::resample(w, *rate, rate_out) };
    Arc::from(y)
}

/// The bank's settings that do not vary by key, from the preset's switches
/// and the model: bounce, monophony, pedals and the glissando.
fn apply_preset_settings(bank: &mut VoiceBank, inst: &Instrument, preset: &Preset) -> Result<(), Error> {
    bank.bounce = bounce_config(&preset.bounce)?;
    // The instrument's variation switch turns on the note-on velocity
    // dither; it is on by default and nothing turns it off.
    bank.velocity_dither = Provisional::default().variation_enabled;
    let nfx = &preset.note_effects;
    // The engine's LFO phase runs at the preset's NFX rate.
    bank.nfx_rate = nfx.lfo_rate;
    bank.mono = nfx.monophonic.then_some(engine::Monophony {
        legato: nfx.monophonic_legato,
        portamento: nfx.portamento,
        constant_rate: nfx.portamento_constant_rate,
    });
    bank.mute = preset.dampers.mute;
    bank.mute_reduction = inst.dampers.mute_reduction;
    bank.reversed_thunder = preset.pedals.reversed_thunder;
    bank.damper_velocity_threshold = preset.dampers.velocity_threshold;
    bank.sostenuto_ignores_sustain = preset.pedals.sostenuto_ignores_sustain;
    bank.sustain_kind = if inst.dampers.on_off_sustain {
        physics::lifecycle::SustainKind::OnOff
    } else {
        physics::lifecycle::SustainKind::Continuous
    };
    // The sustain and note-off response tables.
    let responses = crate::note::response_tables::response_tables(inst, preset)?;
    bank.sustain_response = responses.sustain;
    bank.note_off_response = responses.note_off;
    let diatonic = preset.guitar.diatonic_switch;
    // The glissando: its switch is a preset setting, its rates and kind come
    // from the model.
    bank.glissando = preset.pedals.glissando.then(|| {
        let chromatic = diatonic == DiatonicSwitch::Keyswitches || inst.kind.is_guitar();
        engine::GlissandoSetup {
            chromatic,
            fast: chromatic,
            harp: inst.kind == InstrumentKind::Harp,
            rate: inst.pinch.glissando_rates,
        }
    });
    // The harp's black-key pedal switches, on in the Diatonic harp presets.
    bank.harp_pedals = diatonic == DiatonicSwitch::Pedals && inst.kind == InstrumentKind::Harp;
    bank.pedal_events = preset.pedals.inputs;
    Ok(())
}

/// The note-on sample players every key shares, one channel per mic: the
/// percussion players' type-1 samples and the onset player's type-11 samples,
/// both from the model's recipes.
struct SharedPercussion {
    bank: Arc<engine::percussion::Bank>,
    instrument: engine::percussion::Instrument,
    channels: usize,
    onset: Option<Arc<engine::percussion::Bank>>,
}

/// `None` when the model has neither kind of sample.
fn shared_percussion(inst: &Instrument, preset: &Preset, sample_rate: u32) -> Option<SharedPercussion> {
    // The onset noises are synthesised from the model's recipes, or recorded.
    let onset = percussion::bank(&inst.percussion.onset, sample_rate)
        .or_else(|| noises::onset_bank(&inst.samples, sample_rate))
        .map(Arc::new);
    let b = percussion::bank(&inst.percussion.knock, sample_rate);
    if b.is_none() && onset.is_none() {
        return None;
    }
    let b = b.unwrap_or_default();
    let mics =
        active_mics(&mic_setup::mixer_mics(&preset.microphones), 0, effects::microphones::Pickups::Allowed).len();
    let variants = b.variants.iter().map(Vec::len).min().unwrap_or(0);
    let instrument = percussion::instrument(inst, Provisional::default().variation_enabled);
    Some(SharedPercussion {
        bank: Arc::new(b),
        instrument,
        channels: mics.min(variants).min(engine::MAX_SECOND),
        onset,
    })
}

/// What every key's preparation reads, once per bank.
struct BankInputs<'a> {
    instrument: &'a Instrument,
    preset: &'a Preset,
    sample_rate: u32,
    /// The bank has a sampled excitation.
    driven: bool,
    lift_poly: [f32; 4],
    /// The per-string voice cap.
    string_cap: Option<u32>,
    percussion: &'a Option<SharedPercussion>,
    onset_slices: Result<Vec<physics::key_release::Slice>, Error>,
    /// The damper noise's level modifier, drawn only when additive and the
    /// model plays damper noise.
    damper_noise_modifier: Option<physics::mode_preparation::RandomModifier>,
    /// The guitar's damper-noise gain for a Virtuosity under one half, dB.
    damper_noise_clumsy_db: f32,
    /// The mics' mean distance, for the voices' second-source split.
    mic_distance: f32,
}

/// One key's players over the shared samples; `None` when there is nothing to play.
fn key_percussion(inputs: &BankInputs<'_>, pk: &PreparedKey) -> Result<Option<Arc<percussion::KeyPercussion>>, Error> {
    let (inst, preset) = (inputs.instrument, inputs.preset);
    let shared = match inputs.percussion {
        Some(s) if s.channels > 0 || s.onset.is_some() => s,
        _ => return Ok(None),
    };
    let r = &pk.note_on().record;
    let p = &inst.percussion;
    Ok(Some(Arc::new(percussion::KeyPercussion {
        instrument: shared.instrument,
        key: percussion::key(inst, preset, r.pitch, r.fundamental)?,
        bank: shared.bank.clone(),
        channels: shared.channels,
        pan: percussion::pan(inst, r.pitch, inputs.mic_distance)?,
        level_modifier: variation(&preset.hammer.noise_variation),
        delay: percussion::curve_points(&p.delay),
        delay_jitter: if Provisional::default().variation_enabled { p.delay_jitter } else { 0.0 },
        damper_noise_modifier: inputs.damper_noise_modifier,
        damper_noise_clumsy_db: inputs.damper_noise_clumsy_db,
        onset: match &shared.onset {
            Some(b) => Some(percussion::OnsetKey {
                bank: b.clone(),
                pitch: r.pitch,
                jitter: shared.instrument.jitter,
                level_modifier: p.onset_level_variation.map(|v| physics::mode_preparation::RandomModifier {
                    mode: v.kind,
                    lo: v.low,
                    hi: v.high,
                }),
                slices: inputs.onset_slices.clone()?,
            }),
            None => None,
        },
        string_event: string_event(inst, preset),
    })))
}

/// A key's solved voice and everything derived with it.
struct KeyVoices {
    strikes: KeyStrikes,
    layers: Vec<(u8, VoiceTemplate)>,
    harp: Option<HarpKey>,
    fundamental: f32,
}

/// A key's solved voice: the prepared key, its string in the network, its
/// fundamental and the record's damping time ([`record_damping_time`]),
/// which its voices, its damper drop and its string in the network share.
struct SolvedKey {
    pk: PreparedKey,
    harp: Option<HarpKey>,
    fundamental: f32,
    damping_time: f32,
}

/// Solves the key once.
fn solve_key(
    inputs: &BankInputs<'_>,
    key: u8,
    lifecycle: &crate::note::key_lifecycle::KeyLifecycle,
) -> Result<SolvedKey, Error> {
    let (preset, sample_rate) = (inputs.preset, inputs.sample_rate);
    let provisional = Provisional::default();
    let mut pk = prepare_key(inputs.instrument, preset, key as u32, sample_rate, &provisional)?;
    pk.set_sampled_excitation(inputs.driven);
    let fundamental = pk.fundamental();
    let damping_time = record_damping_time(lifecycle.damping_time, fundamental);
    let harp = (!pk.rebuilt()).then(|| pk.harp_key(key as f32, damping_time, lifecycle.damper.has_damper));
    Ok(SolvedKey { pk, harp, fundamental, damping_time })
}

/// Makes the solved key's strike at each of [`VELOCITY_LAYERS`].
fn key_voices(inputs: &BankInputs<'_>, key: u8, damper_level: f32, solved: SolvedKey) -> Result<KeyVoices, Error> {
    let (inst, preset, sample_rate) = (inputs.instrument, inputs.preset, inputs.sample_rate);
    let SolvedKey { pk, harp, fundamental, damping_time } = solved;
    let spatap = key_spatap(inst, preset, key, sample_rate)?;
    let percussion = key_percussion(inputs, &pk)?;
    let damper_drop = key_damper_drop(inst, &pk, key, damping_time, damper_level);
    let send_weights = percussion::send_weights(inst, pk.note_on().record.pitch, inputs.mic_distance)?;
    let strikes = KeyStrikes { key: pk, spatap, percussion, damper_drop, send_weights, damping_time };
    let layers = VELOCITY_LAYERS
        .map(|vel| strikes.strike_template(Strike::layer(&strikes.key, vel)).map(|t| (vel, t)))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(KeyVoices { strikes, layers, harp, fundamental })
}

/// Prepares one key. A failure in the key's own stages leaves it out of the
/// bank (the outcome says why); only the re-strike curves fail the whole bank.
fn prepare_bank_key(inputs: &BankInputs<'_>, slot: u8, key: u8) -> Result<KeyOutcome, Error> {
    let (inst, preset, sample_rate) = (inputs.instrument, inputs.preset, inputs.sample_rate);
    let outcome = |reached| Ok(KeyOutcome { slot, key, reached });
    let lifecycle = match key_lifecycle(inputs.instrument, preset, key) {
        Ok(l) => l,
        Err(e) => return outcome(KeyReached::NoLifecycle(e)),
    };
    let damping = lifecycle.damping_time;
    let failed = |woosh, error| outcome(KeyReached::Failed { damping, woosh, error });
    let raw_damper_noise = match crate::note::damper_noise::damper_noise(
        inputs.instrument,
        preset,
        key as f32,
        lifecycle.damper.has_damper,
    ) {
        Ok(d) => d,
        Err(e) => return failed(None, e.during("damper noise")),
    };
    let damper_level =
        crate::note::damper_noise::damper_level(inputs.instrument, preset, key as f32, lifecycle.damper.has_damper)
            .unwrap_or(0.0);
    let restrike_db = inst
        .carry
        .restrike_db
        .at(key as f32, Boundary::Clamp)
        .map_err(|error| Error::Curve { what: "restrike damping", error })?;
    // The re-strike carry-over window, seconds.
    let restrike_window = inst
        .carry
        .window
        .at(key as f32, Boundary::Clamp)
        .map_err(|error| Error::Curve { what: "restrike window", error })?;
    let solved = match solve_key(inputs, key, &lifecycle) {
        Ok(s) => s,
        Err(e) => return failed(None, e),
    };
    let dynamics = preset.dynamics.range_db;
    let woosh = Ok(solved.pk.level_gain(WOOSH_STRIKE, dynamics));
    let KeyVoices { strikes, layers, harp, fundamental } = match key_voices(inputs, key, damper_level, solved) {
        Ok(v) => v,
        Err(e) => return failed(Some(woosh), e),
    };
    let damper_noise = raw_damper_noise.map(|d| DamperNoiseConfig {
        level: d.level,
        knee: d.knee,
        fall_min: d.fall_min,
        fundamental,
        bands: d.bands,
    });
    let pitch = strikes.key.note_on().record.pitch;
    let (worn_db, release_sensitivity) = physics::key_release::worn(note::condition(preset), pitch);
    let release_level =
        match noises::release_level(inst, preset, key, worn_db, strikes.key.level_gain(WOOSH_STRIKE, dynamics)) {
            Ok(l) => l,
            Err(e) => return failed(Some(woosh), e.during("key-release level")),
        };
    // Model curves at the record's pitch, `default` where one reads none.
    let at = |c: &library::Curve, default: f32| c.at(pitch, Boundary::Clamp).unwrap_or(default);
    let params = KeyParams {
        record: key,
        pedal_gains: [&inst.pinch.pedal_gain, &inst.pinch.glissando_pedal_gain].map(|c| at(c, 1.0)),
        pinch_point: at(&inst.pinch.point_scale, 1.0),
        rattle: {
            let r = &inst.rattle;
            engine::RattleParams {
                fundamental,
                gain_db: at(&r.gain_db, 0.0),
                step: at(&r.step, 0.0),
                damping: at(&r.damping, 0.0),
                coupling: at(&r.coupling, 0.0),
            }
        },
        damper: lifecycle.damper,
        // max(2 / fundamental, duration).
        damping_time: strikes.damping_time,
        lift_poly: inputs.lift_poly,
        max_seconds: lifecycle.max_seconds,
        damper_noise,
        restrike_db,
        restrike_window,
        // max(2 / fundamental, the model's fade at the key); voices use it
        // on harps only.
        restrike_fade: (inst.kind == InstrumentKind::Harp).then(|| {
            if fundamental > 0.0 { lifecycle.restrike_fade.max(2.0 / fundamental) } else { lifecycle.restrike_fade }
        }),
        held_lift: held_lift(inst),
        plane_transfer: inst.planes.transfer.at(key as f32, Boundary::Clamp).unwrap_or(0.0),
        second_fade: inst.second_source.fade,
        excitation_gain: inst.strike.excitation_db.at(key as f32, Boundary::Clamp).map_or(1.0, db_to_gain)
            * (44100.0 / sample_rate as f32),
        glissando_level: at(&inst.percussion.glissando_level, 1.0),
        string_cap: inputs.string_cap,
        release_level,
        release_sensitivity,
        damper_band: damper_band(inst, key as f32),
        damper_coupling: damper_coupling(inst, preset, key as f32, fundamental),
        nfx: nfx::nfx_params(&preset.note_effects, pitch),
        pitch,
    };
    outcome(KeyReached::Prepared { damping, woosh, parts: KeyPrepared { harp, params, layers, strikes } })
}

/// What the bank-wide stages need from the prepared keys.
struct TakenKeys {
    /// The network's strings, of the keys that made it into the bank.
    harp: Vec<(u8, HarpKey)>,
    /// The first prepared key's woosh level.
    woosh: Option<Result<f32, Error>>,
    /// The damping time over the model's records (keys 9..=113 on the
    /// Steinway D): the prepared keys' value, which is at least 2 / f0,
    /// else the lifecycle's damping time (f0 is unknown on a muted key).
    damping: Vec<f32>,
    with_percussion: usize,
}

/// The bank takes the keys in key order; failed ones go to the report.
fn take_keys(
    bank: &mut VoiceBank,
    report: &mut BankReport,
    prepared_keys: Vec<Result<KeyOutcome, Error>>,
) -> Result<TakenKeys, Error> {
    let (mut harp_keys, mut woosh_level, mut perc_keys) = (Vec::new(), None, 0usize);
    // Every record's damping time, the trial-muted keys' included.
    let mut record_damping = Vec::new();
    for outcome in prepared_keys {
        let KeyOutcome { slot, key, reached } = outcome?;
        let (damping, woosh, parts) = match reached {
            KeyReached::NoLifecycle(e) => (None, None, Err(e)),
            KeyReached::Failed { damping, woosh, error } => (Some(damping), woosh, Err(error)),
            KeyReached::Prepared { damping, woosh, parts } => (Some(damping), Some(woosh), Ok(parts)),
        };
        if let Some(t) = damping {
            record_damping.push((slot, t));
        }
        // The woosh takes its level from the first key whose voice was solved.
        if let Some(w) = woosh {
            woosh_level.get_or_insert(w);
        }
        let KeyPrepared { harp, params, layers, strikes } = match parts {
            Ok(p) => p,
            Err(e) => {
                report.failed.push((key, e));
                continue;
            }
        };
        harp_keys.extend(harp.map(|h| (slot, h)));
        bank.set_key_params(slot, params);
        for (vel, t) in layers {
            report.max_modes = report.max_modes.max(t.modes().max(t.max_modes));
            bank.insert(slot, vel, t);
            report.prepared += 1;
        }
        perc_keys += strikes.percussion.is_some() as usize;
        bank.set_strike_voice(slot, Arc::new(strikes));
        report.keys.push(slot);
    }
    harp_keys.retain(|(k, _)| report.keys.contains(k));
    let damping = record_damping
        .iter()
        .map(|&(k, t)| if report.keys.contains(&k) { bank.key_params(k).damping_time } else { t })
        .collect();
    Ok(TakenKeys { harp: harp_keys, woosh: woosh_level, damping, with_percussion: perc_keys })
}

/// Prepare the playable keys (`reference_note::playable_keys`) of `preset` at
/// `VELOCITY_LAYERS` from `instrument`. Keys that fail are reported and
/// left out of the bank. With the instrument's sampled excitation (rate,
/// waveform; `noises::excitation_waveform`), every strike drives its
/// bank from rest with the waveform resampled to the
/// engine rate (the quality-10 resampler, [`effects::pqresample`]). The
/// rattle pedal's grain sample (`noises::rattle_sample`) goes to the
/// engine rate the same way.
///
/// # Errors
///
/// A preset setting that cannot be read (a curve that fails its checks, a bounce or response table
/// of the wrong shape), a key range the instrument does not define, a key curve that is missing,
/// or a model that prepares no key at all (a per-key failure is reported in the [`BankReport`]
/// instead).
pub fn load_bank(
    instrument: &Instrument,
    preset: &Preset,
    sample_rate: u32,
    excitation: Option<&(f32, Vec<f32>)>,
    rattle: Option<&(f32, Vec<f32>)>,
) -> Result<(VoiceBank, BankReport), Error> {
    let start = std::time::Instant::now();
    let mut bank = VoiceBank::new(1.);
    bank.excitation_waveform = excitation.map(|s| at_engine_rate(s, sample_rate));
    bank.rattle_table = rattle.map(|s| at_engine_rate(s, sample_rate));
    let lift_poly = instrument.dampers.lift_polynomial;
    let string_cap = Some(instrument.strings.voice_cap).filter(|&cap| cap != 0);
    apply_preset_settings(&mut bank, instrument, preset)?;
    let shared_percussion = shared_percussion(instrument, preset, sample_rate);
    let onset_slices = noises::slice_list(&instrument.percussion.onset_slices);
    let damper_noise_modifier = variation(&preset.noises.damper_noise_variation)
        .filter(|m| m.mode == library::instrument::VariationKind::Offset && !instrument.kind.is_electric_piano());
    let virtuosity = preset.guitar.virtuosity;
    let damper_noise_clumsy_db =
        if instrument.kind.is_guitar() && virtuosity < 0.5 { 6.0 - (virtuosity + virtuosity) * 6.0 } else { 0.0 };
    let mic_distance = polynet::mean_mic_distance(instrument, preset);
    let (keys, retuned) = record_keys(instrument, preset)?;
    let preset = retuned.as_ref().unwrap_or(preset);
    let inputs = BankInputs {
        instrument,
        preset,
        sample_rate,
        driven: bank.excitation_waveform.is_some(),
        lift_poly,
        string_cap,
        percussion: &shared_percussion,
        onset_slices,
        damper_noise_modifier,
        damper_noise_clumsy_db,
        mic_distance,
    };
    // Every key prepares on its own, in parallel; the bank takes them in key order.
    use rayon::prelude::*;
    let prepared_keys = keys.par_iter().map(|&(slot, key)| prepare_bank_key(&inputs, slot, key)).collect();
    let mut report = BankReport::default();
    let taken = take_keys(&mut bank, &mut report, prepared_keys)?;
    report.woosh = match taken.woosh {
        Some(level) => level.and_then(|l| woosh_config(instrument, preset, l, &taken.damping)),
        None => Err(Error::Unusable("no key prepared")),
    };
    report.harp = harp_setup(instrument, preset, &taken.harp, &bank, &taken.damping, sample_rate)
        .map(|(setup, reverb_note)| BuiltHarp { setup, reverb_note });

    report.percussion = taken.with_percussion;
    report.gain = bank.gain;
    report.millis = start.elapsed().as_millis();
    Ok((bank, report))
}

/// The hammer-bounce settings, or `None` with the Bounce Switch off. With
/// Bounce Sync on, the Bounce Sync Speed (a note value 1..=30) replaces the
/// bounce's second parameter (0), and the delay follows the host tempo: one
/// note value at [`HOST_TEMPO`], 1000 / `effects::tempo::NoteValue::rate` ms
/// (*inferred*).
fn bounce_config(bounce: &Bounce) -> Result<Option<engine::BounceConfig>, Error> {
    if !bounce.on {
        return Ok(None);
    }
    let delay_ms = if bounce.sync {
        let mode = bounce.sync_speed as i32;
        let value = effects::tempo::NoteValue::from_mode(mode).ok_or(Error::BounceSync(mode))?;
        1000.0 / value.rate(HOST_TEMPO)
    } else {
        bounce.delay_ms
    };
    Ok(Some(engine::BounceConfig::new(
        delay_ms,
        if bounce.sync { 0.0 } else { bounce.velocity_sensitivity },
        bounce.delay_loss,
        bounce.velocity_loss,
        bounce.humanization,
    )))
}

/// The tempo assumed without a host, BPM (*inferred*).
const HOST_TEMPO: f32 = 120.0;

/// The released-key damper band (the dampers' four band curves at the key:
/// threshold, weight, `lo` and `hi`, with `lo` capped at 0.99·`hi`), or
/// `None` when the model stores none of them (older model data, e.g. K1) or
/// the weight is 1.
fn damper_band(inst: &Instrument, pitch: f32) -> Option<engine::DamperBandConfig> {
    let b = &inst.dampers.band;
    let at = |c: &library::Curve| c.at(pitch, Boundary::Clamp).ok();
    let (threshold, weight, lo, hi) = (at(&b.threshold)?, at(&b.weight)?, at(&b.low)?, at(&b.high)?);
    let lo = if hi * 0.99 <= lo { hi * 0.99 } else { lo };
    (weight != 1.0).then_some(engine::DamperBandConfig { threshold, weight, lo, hi })
}

/// The released-key damper coupling: the damper position (preset Damper
/// Position × its per-key curve, clamped to [0.001, 0.5], or the model's
/// curve at 0), the model's roll-off and lift-coupling curves, the
/// fundamental and the model's low-position curve. `None` when one is
/// missing.
fn damper_coupling(
    inst: &Instrument,
    preset: &Preset,
    pitch: f32,
    fundamental: f32,
) -> Option<engine::DamperCouplingConfig> {
    let c = &inst.dampers.coupling;
    let at = |c: &library::Curve| c.at(pitch, Boundary::Clamp).ok();
    let amount = (preset.dampers.position != 0.0).then_some(preset.dampers.position);
    let curve = if amount.is_some() { at(&preset.dampers.position_per_key)? } else { 1.0 };
    let position = physics::lifecycle::damper_position(amount, curve, at(&c.position)?);
    let (mut curve_knots, mut curve_values) = ([0f32; 16], [0f32; 16]);
    let (knots, values) = (&c.low_position.knots, &c.low_position.values);
    let curve_len = knots.len().min(values.len()).min(curve_knots.len());
    curve_knots[..curve_len].copy_from_slice(&knots[..curve_len]);
    curve_values[..curve_len].copy_from_slice(&values[..curve_len]);
    Some(engine::DamperCouplingConfig {
        position,
        fundamental,
        rolloff: at(&c.rolloff)?,
        lift_coupling: at(&c.lift_coupling)?,
        curve_knots,
        curve_values,
        curve_len,
    })
}

/// The (MIDI key, record key) pairs `preset` plays, and the preset to
/// prepare the records with when it differs.
///
/// Each key maps to a note record. With the preset's tuning switch clear
/// the record is the key itself. With it set the record is the key's tuned
/// pitch,
/// P = 69 + 12·log2(base / 440) + cents / 100 (base the scale's degree-0
/// frequency from the diapason), truncated, and keys whose P falls outside
/// the record range (±0.49) or whose frequency leaves [4.0879, 13288.748]
/// Hz get no record and stay silent. Supported here for equal temperament
/// (the Syngular basses: 110 Hz, record = key − 24; Static Displacement
/// 220.2 Hz, record = key − 12 at 440.4 Hz).
fn record_keys(inst: &Instrument, preset: &Preset) -> Result<(Vec<(u8, u8)>, Option<Preset>), Error> {
    // The lowest and highest MIDI key the preset plays (0 / 127 by default;
    // MKII Piano Bass 21 / 60). Keys outside get no record and stay silent.
    let (lo, hi) = (preset.keys.lowest, preset.keys.highest);
    let (keys, retuned) = record_keys_unranged(inst, preset)?;
    Ok((keys.into_iter().filter(|(k, _)| (lo..=hi).contains(&(*k as u32))).collect(), retuned))
}

fn record_keys_unranged(inst: &Instrument, preset: &Preset) -> Result<(Vec<(u8, u8)>, Option<Preset>), Error> {
    if !preset.tuning.transposing {
        return Ok((
            crate::note::reference_note::playable_keys(inst, preset).into_iter().map(|k| (k, k)).collect(),
            None,
        ));
    }
    let diapason = preset.tuning.diapason;
    let shift = 12.0 * (diapason as f64 / 440.0).log2();
    // Record ⌊K + shift⌋; prepared at 440·2^(frac(shift)/12) Hz it has the
    // key's frequency (its pitch is the whole record key here).
    let whole = (shift + 1e-6).floor();
    let frac = (shift - whole).max(0.0);
    let mut retuned = preset.clone();
    retuned.tuning.diapason = (440.0 * (frac / 12.0).exp2()) as f32;
    retuned.tuning.transposing = false;
    // The record range is the model's key range.
    let (first, last) = crate::note::reference_note::key_range(inst).ok_or(Error::NoKeyRows)?;
    let last = u8::try_from(last).ok().filter(|l| *l < 128).ok_or(Error::KeyRows(last))?;
    let keys = (0..128i32).filter_map(|k| {
        let r = k + whole as i32;
        (first as i32..=last as i32).contains(&r).then_some((k as u8, r as u8))
    });
    Ok((keys.collect(), Some(retuned)))
}

/// Strike value at which the woosh level is taken (velocity 32/127).
const WOOSH_STRIKE: f32 = 32.0 / 127.0;

/// The pedal woosh levels for the press and release directions. `level` is
/// the strike level at 32/127 with the preset's dynamics; `damping` the
/// prepared keys' damping times.
/// * Gain: the model's press or release level times 10^(N/20) with N the
///   Pedal Noise in dB (1 at 0 dB), times `level`, divided by 0.1046 in
///   double; 0 with Pedal Noise at −90 dB or below, Action Noises off, or
///   the model's woosh-off word set (both Steinway D models).
/// * Window: the model's window · 3 s. Release: max(1e-4, mean damping
///   time).
/// * Celeste and depth: a woosh starts at 10^(2x·G/20) times its level (1
///   when the exponent is 0), G the model's depth in dB and x = R·K the
///   celeste factor of the note-on stage, with R = Reversed Celeste and
///   K = the celeste amount (the celeste pedal is up here). x = 0, and the
///   factor 1, unless the reversed celeste is set (the Felt presets).
fn woosh_config(inst: &Instrument, preset: &Preset, level: f32, damping: &[f32]) -> Result<Option<WooshConfig>, Error> {
    let woosh = &inst.woosh;
    if woosh.synthesized {
        return Ok(None);
    }
    let db = preset.noises.pedal_noise;
    if !preset.noises.on || db <= -90.0 {
        return Ok(None);
    }
    let e = db_to_gain(db);
    let gain = |g: f32| ((g * e * level) as f64 / 0.1046) as f32;
    let window = woosh.smoother_window * 3.0;
    if damping.is_empty() {
        return Err("no damping times".into());
    }
    let mean = damping.iter().fold(0f32, |s, d| s + d) / damping.len() as f32;
    let release_time = if 0.0001 <= mean { mean } else { 0.0001 };
    // Pedal up: x = K · R exactly.
    let celeste = note::celeste(preset);
    Ok(Some(WooshConfig { gain: woosh.levels.map(gain), window, release_time, celeste, depth: woosh.celeste_depth_db }))
}
