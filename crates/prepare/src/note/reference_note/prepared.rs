//! Prepared keys and voices: each key's solved modes and the voice a strike
//! builds from them.
use super::*;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Mode {
    pub(crate) frequency: f32,
    pub(crate) damping: f32,
    pub(crate) amplitude: f32,
    pub(crate) phase: f32,
}

/// Exactly the inputs [`physics::mode_bank::ModeBank`] needs for one voice, prepared at note-on.
/// `feedback`/`excitation` are interleaved in the bank's layout for
/// `layout_shift`; `old`/`current` are the per-mode resonator state. A
/// voice whose `excitation_mode` drives the bank runs through
/// `render_driven` with the excitation coefficients; otherwise through
/// `render_free`.
/// Amplitudes are at the recovered level: the largest component amplitude of
/// the key is 1, times the voice gain.
#[derive(Debug, Clone)]
pub struct PreparedVoice {
    pub feedback: Vec<f32>,
    pub excitation: Vec<f32>,
    pub old: Vec<f32>,
    pub current: Vec<f32>,
    pub(crate) layout_shift: u32,
    pub(crate) excitation_mode: excitation::Mode,
    /// The amplitude floor of the strike's limit mode
    /// (`coefficients::amplitude_limits`); the voice drops modes whose
    /// energy falls below its square. 0: none.
    pub(crate) floor: f32,
    /// max(1, smallest damping of the reference row) after the note-on stage,
    /// for the damper governor.
    pub(crate) reference_damping: f32,
    /// The gain the coefficients were emitted at (volume × level gain); the
    /// voice render also scales the action noise sample by it.
    pub gain: f32,
    /// The strike value, compared at a re-strike.
    pub(crate) strike: f32,
    /// Modes per generator plane (bank segments), in mode order.
    pub planes: Vec<usize>,
    /// The soundboard group plane p feeds (`KeyNoteOn::plane_groups`).
    pub(crate) plane_groups: Vec<usize>,
    /// The pickup chain the first plane runs through after the voice gain.
    pub(crate) pickup: Option<physics::tine::Pickup>,
    /// The quadratic terms of the folded plane and of the bus output (harp
    /// send).
    pub(crate) quadratic: (f32, f32),
    /// The strike's pitch glide and what recomputing the feedback for a
    /// new frequency factor needs: each mode as the free-bank setup keeps it,
    /// in mode order. Below its threshold at once the law is inert (a = 0),
    /// the modes kept for a vibrato.
    pub glide: Option<VoiceGlide>,
    /// The onset window the string output is multiplied by.
    pub onset: Option<lifecycle::OnsetEnvelope>,
    /// The plane delay lines' setup, the same for every plane.
    pub(crate) plane_delay: Option<physics::plane_delay::Setup>,
    /// The key's flight time (`no::flight`): samples the generator starts
    /// late, and the note-on damper lift speed (per second).
    pub(crate) flight: u32,
    pub(crate) lift: f32,
    /// Per mode, in mode order: the table frequency (Hz) and the
    /// merged-table index; and the primary array's row count.
    pub(crate) mode_hz: Vec<f32>,
    pub(crate) mode_index: Vec<u32>,
    pub(crate) base_rows: u32,
    /// The merged table's frequency (Hz) at the reference row, component 0.
    pub(crate) reference_hz: f32,
    /// Blooming (`physics::blooming`): the envelope and the per-mode
    /// profile, or `None`.
    pub(crate) blooming: Option<(physics::blooming::Envelope, std::sync::Arc<Vec<f32>>)>,
    /// The key-release player's draws at its arming: a level offset d in dB
    /// (the level becomes level·10^(d/40), within [0, 100]) and the release
    /// position offset; 0 without the Key Release Noise modifier.
    pub(crate) release_offsets: (f32, f32),
    /// The band factors a later carried strike takes over.
    pub(crate) bands: no::BandFactors,
}

/// See [`PreparedVoice::glide`]. A new factor k retunes the modes
/// (`coefficients::retune`, angle step dt·2π·k, damping × scale·max(1, k)).
#[derive(Debug, Clone)]
pub struct VoiceGlide {
    pub law: lifecycle::PitchGlide,
    /// The factor the modes are tuned to and the damping scale.
    pub(crate) factor: f32,
    pub scale: f32,
    pub modes: Vec<coefficients::ModeTuning>,
    pub(crate) start: BankStart,
}

/// How a glide's bank starts, with what a retune needs of each mode, in
/// mode order.
#[derive(Debug, Clone)]
pub enum BankStart {
    /// A free bank's (amplitude·gain, phase), for a build at another factor
    /// (`excitation::free_initial_state`).
    Free(Vec<[f32; 2]>),
    /// A driven bank's a·cos φ, for its excitation at each retune
    /// ([`coefficients::drive_weight`]).
    Driven(Vec<f32>),
}

impl PreparedVoice {
    pub fn modes(&self) -> usize {
        self.old.len()
    }
}

/// Prepares one voice of factory preset state `preset` of `model` for MIDI
/// `key` at `velocity` (1..=127) and `sample_rate`. Presets that need
/// untranslated branches (mutation) are rejected with an error.
///
/// # Errors
///
/// Anything [`prepare_key`] rejects, or a strike that fails to build its voice.
pub fn prepare_voice(
    inst: &Instrument,
    preset: &Preset,
    key: u32,
    velocity: u8,
    sample_rate: u32,
    provisional: &Provisional,
) -> Result<PreparedVoice, Error> {
    prepare(inst, preset, key, velocity, sample_rate, provisional).map(|p| p.voice)
}

pub(crate) struct Prepared {
    pub(crate) voice: PreparedVoice,
    pub(crate) table: Vec<Mode>,
    pub(crate) components: usize,
}

/// One key solved once: its mode arrays before
/// the note-on stage and the note-on inputs.
pub struct PreparedKey {
    pub(crate) primary: ModeArray,
    pub(crate) secondary: Option<ModeArray>,
    pub(crate) levels: Option<Vec<f32>>,
    pub(crate) second_level: f32,
    pub(crate) merge_switch: f32,
    pub(crate) note_on: KeyNoteOn,
    /// The note-on response table.
    pub(crate) velocity: crate::note::response_tables::Table,
    /// The preset's Velocity Offset plus its per-key curve at the pitch,
    /// clamped to [−1, 1] ([`physics::note_on::velocity_offset`]).
    pub(crate) velocity_offset: f32,
    pub(crate) fundamental: f32,
    pub(crate) internal_key: u32,
    /// Prepared from a table row rebuilt from its neighbours.
    pub(crate) rebuilt: bool,
    /// The strikes' excitation (see [`emit`]).
    pub(crate) excitation_mode: excitation::Mode,
    /// The rate the key's voices are emitted at.
    pub(crate) sample_rate: u32,
    pub(crate) provisional: Provisional,
}

impl std::fmt::Debug for PreparedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedKey").finish_non_exhaustive()
    }
}

impl PreparedKey {
    /// Whether the instrument carries a sampled-excitation waveform: then
    /// strikes drive the bank from rest instead of writing its initial state.
    pub fn set_sampled_excitation(&mut self, on: bool) {
        if self.excitation_mode != excitation::Mode::Noise {
            self.excitation_mode = excitation::Mode::without_noise(on);
        }
    }

    pub(crate) fn internal_key(&self) -> u32 {
        self.internal_key
    }

    /// Whether the key was prepared from a table row rebuilt from its
    /// neighbours: a key the demo models mute, which the trial never plays.
    pub fn rebuilt(&self) -> bool {
        self.rebuilt
    }

    /// The level gain at strike value `v` with `dynamics` (dB) in place of the
    /// key's own; the law and curve are the note array's.
    pub fn level_gain(&self, v: f32, dynamics: f32) -> f32 {
        let k = &self.note_on;
        let curve = library::interpolate(&k.level_curve.0, &k.level_curve.1, v * 1.007_874, library::Boundary::Clamp);
        no::level_gain(&k.level, dynamics, curve, v)
    }
}

/// Solves `key` of `preset` once at `sample_rate`.
/// [`PreparedKey::voice_stage`] then builds the voice of each strike from it.
///
/// # Errors
///
/// A `sample_rate` of zero, a `key` that is not a MIDI note, a noise excitation
/// ([`Error::ExcitationMode`]), a model that stores no modes for the key, or a stage (tuning,
/// curvature, mode solve, note-on) that fails.
pub fn prepare_key(
    inst: &Instrument,
    preset: &Preset,
    key: u32,
    sample_rate: u32,
    provisional: &Provisional,
) -> Result<PreparedKey, Error> {
    if sample_rate == 0 {
        return Err("sample rate must be nonzero".into());
    }
    let note = u8::try_from(key).ok().filter(|k| *k < 128).ok_or("key must be a MIDI note")?;
    // A sampled excitation (mode 1) is marked by the caller with
    // `set_sampled_excitation`, and the strike then drives the bank (`emit`).
    // Here only mode 2 (noise) is refused.
    let mode = if provisional.noise_excitation { excitation::Mode::Noise } else { excitation::Mode::InitialState };
    if mode != excitation::Mode::InitialState {
        return Err(Error::ExcitationMode(mode));
    }
    let inputs = key_inputs(inst, preset, note, provisional)?;
    let primary = mode_array(inst, preset, &inputs, sample_rate as f32, provisional, 0)?;
    if primary.rows == 0 {
        return Err("the model stores no modes for this key".into());
    }
    let secondary = match inst.boundary.second_array {
        Some(_) => {
            let mut second = mode_array(inst, preset, &inputs, sample_rate as f32, provisional, 1)?;
            perturb_secondary(inst, &inputs, &mut second, provisional)?;
            Some(second)
        }
        None => None,
    };
    let row_frequencies: Vec<f32> =
        (0..primary.rows).map(|r| primary.modes[r * primary.components].frequency).collect();
    let profile = profile_curve(preset)?;
    let ctx = KeyContext {
        key: inputs.internal_key,
        pitch: inputs.pitch,
        fundamental: inputs.fundamental,
        tuning_ratio: inputs.tuning_ratio,
        row_frequencies: &row_frequencies,
        indices: &inputs.indices,
        shaping_gain: physics::note_record::shaping_gain(&inputs.stored_row, &inputs.weights),
        preset_db: &inputs.preset_db,
        spectrum_db: &inputs.spectrum_db,
        model_mix: inputs.model_mix,
        profile_db: inputs.profile_enabled.then_some(&profile),
        sample_rate: sample_rate as f32,
        variation: provisional.variation_enabled,
    };
    let note_on = key_note_on(inst, preset, &ctx)?;
    let velocity = crate::note::response_tables::response_tables(inst, preset)?.note_on;
    let offset_at = preset.dynamics.velocity_offset_per_key.at(note_on.record.pitch, library::Boundary::Clamp);
    let velocity_offset = (preset.dynamics.velocity_offset + offset_at.unwrap_or(0.0)).clamp(-1.0, 1.0);
    Ok(PreparedKey {
        levels: array_levels(inst, inputs.pitch)?,
        second_level: inst.modes.energy_scale,
        merge_switch: inst.boundary.second_array.as_ref().map_or(0.0, |a| a.merge),
        primary,
        secondary,
        note_on,
        velocity,
        velocity_offset,
        fundamental: inputs.fundamental,
        internal_key: inputs.internal_key,
        rebuilt: inputs.rebuilt,
        excitation_mode: mode,
        sample_rate,
        provisional: provisional.clone(),
    })
}

/// The row whose component-0 frequency is nearest the primary string's base
/// frequency `(offset + f₀) / ratio`, here the fundamental (the first
/// minimum wins).
pub(crate) fn reference_row(a: &ModeArray, target: f32) -> usize {
    let mut best = (0usize, f64::INFINITY);
    for r in 0..a.rows {
        let d = (a.modes[r * a.components].frequency - target).abs() as f64;
        if d < best.1 || r == 0 {
            best = (r, d);
        }
    }
    best.0
}

impl PreparedKey {
    /// The strike value of note-on response input `input`: before the pedals
    /// (for the flight time) and with them.
    pub(crate) fn strike_value(&self, input: f32, pedals: no::StrikePedals) -> (f32, f32) {
        let k = &self.note_on;
        let v = physics::lifecycle::response(&self.velocity, input, physics::lifecycle::ResponseKind::NoteOn);
        // The Velocity Offset bends the response's output, not its input
        // (0x10066697c takes the response 0x1004256b8 left at the event's
        // +0x20): hooked on K2 Sweet, a C6 at velocity 1 whose dithered
        // input 0.01514 falls in the model curve's dead zone strikes at 0,
        // where the offset taken first moved it past the zone's edge.
        let v = physics::note_on::velocity_offset(v, self.velocity_offset);
        // With a celeste factor C the strike value is divided by
        // (2/x − 2)·C + 1, x the key's celeste strike parameter.
        let celeste = k.celeste.factor(pedals.celeste);
        let v = if celeste != 0.0 { v * (1.0 / ((2.0 / k.celeste_strike - 2.0) * celeste + 1.0)) } else { v };
        // The pedals then act on it.
        (v, v * pedals.strike_gain)
    }

    /// The note-on stage inputs of this key.
    pub fn note_on(&self) -> &crate::note::key_note_on::KeyNoteOn {
        &self.note_on
    }

    /// The strike point of one note-on when its random modifier is on
    /// (drawn from the engine state, then folded), times `factor` before the mirror and clamp (a hammer bounce's
    /// 1 + 0.1·(u − ½), a guitar's fret ratio); `None` when neither the
    /// modifier nor the factor moves it (a key without a modifier draws
    /// nothing).
    pub fn draw_strike_point(&self, draw: &mut dyn FnMut() -> u32, point: no::PointInput) -> Option<f32> {
        let k = &self.note_on;
        let raw = match (k.strike_point_modifier, point) {
            (Some(m), _) => mode_preparation::random_range_with(k.strike_point_raw, Some(m), draw),
            (None, no::PointInput::Scaled(1.0)) => return None,
            (None, _) => k.strike_point_raw,
        };
        Some(crate::note::key_note_on::strike_point(match point {
            no::PointInput::Scaled(f) => raw * f,
            no::PointInput::Fixed(x) => x,
        }))
    }

    /// The fundamental (Hz).
    pub fn fundamental(&self) -> f32 {
        self.fundamental
    }

    /// The key as the harp description builder reads it: the first mode array
    /// before the note-on stage.
    pub fn harp_key(&self, pitch: f32, damping_time: f32, has_damper: bool) -> physics::harp_description::HarpKey {
        let a = &self.primary;
        physics::harp_description::HarpKey {
            pitch,
            components: a.components,
            rows: a.rows,
            frequency: a.modes.iter().map(|m| m.frequency).collect(),
            damping: a.modes.iter().map(|m| m.damping).collect(),
            damping_time,
            has_damper,
        }
    }
}

pub(crate) fn to_table(a: &ModeArray) -> ModeTable {
    let mut t = ModeTable::new(a.components, a.rows);
    for (i, m) in a.modes.iter().enumerate() {
        t.frequency[i] = m.frequency;
        t.damping[i] = m.damping;
        t.amplitude[i] = m.amplitude;
        t.phase[i] = m.phase;
    }
    t
}

pub(crate) fn from_table(t: &ModeTable) -> ModeArray {
    let modes = (0..t.rows * t.components)
        .map(|i| Mode {
            frequency: t.frequency[i],
            damping: t.damping[i],
            amplitude: t.amplitude[i],
            phase: t.phase[i],
        })
        .collect();
    ModeArray { modes, rows: t.rows, components: t.components }
}

impl PreparedKey {
    /// The voice of velocity layer `velocity` ([`Strike::layer`]).
    pub(crate) fn voice_for(&self, velocity: u8) -> Result<PreparedVoice, Error> {
        if velocity == 0 || velocity > 127 {
            return Err("velocity must be 1..=127".into());
        }
        self.voice_stage(Strike::layer(self, velocity)).map(|s| s.voice)
    }
}

pub(crate) fn prepare(
    inst: &Instrument,
    preset: &Preset,
    key: u32,
    velocity: u8,
    sample_rate: u32,
    provisional: &Provisional,
) -> Result<Prepared, Error> {
    let pk = prepare_key(inst, preset, key, sample_rate, provisional)?;
    let voice = pk.voice_for(velocity)?;
    let components = pk.primary.components;
    Ok(Prepared { voice, table: pk.primary.modes, components })
}
