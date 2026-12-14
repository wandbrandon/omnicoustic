//! Key inputs: what the preset and model give each key before its modes
//! are solved (pitch, stretch, strings, hammer tables, condition).
use super::*;
use library::InstrumentKind;
use library::preset::{DiatonicSwitch, Variation, VariationKind};

/// Runtime values not recovered statically. Each field names its source.
#[derive(Debug, Clone)]
pub struct Provisional {
    /// A configuration factor multiplying the diapason ratio.
    pub tuning_config_scale: f64,
    /// Whether random variation is on (inferred to stay on). When set, the
    /// random control and phase scale come from the model, and the
    /// frequency-perturbation amounts from three model curves; otherwise all
    /// are 0.
    pub variation_enabled: bool,
    /// Coupled-solver configuration: offset scale π and no leading imaginary
    /// part.
    pub solver_configuration: Configuration,
    /// The damping scale (the damper governor's term); 1 until traced.
    pub damping_scale: f32,
    /// Diagnostic override of the frequency factor a strike's modes are
    /// emitted at; `None`: the strike glide's first-block factor.
    pub pitch_factor: Option<f32>,
    /// A value subtracted from each weight before the logarithm.
    pub weight_log_offset: f64,
    /// The voice gain is the velocity-curve value times mixes of per-key and
    /// engine terms; only the preset velocity curve at velocity/127 is
    /// applied, times this. Its use as an initial-state amplitude factor is
    /// also an assumption.
    pub velocity_mix_gain: f32,
    /// Whether the note-on uses the noise excitation. It is not translated,
    /// so this must stay false.
    pub noise_excitation: bool,
    /// Diagnostic override of the stretch-tuning table (128 MIDI keys).
    /// `None` solves it
    /// (`stretch_table`).
    pub key_frequencies: Option<Vec<f32>>,
    /// Weight of the stretch solver's second-difference term; 1 in the
    /// reference.
    pub stretch_weight: f64,
}

impl Default for Provisional {
    fn default() -> Self {
        Self {
            tuning_config_scale: 1.,
            variation_enabled: true,
            solver_configuration: Configuration { offset_scale: std::f64::consts::PI, leading_imaginary: 0 },
            damping_scale: 1.,
            pitch_factor: None,
            weight_log_offset: 0.,
            velocity_mix_gain: 1.,
            noise_excitation: false,
            key_frequencies: None,
            stretch_weight: 1.,
        }
    }
}

/// Recovered per-key runtime inputs (note record / generator fields).
#[derive(Debug, Clone)]
pub struct KeyInputs {
    /// Internal key and pitch (MIDI key).
    pub(crate) internal_key: u32,
    /// The key's table row was rebuilt from its neighbours (a key the demo
    /// models mute; see `library::instrument::KeyPartials::rebuilt`).
    pub(crate) rebuilt: bool,
    pub pitch: f32,
    /// The fundamental (Hz).
    pub fundamental: f32,
    /// The key's frequency relative to equal temperament (read by the kind-3
    /// frequency matching).
    pub(crate) tuning_ratio: f32,
    pub quadratic: f32,
    pub first_curvature: f32,
    pub(crate) curvature_control: f32,
    pub(crate) damping_leak_percent: f32,
    pub(crate) damping_ratio: f32,
    pub(crate) shape: f32,
    pub random_control: f32,
    pub phase_scale: f32,
    pub(crate) floor_db: f32,
    pub(crate) weights: Vec<f32>,
    /// The preset's dB per partial (`partial_levels::PartialLevels`).
    pub(crate) preset_db: Vec<f32>,
    pub(crate) spectrum_db: Vec<f32>,
    /// The key's model table row (partial indices and stored weights), the lid
    /// mix and whether the preset adds the profile.
    pub(crate) indices: Vec<f32>,
    /// See `key_note_on::phase_offsets`.
    pub(crate) phase_offsets: [f32; 6],
    pub(crate) stored_row: Vec<f32>,
    pub(crate) model_mix: f32,
    pub(crate) profile_enabled: bool,
    /// The secondary-string branch (string share 0): each string solved on
    /// its own.
    pub(crate) strings: Option<SecondaryStrings>,
}

/// Per-string inputs of the secondary branch: ratio, amplitude, level and the
/// quadratic coefficient at key − 12 log₂(ratio), rounded.
#[derive(Debug, Clone)]
pub struct SecondaryStrings {
    pub(crate) ratios: Vec<f32>,
    pub(crate) gains: Vec<f32>,
    pub(crate) levels: Vec<f32>,
    pub(crate) quadratics: Vec<f32>,
}

/// MIDI note → internal key. With the factory presets' stored scale (12
/// steps of 100 cents, base key 60, reference key 69 at 440 Hz, empty
/// keyboard map) each note has pitch `cents/100 + 60`, which rounds to the
/// note itself; the internal key is therefore the MIDI note.
pub(crate) fn internal_key(note: u8) -> u32 {
    note as u32
}

/// The keys a preset plays. With the Keyboard Range switch on, exactly the
/// model's key list (harpsichord 31..=86, kalimba its 12 keys); off, the
/// model's key range ([`key_range`]: K2, Steinway D and 280VC 9..=113,
/// Steinway B 21..=108).
pub(crate) fn playable_keys(inst: &Instrument, preset: &Preset) -> Vec<u8> {
    let list = &inst.keys.playable;
    if list.is_empty() {
        return (21..=108).collect();
    }
    if preset.keys.keyboard_range {
        return extended_key_list(inst, preset, list).into_iter().filter(|&k| k < 128).map(|k| k as u8).collect();
    }
    let (lo, hi) = key_range(inst).unwrap_or((21, 108));
    (lo..=hi.min(127)).map(|k| k as u8).collect()
}

/// The model key list; with the preset's Diatonic Mode switch = 2 it is
/// extended downwards from its first key k while the instrument stores the
/// partials of key k + 1, prepending k − 1, until a key at or below the floor
/// (a table indexed by the preset's mode − 2, else 40).
pub(crate) fn extended_key_list(inst: &Instrument, preset: &Preset, list: &[u32]) -> Vec<u32> {
    const FLOORS: [f32; 10] = [38.0, 38.0, 38.0, 38.0, 40.0, 40.0, 36.0, 36.0, 40.0, 38.0];
    let mut keys = list.to_vec();
    if preset.guitar.diatonic_switch != DiatonicSwitch::Keyswitches {
        return keys;
    }
    let mode = preset.guitar.diatonic_mode.wrapping_sub(2);
    let floor = FLOORS.get(mode as usize).copied().unwrap_or(40.0);
    let first = list[0];
    if (first as i32 as f32) <= floor || (first as i32) < 1 {
        return keys;
    }
    let rows = &inst.keys.partials;
    let mut u = first as usize;
    while rows.get(u).is_some_and(library::instrument::KeyPartials::stored) {
        let k = u as i32 - 1;
        keys.insert(0, k as u32);
        if u < 2 {
            break;
        }
        u -= 1;
        if k as f32 <= floor {
            break;
        }
    }
    keys
}

/// The instrument's key range: the first and the last key whose partials
/// it stores.
pub(crate) fn key_range(inst: &Instrument) -> Option<(u32, u32)> {
    let rows = &inst.keys.partials;
    let lo = rows.iter().take_while(|r| !r.stored()).count() as u32 + 1;
    let hi = rows.iter().rposition(library::instrument::KeyPartials::stored)? as u32 + 1;
    Some((lo, hi))
}

/// The Condition's mistuning factor of `key`: none without a condition, or when
/// the model kind or the preset's Diatonic Mode switch is 2; else
/// `2^(d·(u + 0.3)/3.2 · P(key) / 1200)` with d = 0.1·C(condition),
/// C the curve (p, p), (1, 0), (5, 10), (10, 40) (p taken as 0: it only
/// matters below condition 1), P the curve (48, −200), (60, −250),
/// (96, −350) cents, and u the hash of (a fixed salt, condition seed, key
/// index from the first playable key).
pub(crate) fn condition_mistuning(inst: &Instrument, preset: &Preset, key: u32) -> Option<f32> {
    let c = preset.condition.amount;
    if c == 0.0
        || inst.kind == InstrumentKind::StruckBars
        || preset.guitar.diatonic_switch == DiatonicSwitch::Keyswitches
    {
        return None;
    }
    let d =
        library::interpolate(&[0.0, 1.0, 5.0, 10.0], &[0.0, 0.0, 10.0, 40.0], c, library::Boundary::Clamp) as f64 * 0.1;
    let first = playable_keys(inst, preset).first().copied().unwrap_or(21) as u32;
    let hash = physics::resonance::condition_hash_words(0, 0x6afa7857, preset.condition.seed, key.wrapping_sub(first));
    let u = dsp::rng::unit(hash);
    let p = library::interpolate(&[48.0, 60.0, 96.0], &[-200.0, -250.0, -350.0], key as f32, library::Boundary::Clamp);
    let cents = ((d * (u as f64 + 0.3)) / 3.2) * p as f64;
    Some((cents / 1200.0).exp2() as f32)
}

/// The primary string's frequency ratio. The primary branch runs for string
/// share 1 and the secondary one for 0; a share between them blends both,
/// which no supplied model uses.
pub(crate) fn string_ratio_first(inst: &Instrument) -> Result<f32, Error> {
    let (ratios, share) = (&inst.strings.frequency_ratios, inst.strings.primary_share);
    if share != 1.0 && share != 0.0 {
        return Err(Error::StringShare(share));
    }
    ratios.first().copied().ok_or(Error::Unusable("model string frequency ratios are empty"))
}

/// Recovers the runtime inputs of one key from the model and a preset
/// (mutation disabled).
/// The preset's profile curve (dB over Hz) with every positive knot replaced
/// by its natural log, so the mode weights and the extra-partial terms
/// evaluate it at ln(frequency), clamped.
pub(crate) fn profile_curve(preset: &Preset) -> Result<(Vec<f32>, Vec<f32>), Error> {
    let c = &preset.hammer.equalizer;
    if c.components() != 1 {
        return Err("equalizer curve is not scalar".into());
    }
    let knots = c.knots.iter().map(|&k| if k > 0.0 { k.ln() } else { k }).collect();
    Ok((knots, c.values.clone()))
}

/// Builds the stretch solver's inputs and passes them to `f`. `None` when
/// the preset's stretch switch is 0, where the stretch scaling is skipped.
pub(crate) fn with_stretch_input<T>(
    inst: &Instrument,
    preset: &Preset,
    provisional: &Provisional,
    f: impl FnOnce(&physics::stretch_tuning::Input<'_>) -> Result<T, Error>,
) -> Result<Option<T>, Error> {
    use physics::stretch_tuning::{Input, smoothing};
    let t = &preset.tuning;
    if !t.stretch_tuning {
        return Ok(None);
    }
    // An interval of 0 becomes ⌊12·log₂(model value) + ½⌋.
    let partial_curve = |x: f32| t.stretch_points.at(x, library::Boundary::Clamp).unwrap_or(f32::NAN);
    let interval = match t.stretch_interval {
        0 => ((inst.tuning.stretch_interval_ratio.log2() * 12.0) as f64 + 0.5).floor() as i32,
        n => n as i32,
    };
    let inharmonicity = (0..128)
        .map(|k| crate::note::note_preparation::stored_key_physics_scalar(inst, preset, k).map(|p| p.quadratic))
        .collect::<Result<Vec<f64>, Error>>()?;
    let input = Input {
        reference_frequency: inst.tuning.reference_frequency,
        inharmonicity_scale: t.octave_stretching,
        interval,
        partial_curve: &partial_curve,
        smoothing: smoothing(inst.tuning.stretch_smoothing, t.stretch_tuning_roughness),
        second_difference_weight: provisional.stretch_weight,
        inharmonicity: &inharmonicity,
    };
    f(&input).map(Some)
}

/// The stretch-tuning table for this model and preset.
pub(crate) fn stretch_table(
    inst: &Instrument,
    preset: &Preset,
    provisional: &Provisional,
) -> Result<Option<[f32; 128]>, Error> {
    with_stretch_input(inst, preset, provisional, |input| {
        physics::stretch_tuning::solve(input).map_err(|source| Error::StretchTuning { stage: "stretch solver", source })
    })
}

/// What the preset and model give one key before its modes are solved. The
/// Condition enters through the component offsets, the boundary controls and
/// the record levels; it does not touch the tuning.
///
/// # Errors
///
/// A curve that cannot be read at the key, a model that has no table row for the key, a tuning or
/// curvature stage that fails, or a mode weight calculation that fails.
pub fn key_inputs(inst: &Instrument, preset: &Preset, note: u8, provisional: &Provisional) -> Result<KeyInputs, Error> {
    let key = internal_key(note);
    let pitch = key as f32;
    let (fundamental, tuning_ratio, inverse_square) = key_tuning(inst, preset, key, provisional)?;
    let (quadratic, first_curvature, strings) = key_curvatures(inst, preset, key, inverse_square)?;

    let s = &inst.strings;
    let curvature_control = inst.tuning.curvature_control.clamped(pitch, "curvature control")?;
    let damping_leak_percent = s.damping_leak_percent.clamped(pitch, "damping leak")?;
    let damping_ratio = s.damping_ratio.clamped(pitch, "damping ratio")?.max(1.0).min(1e6);
    let shape = s.shape.clamped(pitch, "string shape")?.max(0.0).min(1.0);
    let floor = preset.tuning.direct_sound_per_key.clamped(pitch, "floor")?
        * s.direct_sound_floor.clamped(pitch, "direct sound floor")?
        * preset.tuning.direct_sound;
    let floor_db = floor.max(0.0).min(100.0);
    let (random_control, phase_scale) = if provisional.variation_enabled {
        (inst.boundary.random_control, s.phase_scale.clamped(pitch, "phase scale")?)
    } else {
        (0., 0.)
    };

    // Mode weights.
    let row = key.checked_sub(1).and_then(|k| inst.keys.partials.get(k as usize)).ok_or("missing key table row")?;
    let (indices, values) = (&row.indices[..], &row.spectrum[..]);
    let hardness = key_hardness(inst, preset, pitch)?;
    let model_mix = lid_mix(inst, preset);
    let spectrum = &inst.modes.spectrum;
    let model_db = |ln_f: f32| spectrum.at(ln_f, library::Boundary::Clamp).unwrap_or(f32::NAN);
    let profile_curve = profile_curve(preset)?;
    let profile = |ln_f: f32| library::interpolate(&profile_curve.0, &profile_curve.1, ln_f, library::Boundary::Clamp);
    let profile_enabled = preset.hammer.equalizer_on;
    let per_key = |v: &[f32], what: &'static str| -> Result<f32, Error> {
        v.get(key as usize - 1).copied().ok_or(Error::NoKey { what, key })
    };
    let levels = crate::note::partial_levels::partial_levels(inst, preset, pitch)?;
    let mut weights = mode_weights::weights(&mode_weights::Input {
        values,
        indices,
        quadratic,
        fundamental,
        profile_db: profile_enabled.then_some(&profile as &dyn Fn(f32) -> f32),
        model_db: &model_db,
        model_mix,
        partial_db: &levels.weights_db,
        hardness,
        centre: inst.modes.weight_centre.clamped(pitch, "mode weight centre")?,
        width: inst.modes.weight_width.clamped(pitch, "mode weight width")?,
        level: per_key(&inst.modes.key_level, "key level")?,
        slope: per_key(&inst.modes.key_slope, "key slope")?,
        log_offset: provisional.weight_log_offset,
    })
    .map_err(|source| Error::ModeWeights { stage: "mode weights", source })?;
    apply_clavinet_pickups(&mut weights, indices, inst, preset, pitch, fundamental)?;
    let phase_offsets = crate::note::key_note_on::phase_offsets(inst, preset, pitch)?;
    Ok(KeyInputs {
        phase_offsets,
        rebuilt: row.rebuilt,
        internal_key: key,
        pitch,
        fundamental,
        tuning_ratio,
        quadratic,
        first_curvature,
        curvature_control,
        damping_leak_percent,
        damping_ratio,
        shape,
        random_control,
        phase_scale,
        floor_db,
        weights,
        preset_db: levels.preset_db,
        spectrum_db: levels.spectrum_db,
        indices: indices.to_vec(),
        stored_row: values.to_vec(),
        model_mix,
        profile_enabled,
        strings,
    })
}

/// The preset's tuning scale: its cents, base key, reverse flag and keyboard
/// map (empty → identity).
fn preset_scale(preset: &Preset) -> Result<tuning::Scale, Error> {
    let t = &preset.tuning;
    let cents = &t.scale_cents;
    let mapping: Vec<i32> =
        if t.keyboard_map.is_empty() { (0..cents.len() as i32).collect() } else { t.keyboard_map.clone() };
    tuning::Scale::new(cents, &mapping, t.scale_root_key, t.scale_reversed)
        .map_err(|source| Error::Tuning { stage: "scale", source })
}

/// A record's frequency stretched by Octave Stretching s around A4, without
/// the table: with x = f/440 and n = 12·log₂(x) rounded through 69 + n,
/// f·r, r = 2^(n·((s − 1)·0.020833373·0.5 + 1)/12) / x.
fn octave_stretched(f: f32, octave_stretching: f32) -> f32 {
    let x = f / 440.0;
    let n = (69.0f64 + (x.log2() * 12.0) as f64) as f32 as f64 - 69.0;
    let k = (octave_stretching - 1.0) * 0.020_833_373 * 0.5 + 1.0;
    let r = ((n * k as f64) / 12.0).exp2() / x as f64;
    f * r as f32
}

/// The key's tuning: the fundamental with its Condition mistuning m, the ratio
/// to the model's equal temperament, `f / (2^((pitch − 69)/12) · f_ref)` times
/// the diapason factor, the stretch and m, and the scale of the key's
/// curvatures: a worn string keeps its stiffness while its tension drifts,
/// so under a Condition they grow by 1/(m · stretch)², the stretch being the
/// preset's own curve (a Condition too small to mistune still applies it).
fn key_tuning(
    inst: &Instrument,
    preset: &Preset,
    key: u32,
    provisional: &Provisional,
) -> Result<(f32, f32, f64), Error> {
    let pitch = key as f32;
    let scale = preset_scale(preset)?;
    let reference_key = preset.tuning.reference_key;
    let reference_frequency = preset.tuning.diapason;
    let frequency_of = |k: i32| {
        tuning::key_frequency(&scale, reference_key, reference_frequency, k)
            .map_err(|source| Error::Tuning { stage: "tuning", source })?
            .ok_or(Error::NoTuning(k))
    };
    // With the stretch switch on, each record is scaled by the stretch
    // table's deviation from equal temperament, before the diapason
    // normalisation reads the reference record.
    let table = match provisional.key_frequencies.as_ref() {
        Some(t) => {
            Some(t.as_slice().try_into().map_err(|_| Error::Components { what: "key frequencies", count: "128" })?)
        }
        None => stretch_table(inst, preset, provisional)?,
    };
    let octave_stretching = preset.tuning.octave_stretching;
    let stretched = |k: i32| -> Result<f32, Error> {
        let f = frequency_of(k)?;
        match &table {
            None => Ok(octave_stretched(f, octave_stretching)),
            Some(t) => {
                Ok(f * physics::stretch_tuning::key_ratio(t, k as u32, k as f32, inst.tuning.reference_frequency))
            }
        }
    };
    let frequency = stretched(key as i32)?;
    let factor =
        tuning::diapason_factor(reference_frequency, stretched(reference_key)?, provisional.tuning_config_scale);
    // The preset's stretch curve (cents) for one unison voice; more unison
    // voices would modify it (not traced).
    let stretch = preset.tuning.detune.clamped(pitch, "stretch")?;
    let fundamental = tuning::stretched_fundamental(stretch, factor * frequency)
        .map_err(|source| Error::Tuning { stage: "stretch", source })?;
    let worn = condition_mistuning(inst, preset, key);
    let mistune = worn.unwrap_or(1.0);
    let stretch_factor = fundamental / (factor * frequency);
    let inverse_square = worn.map_or(1.0, |m| {
        let detuned = (m as f64 * stretch_factor as f64) as f32;
        (1.0 / (detuned * detuned)) as f64
    });
    let equal = ((pitch as f64 - 69.0) / 12.0).exp2() * inst.tuning.reference_frequency as f64;
    let tuning_ratio = (frequency_of(key as i32)? as f64 / equal) as f32 * factor * stretch_factor * mistune;
    Ok((fundamental * mistune, tuning_ratio, inverse_square))
}

/// The key a string of frequency ratio r reads its curvature from:
/// round(key − 12 log₂ r), within the table.
fn curvature_key(key: u32, ratio: f32) -> Result<u32, Error> {
    let shift = dsp::math::log2_positive(ratio).map_err(|source| Error::Domain { stage: "log2", source })?;
    Ok(((key as f32 - shift * 12.) as f64 + 0.5).floor().clamp(0., 127.) as u32)
}

/// The curvatures: the quadratic coefficient (the table entry at the key), the
/// first string's and any secondary strings', at their [`curvature_key`]s. The
/// Condition scales each by `inverse_square` ([`key_tuning`]).
fn key_curvatures(
    inst: &Instrument,
    preset: &Preset,
    key: u32,
    inverse_square: f64,
) -> Result<(f32, f32, Option<SecondaryStrings>), Error> {
    let quadratic_at = |k: u32| {
        crate::note::note_preparation::stored_key_physics_scalar(inst, preset, k)
            .map(|p| (inverse_square * p.quadratic) as f32)
    };
    let quadratic = quadratic_at(key)?;
    let first_curvature = quadratic_at(curvature_key(key, string_ratio_first(inst)?)?)?;
    let s = &inst.strings;
    let strings = if s.primary_share == 0.0 {
        let quadratics = s
            .frequency_ratios
            .iter()
            .map(|&r| quadratic_at(curvature_key(key, r)?))
            .collect::<Result<Vec<f32>, Error>>()?;
        Some(SecondaryStrings {
            ratios: s.frequency_ratios.clone(),
            gains: s.amplitudes.clone(),
            levels: s.levels.clone(),
            quadratics,
        })
    } else {
        None
    };
    Ok((quadratic, first_curvature, strings))
}

/// The hammer's hardness: model curve × preset curve × Character, in [0.1, 10].
fn key_hardness(inst: &Instrument, preset: &Preset, pitch: f32) -> Result<f32, Error> {
    Ok((inst.hammer.hardness.clamped(pitch, "hammer hardness")?
        * preset.hammer.character_per_key.clamped(pitch, "hardness")?
        * preset.hammer.character)
        .max(0.1)
        .min(10.))
}

/// Lid mix = the preset's lid position when the preset's or the
/// instrument's lid switch is on, else 1.
fn lid_mix(inst: &Instrument, preset: &Preset) -> f32 {
    if preset.soundboard.lid || inst.soundboard.lid_switch { preset.soundboard.lid_position } else { 1.0 }
}

/// The Clavinet's pickups (the Clavinet with the model's pickup word set; its
/// constant is π). The Low / High Mic values come from the preset, 1 when
/// it does not store them.
fn apply_clavinet_pickups(
    weights: &mut [f32],
    indices: &[f32],
    inst: &Instrument,
    preset: &Preset,
    pitch: f32,
    fundamental: f32,
) -> Result<(), Error> {
    let c = &inst.clavinet;
    let single = c.pickup_mode;
    if inst.kind == InstrumentKind::Clavinet && single != 0 {
        mode_weights::clavinet_pickups(
            weights,
            indices,
            preset.pickups.clavinet_low,
            preset.pickups.clavinet_high,
            c.pickup_low.clamped(pitch, "clavinet low pickup")?,
            c.pickup_high.clamped(pitch, "clavinet high pickup")?,
            c.pickup_floor.clamped(pitch, "clavinet pickup floor")?,
            c.pickup_tilt.clamped(pitch, "clavinet pickup tilt")?,
            fundamental,
            single > 1,
        );
    }
    Ok(())
}

/// Hammer tables of one key from the model and preset.
pub(crate) fn hammer_tables(inst: &Instrument, preset: &Preset, pitch: f32) -> Result<hammer::HammerTables, Error> {
    let five = |curves: &[library::Curve; 5], what: &'static str| -> Result<[f32; 5], Error> {
        let mut out = [0f32; 5];
        for (v, c) in out.iter_mut().zip(curves) {
            *v = c.clamped(pitch, what)?;
        }
        Ok(out)
    };
    let knots = |t: &library::instrument::HardnessTable| -> Result<[f32; 5], Error> {
        let v = t.velocity_knots.row(pitch, "hammer knots")?;
        <[f32; 5]>::try_from(v.as_slice()).map_err(|_| Error::Components { what: "hammer knots", count: "5" })
    };
    let [a, b] = &inst.hammer.hardness_tables;
    let knots_a = knots(a)?;
    let curves_a = five(&a.hardness, "hammer hardness A")?;
    let (knots_b, curves_b) = (knots(b)?, five(&b.hardness, "hammer hardness B")?);
    let (aux_a, aux_b) = (five(&a.auxiliary, "hammer auxiliary A")?, five(&b.auxiliary, "hammer auxiliary B")?);
    let hm = hammer::HammerModel { knots_a, curves_a, aux_a, knots_b, curves_b, aux_b };
    let h = &preset.hammer;
    let at = |c: &library::Curve, what: &'static str| c.clamped(pitch, what);
    let controls = hammer::HardnessControls {
        piano: h.hardness_piano,
        mezzo: h.hardness_mezzo,
        forte: h.hardness_forte,
        piano_curve: at(&h.hardness_piano_per_key, "hardness piano")?,
        mezzo_curve: at(&h.hardness_mezzo_per_key, "hardness mezzo")?,
        forte_curve: at(&h.hardness_forte_per_key, "hardness forte")?,
        shape_curve: at(&h.hardness_per_key, "hardness")?,
        shape_scalar: h.hardness,
    };
    Ok(hammer::tables(&hm, &controls, h.hardness_variations.map(|v| modifier_entry(&v))))
}

/// A variation as the hammer table's entry: on, the mode's code (0 offset,
/// 1 scale, else off) and the range's bits.
fn modifier_entry(v: &Variation) -> [u32; 4] {
    let mode = match v.kind {
        VariationKind::Offset => 0,
        VariationKind::Scale => 1,
        VariationKind::Off => 2,
    };
    [v.on as u32, mode, v.low.to_bits(), v.high.to_bits()]
}
