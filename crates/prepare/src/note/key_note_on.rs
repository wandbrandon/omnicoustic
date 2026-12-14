//! Inputs of the note-on stage (`physics::note_on`) for one key, built from
//! the instrument and preset. Curves read at the pitch are evaluated
//! linearly with clamped ends.
use crate::Error;
use crate::note::CurveRead;
use crate::note::note_record::{TimbreRecord, pole_data, timbre_record};
use crate::note::reference_note::hammer_tables;
use dsp::design::eq::BandKind;
use dsp::math::db_to_gain;
use library::instrument::{ExtraPlacement, Preamp};
use library::preset::Variation;
use library::{Boundary, Curve, CurveFamily, Instrument, InstrumentKind, Preset};
use physics::coefficients::AmplitudeLimit;
use physics::note_on::{self as no, ExtraGroup, LevelLaw, NoteArray, Record};
use physics::note_record::{self as nr, ExtraPartials};

/// Everything the note-on stage needs for one key besides the mode table.
#[derive(Debug, Clone)]
pub struct KeyNoteOn {
    /// The guitar strings' damping factors: a model vector curve at the
    /// pitch (empty without the curve).
    pub(crate) string_damping: Vec<f32>,
    /// The guitar's string equaliser as (kind, Hz, dB, Q) per band (stored
    /// as four floats a band: Hz, dB, Q, kind).
    pub(crate) string_eq: Vec<(BandKind, f32, f32, f32)>,
    pub record: Record,
    pub note_array: NoteArray,
    pub level: LevelLaw,
    /// Dynamics: a preset offset plus a preset curve at the pitch (dB).
    pub dynamics: f32,
    /// The level change at full soft pedal, dB: (Soft Level / 0.3, in double)
    /// × a model curve at the pitch.
    pub(crate) soft_db: f32,
    /// The level curve: a model curve × min(1, dynamics offset / 50); and the
    /// strike curve: a model curve.
    pub level_curve: (Vec<f32>, Vec<f32>),
    pub(crate) strike_curve: (Vec<f32>, Vec<f32>),
    pub(crate) damping_variation: f32,
    /// Per-key volume (linear).
    pub(crate) volume: f32,
    /// The per-strike frequency perturbation amount: a model curve (0
    /// without it or with the variation flag clear).
    pub strike_variation: f32,
    /// A carried strike's amplitude variation, from a model curve at the
    /// pitch (0 without it; `mode_preparation::vary_carried_amplitudes`).
    pub(crate) carry_variation: f32,
    /// A carried strike's band walk (`mode_preparation::walk_carried_bands`),
    /// `None` when the model stores none of its curves.
    pub(crate) carry_bands: Option<physics::mode_preparation::CarryBands>,
    /// Phase spread: with the variation flag set, 1 when the model's phase
    /// mode is 0, else a model curve at the pitch; 0 otherwise. The frequency
    /// phase spread is a preset value. The start row is the phase mode, with
    /// 0 read as row 40 and 1 as row 0. The per-strike phase variation
    /// (`physics::mode_preparation`) takes all three.
    pub phase_spread: f32,
    pub frequency_phase_spread: f32,
    pub phase_start_row: u32,
    /// The generator's plane count: the number of string groups whose gain
    /// curve is non-zero at the key (3 for the D4 models; 1 on the U4, whose
    /// bass and treble groups split the keyboard at 50/51). *Measured*, not
    /// read from a stored field.
    pub(crate) planes: usize,
    /// The string group each plane feeds (the groups counted above, in
    /// order).
    pub(crate) plane_groups: Vec<usize>,
    /// A model curve at the pitch: modes above it stay in plane 0.
    pub(crate) plane_band: Option<f32>,
    /// The plane delay lines (`physics::plane_delay::Record`), when the model
    /// enables them.
    pub(crate) plane_delay: Option<physics::plane_delay::Record>,
    /// The amplitude limit: deep when the blooming energy exceeds 0.01 or
    /// the model is a spectrum-EQ electric piano. (A further instrument flag
    /// would select another; it was clear everywhere and is taken as such.)
    pub(crate) amplitude_limit: AmplitudeLimit,
    /// Strike pitch glide inputs (`lifecycle::PitchGlide`): two model curves
    /// at the pitch; model kind 0 selects the exponential form.
    pub(crate) glide_a: f32,
    pub(crate) glide_c: f32,
    pub(crate) glide_exponential: bool,
    /// A model curve at the pitch: the factor the glide ends on
    /// (`PitchGlide::released`).
    pub(crate) glide_released: f32,
    /// Onset envelope inputs (`lifecycle::OnsetEnvelope`): the soft and hard
    /// onset curves, components 0 and 1 at the pitch, and the model's square
    /// flag.
    pub(crate) onset_soft: [f32; 2],
    pub(crate) onset_hard: [f32; 2],
    pub(crate) onset_square: bool,
    /// The strike point the comb reshapes to: a preset curve at the pitch ×
    /// a preset scale, through the random modifier (none while it is
    /// inactive) and folded into [0.001, 0.5] ([`strike_point`]).
    pub strike_point: f32,
    /// The strike point before the fold, and its random modifier (active,
    /// mode and range from the preset; on in the Humanized mallet presets).
    /// It is drawn from the engine state at each note-on, after the velocity
    /// dither and before the voice seed.
    pub strike_point_raw: f32,
    pub strike_point_modifier: Option<physics::mode_preparation::RandomModifier>,
    /// The Key Release Noise modifier, drawn twice around 0 when the
    /// key-release player is armed.
    pub(crate) release_modifier: Option<physics::mode_preparation::RandomModifier>,
    /// Attack Envelope plus its key curve; below 0.001 it is 0, then clamped
    /// to [0, 10] seconds.
    pub(crate) attack: f32,
    /// Bounce Envelope plus its key curve, unclamped: the attack of a bounce
    /// re-strike.
    pub(crate) bounce_attack: f32,
    /// The preset's celeste; its factor at a strike follows the pedal there.
    /// The Felt presets set R = 1.
    pub(crate) celeste: physics::lifecycle::Celeste,
    /// The model's celeste equalizer bands, (Hz, dB, Q, kind), and its gains
    /// in dB at this key on the first plane, the second source and the noise.
    pub(crate) celeste_bands: Vec<[f32; 4]>,
    pub(crate) celeste_gains_db: [f32; 3],
    /// A model value x: with a celeste factor C the strike value is divided
    /// by (2/x − 2)·C + 1 before the strike.
    pub(crate) celeste_strike: f32,
    /// The flight time and its celeste scale, from the model
    /// (`physics::note_on::flight`).
    pub(crate) flight: [f32; 2],
    /// On a model of kind 5 the preset's spectrum profile
    /// (`partial_levels::PartialLevels`, dB per harmonic), which the voice
    /// applies as its equaliser after the pickup chain
    /// (`crate::spectrum_eq`) instead of in the timbre; empty on other
    /// models.
    pub(crate) spectrum_db: Vec<f32>,
    /// Column 0 of the mode table: the frequencies the equaliser's bands sit
    /// at, one per row.
    pub(crate) row_frequencies: Vec<f32>,
    /// The pickup chain's inputs when the model's saturation or tine mix is
    /// non-zero, else `None`.
    pub(crate) tine: Option<TinePickup>,
    /// The blooming energy: clamp(preset offset + preset curve at the pitch,
    /// 0, 6). The voice's value is this through its random modifier, clamped
    /// to [0, 6] again.
    pub blooming_energy: f32,
    pub(crate) blooming_energy_modifier: Option<physics::mode_preparation::RandomModifier>,
    /// The blooming inertia (seconds): clamp(preset offset + curve, 0.05,
    /// 30); the voice's value is this through its modifier, clamped again.
    /// Both draws take the voice state before the strike perturbation.
    pub(crate) blooming_inertia: f32,
    pub(crate) blooming_inertia_modifier: Option<physics::mode_preparation::RandomModifier>,
    /// The modifier (beside the Damping Duration preset) through which the
    /// strike's damping time is drawn.
    pub(crate) damping_modifier: Option<physics::mode_preparation::RandomModifier>,
    /// The key's blooming envelope and mode profile (model tables keyed by
    /// MIDI key), when the model has both and the blooming energy is set.
    pub(crate) blooming: Option<physics::blooming::KeyBlooming>,
    /// A model curve at the pitch, (c0, c1) of the blooming fade factor
    /// min(c0 + c1 · input · energy, 0.98).
    pub(crate) bloom_fade: [f32; 2],
    /// The curve over the strike value with knots 0, 0.5, 1 and values from a
    /// model curve at the pitch.
    pub bloom_strike_weights: Option<[f32; 3]>,
}

/// The key's pickup inputs besides the strike: reach, stiffness and
/// saturation from the model, the mix (`tine_mix`), distance and symmetry
/// (`pickup`) and the preamp (`preamp`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TinePickup {
    pub(crate) reach: f32,
    pub(crate) stiffness: f32,
    pub(crate) saturation: f32,
    pub(crate) mix: f32,
    pub(crate) distance: f32,
    pub(crate) symmetry: f32,
    pub(crate) preamp: physics::tine::Preamp,
}

/// The preamp: A and B are its drive and level curves at the pitch (dB),
/// drive = 10^(A/20) (1 at A = 0), level = 10^((B − A)/20) (1 at B = A),
/// knee a third curve.
fn preamp(p: &Preamp, pitch: f32, rate: f32) -> Result<physics::tine::Preamp, Error> {
    let (a, b) = (p.drive_db.clamped(pitch, "preamp drive")?, p.level_db.clamped(pitch, "preamp level")?);
    let db = |x: f32| db_to_gain(x);
    // The shelf's gain (dB) and corner (Hz), designed at 4·fs.
    let (b_coefficients, a_coefficients) = dsp::design::butterworth::high_shelf(
        p.shelf_db.clamped(pitch, "preamp shelf gain")? as f64,
        (p.shelf_hz.clamped(pitch, "preamp shelf corner")? / (rate * 4.0 * 0.5)) as f64,
    );
    let shelf = dsp::signal::biquad::Biquad::new(b_coefficients, a_coefficients);
    Ok(physics::tine::Preamp::new(db(a), db(b - a), p.knee.clamped(pitch, "preamp knee")?, shelf))
}

/// The tine mix: a fixed 11-point curve evaluated at the tine blend.
fn tine_mix(blend: f32) -> f32 {
    const X: [f32; 11] = [0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0];
    const Y: [f32; 11] = [0.0, 0.0, 0.01, 0.06, 0.15, 0.28, 0.46, 0.7, 0.9, 0.97, 1.0];
    Curve { knots: X.to_vec(), values: Y.to_vec() }.at(blend, Boundary::Clamp).unwrap_or(f32::NAN)
}

/// The phase offsets the mode preparation adds to the solved modes: a value
/// (radians, even partial indices), a value (degrees, every mode), a curve ×
/// the pickup symmetry and a curve (degrees, component 1 of odd / even
/// partial indices, clamped to ±3600), and two curves (seconds, the same
/// rows, ±10). They are 0 on every piano.
pub(crate) fn phase_offsets(inst: &Instrument, preset: &Preset, pitch: f32) -> Result<[f32; 6], Error> {
    let p = &inst.modes.phase_offsets;
    let odd_deg = p.odd_degrees.clamped(pitch, "odd partial phase")?;
    let odd_deg = if odd_deg != 0.0 {
        odd_deg * pickup(inst, preset, pitch).map(|p| p.1).or_else(|_| symmetry(preset, pitch))?
    } else {
        0.0
    };
    Ok([
        p.even_radians,
        p.every_degrees,
        odd_deg.clamp(-3600.0, 3600.0),
        p.even_degrees.clamped(pitch, "even partial phase")?.clamp(-3600.0, 3600.0),
        p.odd_delay.clamped(pitch, "odd partial delay")?.clamp(-10.0, 10.0),
        p.even_delay.clamped(pitch, "even partial delay")?.clamp(-10.0, 10.0),
    ])
}

/// The pickup symmetry alone (see `pickup`), for models without the distance
/// curve.
fn symmetry(preset: &Preset, pitch: f32) -> Result<f32, Error> {
    let p = &preset.pickups;
    Ok((p.symmetry_per_key.clamped(pitch, "pickup symmetry")? * p.symmetry).clamp(0.0, 1.0))
}

/// The pickup distance and symmetry: distance = model curve × preset curve ×
/// preset scale, clamped to [0.2, 2]; symmetry = preset curve × preset
/// scale, clamped to [0, 1]; each varied by the Condition c (with its seed)
/// as ((u − 0.5)·c·w + 1)·x with w = 0.1 / 0.2 and u hashed from the seed
/// and the pitch's float bits.
fn pickup(inst: &Instrument, preset: &Preset, pitch: f32) -> Result<(f32, f32), Error> {
    let c = preset.condition.amount;
    let vary = |x: f32, w: f64| -> f32 {
        if c == 0.0 {
            return x;
        }
        let u = dsp::rng::unit(physics::resonance::condition_hash_plain(preset.condition.seed, pitch, 0xb2eb_490a));
        ((((u - 0.5) as f64 * c as f64 * w) + 1.0) * x as f64) as f32
    };
    let p = &preset.pickups;
    let distance = vary(
        inst.pickup.distance.clamped(pitch, "pickup distance")?
            * p.distance_per_key.clamped(pitch, "preset pickup distance")?
            * p.distance,
        0.1,
    )
    .clamp(0.2, 2.0);
    let symmetry = vary(p.symmetry_per_key.clamped(pitch, "pickup symmetry")? * p.symmetry, 0.2).clamp(0.0, 1.0);
    Ok((distance, symmetry))
}

/// A keyed table (a list of {key, curve over partial index}) at the pitch.
fn keyed_row_table(t: &library::KeyedTable, pitch: f32, what: &'static str) -> Result<Vec<f32>, Error> {
    let mut out = Vec::new();
    t.add_at(pitch, &mut out).map_err(|error| Error::Curve { what, error })?;
    Ok(out)
}

/// What the caller already computed for the key.
pub(crate) struct KeyContext<'a> {
    pub(crate) key: u32,
    pub(crate) pitch: f32,
    pub(crate) fundamental: f32,
    /// Feeds the frequency-offset matching of note kind 3 (as
    /// `(1 / tuning_ratio) · f₀`): 1, times the Condition's mistuning.
    pub(crate) tuning_ratio: f32,
    /// Column 0 of the solved mode table.
    pub(crate) row_frequencies: &'a [f32],
    /// The key's partial-index list (model table row).
    pub(crate) indices: &'a [f32],
    /// See `note_record::shaping_gain`.
    pub(crate) shaping_gain: f32,
    /// The preset's per-partial dB (`partial_levels::PartialLevels`).
    pub(crate) preset_db: &'a [f32],
    pub(crate) spectrum_db: &'a [f32],
    /// The lid mix, and the profile (dB) when the preset enables it.
    pub(crate) model_mix: f32,
    pub(crate) profile_db: Option<&'a (Vec<f32>, Vec<f32>)>,
    pub(crate) sample_rate: f32,
    pub(crate) variation: bool,
}

/// A keyed curve list (keys and one curve each), when it holds as many
/// curves as keys, at least one, each with a knot per value.
fn keyed_curves(f: &CurveFamily) -> Option<(Vec<f32>, Vec<Curve>)> {
    let each_has_knots = f.curves.iter().all(|c| !c.knots.is_empty() && c.knots.len() == c.values.len());
    (each_has_knots && !f.pitches.is_empty() && f.pitches.len() == f.curves.len())
        .then(|| (f.pitches.clone(), f.curves.clone()))
}

/// The blooming envelopes and mode profiles at `key`.
fn key_blooming(inst: &Instrument, key: f32) -> Option<physics::blooming::KeyBlooming> {
    use physics::blooming::{KeyBlooming, KeyedCurve};
    let (ek, ec) = keyed_curves(&inst.bloom.envelope)?;
    let (pk, pc) = keyed_curves(&inst.bloom.profile)?;
    Some(KeyBlooming { envelope: KeyedCurve::at(&ek, &ec, key)?, profile: KeyedCurve::at(&pk, &pc, key)? })
}

fn two(v: &[f32], what: &'static str) -> Result<[f32; 2], Error> {
    match v[..] {
        [a, b, ..] => Ok([a, b]),
        _ => Err(Error::TwoComponents(what)),
    }
}

/// A curve's (knots, values).
fn points(c: &Curve) -> (Vec<f32>, Vec<f32>) {
    (c.knots.clone(), c.values.clone())
}

/// Every harmonic 1..=n is matched to its nearest row partial position
/// ([`physics::harp_description::nearest_slots`]); the result is the matched rows in ascending
/// order.
pub(crate) fn harmonic_rows(positions: &[f32], n: usize) -> Vec<u32> {
    let mut order: Vec<usize> = (0..positions.len()).collect();
    order.sort_by(|&a, &b| positions[a].total_cmp(&positions[b]));
    let harmonics: Vec<f32> = (1..=n).map(|k| k as f32).collect();
    physics::harp_description::nearest_slots(&harmonics, positions, &order)
}

/// The Guitar Body curve: (0, 0), (0.5, −9), (1, −40) dB, linear.
fn guitar_body_db(x: f32) -> f32 {
    Curve { knots: vec![0.0, 0.5, 1.0], values: vec![0.0, -9.0, -40.0] }.at(x, Boundary::Clamp).unwrap_or(f32::NAN)
}

fn extra_group(
    inst: &Instrument,
    ctx: &KeyContext<'_>,
    positions: Vec<f32>,
    level_a: Vec<f32>,
    level_b: Vec<f32>,
    damping: Vec<f32>,
    rows: usize,
) -> Result<ExtraGroup, Error> {
    let mut e = ExtraPartials::new(positions, level_a, level_b).ok_or("extra-partial lists differ in length")?;
    let spectrum = points(&inst.modes.spectrum);
    let model_db = |ln_f: f32| library::interpolate(&spectrum.0, &spectrum.1, ln_f, library::Boundary::Clamp);
    let profile =
        ctx.profile_db.map(|(k, v)| move |ln_f: f32| library::interpolate(k, v, ln_f, library::Boundary::Clamp));
    let profile_ref = profile.as_ref().map(|f| f as &dyn Fn(f32) -> f32);
    e.add_spectral_terms(ctx.fundamental, &model_db, profile_ref, ctx.model_mix);
    // The preset's per-partial dB interpolated over the row frequencies,
    // minus 20 log10(shaping gain) dB, on both level lists. On a model of
    // kind 5 the preset list is empty, so only the offset remains there.
    if let Some(terms) =
        nr::extra_partial_spectrum_terms(&e.positions, &ctx.row_frequencies[..rows], ctx.preset_db, ctx.shaping_gain)
    {
        for levels in [&mut e.level_a, &mut e.level_b] {
            for (v, t) in levels.iter_mut().zip(&terms) {
                *v += t;
            }
        }
    }
    e.finish();
    let n = e.positions.len();
    let mut damping = damping;
    damping.resize(n.max(damping.len()), 0.0);
    damping.truncate(n);
    Ok(ExtraGroup { positions: e.positions, level_a: e.level_a, level_b: e.level_b, damping })
}

/// The note-on stage's inputs for one key: the timbre record, the note array
/// and the level law, then the per-key values read from the model and preset.
pub(crate) fn key_note_on(inst: &Instrument, preset: &Preset, ctx: &KeyContext<'_>) -> Result<KeyNoteOn, Error> {
    let pitch = ctx.pitch;
    // A per-key curve at the pitch, 0 where it can't be read.
    let at_or_zero = |c: &Curve| c.at(pitch, Boundary::Clamp).unwrap_or(0.0);
    let record = key_record(inst, preset, ctx)?;
    let note_array = key_note_array(inst, preset, ctx)?;
    let volume = key_volume(inst, preset, pitch)?;
    let scale = inst.level.scale;
    let level = LevelLaw {
        scale,
        exponent: 1.0 / (scale.log10() * 20.0),
        shape: preset.output.level_mode,
        percussion_db: inst.level.percussion_db,
    };
    let strike_variation = if ctx.variation {
        inst.strings.strike_variation.clamped(pitch, "strike variation").unwrap_or(0.0)
    } else {
        0.0
    };
    let carry_variation = inst.carry.variation.clamped(pitch, "carry variation").unwrap_or(0.0);
    let carry_bands = carry_bands(inst, pitch);
    let phase_mode = inst.strings.phase_mode;
    let phase_spread = match (ctx.variation, phase_mode) {
        (false, _) => 0.0,
        (true, 0) => 1.0,
        (true, _) => inst.strings.phase_spread.clamped(pitch, "phase spread")?,
    };
    let plane_groups = active_plane_groups(inst, ctx.key);
    let blooming_energy = (preset.bloom.energy + at_or_zero(&preset.bloom.energy_per_key)).clamp(0.0, 6.0);
    // A random modifier, off unless the variation flag is set.
    let varied = |v: &Variation| if ctx.variation { variation(v) } else { None };
    let bloom_strike_weights = {
        let v = inst.bloom.strike_weights.row(pitch, "bloom strike weights")?;
        (v.len() == 3).then(|| [v[0], v[1], v[2]])
    };
    let celeste = crate::note::celeste(preset);
    let c = &inst.celeste;
    Ok(KeyNoteOn {
        string_damping: inst.guitar.string_damping.row(pitch, "string damping")?,
        string_eq: inst
            .guitar
            .string_equalizer
            .iter()
            .map(|b| (BandKind::from_stored(b.kind), b.frequency, b.gain_db, b.q))
            .collect(),
        spectrum_db: ctx.spectrum_db.to_vec(),
        row_frequencies: ctx.row_frequencies.to_vec(),
        celeste,
        celeste_bands: c.equalizer.iter().map(|b| [b.frequency, b.gain_db, b.q, b.kind]).collect(),
        celeste_gains_db: [&c.plane_db, &c.second_source_db, &c.noise_db]
            .map(|g| g.clamped(pitch, "celeste gain").unwrap_or(0.0)),
        celeste_strike: c.strike,
        flight: [inst.strike.flight_time, c.flight_scale],
        tine: tine_pickup(inst, preset, ctx, note_array.tine_blend)?,
        record,
        note_array,
        level,
        dynamics: preset.dynamics.range_db + preset.dynamics.range_db_per_key.clamped(pitch, "dynamics")?,
        // The copy is scaled by min(1, dynamics offset / 50).
        level_curve: {
            let (knots, values) = points(&inst.level.strike_level);
            let scale = (preset.dynamics.range_db / 50.0).min(1.0);
            (knots, values.into_iter().map(|v| v * scale).collect())
        },
        strike_curve: points(&inst.level.strike_response),
        damping_variation: inst.strike.damping_variation,
        soft_db: ((preset.pedals.soft_level as f64 / 0.3)
            * inst.level.soft_pedal_db.clamped(pitch, "soft pedal dB")? as f64) as f32,
        volume,
        strike_variation,
        carry_variation,
        carry_bands,
        phase_spread,
        frequency_phase_spread: preset.tuning.smear,
        phase_start_row: match phase_mode {
            0 => 40,
            1 => 0,
            v => v,
        },
        planes: plane_groups.len(),
        plane_groups,
        plane_band: inst.planes.band.clamped(pitch, "plane band").ok(),
        plane_delay: plane_delay_record(inst, pitch)?,
        amplitude_limit: if blooming_energy > 0.01 || inst.kind == InstrumentKind::SpectrumEqElectricPiano {
            AmplitudeLimit::Deep
        } else {
            AmplitudeLimit::Standard
        },
        blooming_energy,
        blooming_energy_modifier: varied(&preset.bloom.energy_variation),
        blooming_inertia: physics::resonance::blooming_inertia(
            preset.bloom.inertia,
            at_or_zero(&preset.bloom.inertia_per_key),
        ),
        blooming_inertia_modifier: varied(&preset.bloom.inertia_variation),
        damping_modifier: varied(&preset.dampers.damping_variation),
        // A strike can draw an energy above zero where the preset's own is zero.
        blooming: if blooming_energy > 0.0 || varied(&preset.bloom.energy_variation).is_some() {
            key_blooming(inst, ctx.key as f32)
        } else {
            None
        },
        bloom_fade: match inst.bloom.fade.row(pitch, "bloom fade")?.as_slice() {
            [a, b, ..] => [*a, *b],
            _ => [0.0, 0.0],
        },
        bloom_strike_weights,
        glide_a: inst.strike.glide_a.clamped(pitch, "glide A")?,
        glide_c: inst.strike.glide_c.clamped(pitch, "glide C")?,
        glide_exponential: inst.kind == InstrumentKind::Strings,
        glide_released: inst.strike.glide_released.clamped(pitch, "glide released")?,
        onset_soft: two(&inst.strike.onset_soft.row(pitch, "onset soft")?, "onset soft")?,
        onset_hard: two(&inst.strike.onset_hard.row(pitch, "onset hard")?, "onset hard")?,
        onset_square: inst.strike.onset_square,
        strike_point: strike_point(
            preset.hammer.strike_point * preset.hammer.strike_point_per_key.clamped(pitch, "strike point")?,
        ),
        strike_point_raw: preset.hammer.strike_point
            * preset.hammer.strike_point_per_key.clamped(pitch, "strike point")?,
        attack: {
            let a = preset.dynamics.attack + at_or_zero(&preset.dynamics.attack_per_key);
            (if a < 0.001 { 0.0 } else { a }).clamp(0.0, 10.0)
        },
        bounce_attack: preset.bounce.envelope + at_or_zero(&preset.bounce.envelope_per_key),
        release_modifier: varied(&preset.noises.key_release_noise_variation),
        strike_point_modifier: varied(&preset.hammer.strike_point_variation),
    })
}

/// The timbre generator's record for this key.
fn key_record(inst: &Instrument, preset: &Preset, ctx: &KeyContext<'_>) -> Result<Record, Error> {
    let pitch = ctx.pitch;
    let rows = ctx.row_frequencies.len();
    let tr = timbre_record(inst, preset, ctx.key)?;
    let positions = nr::partial_positions(ctx.indices, rows).map_err(Error::NoteRecord)?;
    let row_levels = |vals: &[f32]| {
        nr::row_levels(&tr.row_level_knots, vals, ctx.row_frequencies)
            .map_err(|source| Error::RowLevels { stage: "row levels", source })
    };
    let (extra, extra2) = extra_groups(inst, preset, ctx, &tr, rows)?;
    let offsets = inst.strike.reference_offsets.row(pitch, "reference offsets")?;
    let reference_offsets: [f32; 3] =
        offsets.as_slice().try_into().map_err(|_| Error::Components { what: "reference offsets", count: "three" })?;
    let phantom = &inst.phantom;
    // ⌈(band / f₀)·½⌉ harmonics.
    let n_harm = ((phantom.band / ctx.fundamental) * 0.5).ceil().max(0.0) as usize;
    let harmonic_rows = harmonic_rows(&positions, n_harm);
    let phantom_velocity_db = phantom.velocity_db.clamped(pitch, "phantom velocity dB")?;
    let strings = &preset.strings;
    let phantom_gain = (strings.quadratic_effect_per_key.clamped(pitch, "quadratic effect")?
        * strings.quadratic_effect)
        .max(0.0)
        .min(20.0);
    let row_levels_neg = row_levels(&tr.row_level_a)?;
    // Pinch levels over the record's rows.
    let pinch_db = physics::note_on::pinch_rows(
        physics::note_on::pinch_point(
            preset.guitar.pinch_harmonic_point,
            preset.guitar.pinch_harmonic_point_per_key.clamped(pitch, "pinch harmonic point")?,
        ),
        inst.pinch.width.clamped(pitch, "pinch width")?,
        inst.pinch.level.clamped(pitch, "pinch level")?,
        row_levels_neg.len(),
    );
    Ok(Record {
        key: ctx.key,
        pitch,
        fundamental: ctx.fundamental,
        tuning_ratio: ctx.tuning_ratio,
        comb_reference: tr.reference_position,
        comb_scale: tr.position_scale,
        comb_level: tr.level,
        slope: tr.slope,
        carry_level: inst.carry.level.clamped(pitch, "carry level")?,
        reference_offsets,
        coupling_a: tr.coupling_a,
        coupling_b: tr.coupling_b,
        string_length: tr.string_length,
        spread: inst.strike.spread.clamped(pitch, "strike spread")?,
        row_levels_neg,
        row_levels_pos: row_levels(&tr.row_level_b)?,
        extra,
        extra2,
        extra_offset_scale: tr.extra_offset_scale,
        second_extra_offset_scale: tr.second_extra_offset_scale?,
        blend_low: tr.blend_low,
        blend_high: tr.blend_high,
        positions,
        harmonic_rows,
        soft_pedal_row_db: tr.soft_pedal_row_db,
        strike_row_db: tr.strike_row_db,
        bloom_row_db: keyed_row_table(&inst.bloom.row_db, pitch, "bloom row dB")?,
        celeste_row_db: keyed_row_table(&inst.celeste.row_db, pitch, "celeste row dB")?,
        legato_db: [&inst.guitar.hammer_on, &inst.guitar.pull_off]
            .map(|n| keyed_row_table(&n.row_db, pitch, "legato row dB").unwrap_or_default()),
        legato_hardness: [&inst.guitar.hammer_on, &inst.guitar.pull_off]
            .map(|n| n.hardness.clamped(pitch, "legato hardness").unwrap_or(1.0)),
        legato_gain: {
            let g = |c: &Curve| c.clamped(pitch, "legato gain").map_or(1.0, db_to_gain);
            [&inst.guitar.hammer_on, &inst.guitar.pull_off].map(|n| (g(&n.plane_db), g(&n.second_source_db)))
        },
        log_gain: tr.log_gain,
        row_floor_nepers: tr.row_floor_nepers?,
        duplex_level: tr.duplex_level?,
        hammer_tine_noise_nepers: tr.hammer_tine_noise_nepers,
        hammer: hammer_tables(inst, preset, pitch)?,
        phantom_level: pole_data(&phantom.level, "phantom level")?.curve_at(pitch),
        phantom_damping: pole_data(&phantom.damping, "phantom damping")?.curve_at(pitch),
        phantom_gain,
        phantom_velocity_db,
        pinch_db,
    })
}

/// The two extra-partial groups.
fn extra_groups(
    inst: &Instrument,
    preset: &Preset,
    ctx: &KeyContext<'_>,
    tr: &TimbreRecord,
    rows: usize,
) -> Result<(ExtraGroup, ExtraGroup), Error> {
    let pitch = ctx.pitch;
    // On a classical guitar the Guitar Body preset adds the curve
    // [0, 0.5, 1] → [0, −9, −40] dB to both extra-partial level lists, the
    // body resonances (Electrified, Guitar Body 1: the 94–223 Hz body peaks
    // 12–24 dB down).
    let body_db = match inst.kind {
        InstrumentKind::Guitar => guitar_body_db(preset.guitar.body),
        _ => 0.0,
    };
    let shift = |v: &[f32]| v.iter().map(|x| x + body_db).collect::<Vec<f32>>();
    // With the string-length-scaled note kind the first group's positions are
    // multiplied by 1 / (string length / model divisor) before the level
    // lists are built from them.
    let mut extra_positions = tr.extra.positions.clone();
    if inst.extra_partials.placement == ExtraPlacement::ScaledByStringLength && !extra_positions.is_empty() {
        let r = 1.0 / (tr.string_length / inst.strings.reference_length);
        for p in &mut extra_positions {
            *p *= r;
        }
    }
    let extra = extra_group(
        inst,
        ctx,
        extra_positions,
        shift(&tr.extra.level_a),
        shift(&tr.extra.level_b),
        tr.extra_damping.clone(),
        rows,
    )?;
    // The second group exists only within the knot range of its position
    // curve (± 1e-5).
    let second = &inst.extra_partials.second;
    let k = &second.positions.knots;
    let extra2 = if !k.is_empty() && k[0] - 1e-5 <= pitch && pitch <= k[k.len() - 1] + 1e-5 {
        let damping = second.damping.row(pitch, "second extra damping")?;
        extra_group(
            inst,
            ctx,
            second.positions.row(pitch, "second extra positions")?,
            second.level_a.row(pitch, "second extra levels A")?,
            second.level_b.row(pitch, "second extra levels B")?,
            damping,
            rows,
        )?
    } else {
        ExtraGroup::default()
    };
    Ok((extra, extra2))
}

/// The note array: the values the timbre generator reads besides the record.
fn key_note_array(inst: &Instrument, preset: &Preset, ctx: &KeyContext<'_>) -> Result<NoteArray, Error> {
    let kind = inst.extra_partials.placement;
    let (extra, phantom) = (&inst.extra_partials, &inst.phantom);
    Ok(NoteArray {
        band: (ctx.sample_rate * 0.5).min(inst.modes.band_limit),
        energy: inst.modes.energy_scale,
        soft_mix: 1.0 - preset.pedals.soft_level * 0.8,
        strike_mix: inst.strike.mix,
        comb_weights: inst.hammer.comb_weights.clone(),
        phase_flip: inst.kind.is_guitar(),
        kind,
        extra_scale_by_length: if kind == ExtraPlacement::ScaledByStringLength {
            Some(pole_data(&extra.scale_by_length, "extra scale by length")?)
        } else {
            None
        },
        reference_string_length: inst.strings.reference_length,
        extra_offsets: extra.first.offsets.clone(),
        second_extra_offsets: extra.second.offsets.clone(),
        tine_blend: inst.pickup.tine_blend,
        spread_modifier: variation(&preset.tuning.unison_spread_variation),
        celeste_db: inst.celeste.level_db,
        phantom_band: phantom.band,
        phantom_mix: phantom.mix,
        phantom_morph: phantom.morph,
        phantom_count: phantom.count,
        phantom_start: phantom.start,
        // It holds 5 for the Clavinet and 2 for the MKII.
        phantom_quadratic: phantom.quadratic,
    })
}

/// A variation as a random modifier, when it is on.
pub(crate) fn variation(v: &Variation) -> Option<physics::mode_preparation::RandomModifier> {
    v.on.then_some(physics::mode_preparation::RandomModifier { mode: v.kind, lo: v.low, hi: v.high })
}

/// The key's volume: 10^(V/20), V the model curve plus the preset curve in dB,
/// clamped to [−96, 20]. Not ported: further instrument layers add their own
/// preset term (one layer here), and the demo mutes keys 42, 44 and 46 (1e-4).
fn key_volume(inst: &Instrument, preset: &Preset, pitch: f32) -> Result<f32, Error> {
    let vol_db = (inst.level.volume_db.clamped(pitch, "volume")?
        + preset.output.volume_per_key_db.clamped(pitch, "volume per key")?)
    .max(-96.0)
    .min(20.0);
    Ok(db_to_gain(vol_db))
}

/// The carry-over's bands, when their three curves can be read at the
/// pitch.
fn carry_bands(inst: &Instrument, pitch: f32) -> Option<physics::mode_preparation::CarryBands> {
    let c = &inst.carry;
    match (
        c.band_step.clamped(pitch, "carry band step"),
        c.band_upper.clamped(pitch, "carry band upper"),
        c.band_lower.clamped(pitch, "carry band lower"),
    ) {
        (Ok(step), Ok(upper), Ok(lower)) => Some(physics::mode_preparation::CarryBands {
            step,
            upper,
            lower,
            curve: pole_data(&c.band_family, "carry band family").map(|p| p.curve_at(pitch)).unwrap_or_default(),
            mix: c.band_mix,
        }),
        _ => None,
    }
}

/// The string groups sounding at this key (gain nonzero, 1 where the gain
/// can't be read); the first when none does.
fn active_plane_groups(inst: &Instrument, key: u32) -> Vec<usize> {
    let groups = &inst.soundboard.string_groups;
    let gain = |g: &library::instrument::StringGroup| g.gain.at(key as f32, Boundary::Clamp).unwrap_or(1.0);
    let active: Vec<usize> = groups.iter().enumerate().filter(|(_, g)| gain(g) != 0.0).map(|(i, _)| i).collect();
    if active.is_empty() && !groups.is_empty() { vec![0] } else { active }
}

/// The tine's pickup, on a model with a tine blend or saturation.
fn tine_pickup(
    inst: &Instrument,
    preset: &Preset,
    ctx: &KeyContext<'_>,
    tine_blend: f32,
) -> Result<Option<TinePickup>, Error> {
    let p = &inst.pickup;
    if tine_blend == 0.0 && p.tine_saturation == 0.0 {
        return Ok(None);
    }
    let (distance, symmetry) = pickup(inst, preset, ctx.pitch)?;
    Ok(Some(TinePickup {
        reach: p.tine_reach,
        stiffness: p.tine_stiffness,
        saturation: p.tine_saturation,
        mix: tine_mix(tine_blend),
        distance,
        symmetry,
        preamp: preamp(&p.preamp, ctx.pitch, ctx.sample_rate)?,
    }))
}

/// The plane delay's record, when the instrument has the delay lines.
fn plane_delay_record(inst: &Instrument, pitch: f32) -> Result<Option<physics::plane_delay::Record>, Error> {
    let Some(d) = &inst.planes.delay else { return Ok(None) };
    let db = d.gains_db.row(pitch, "plane delay dB")?;
    Ok(Some(physics::plane_delay::Record {
        ramp_seconds: d.ramp_seconds.clamped(pitch, "plane delay ramp")?,
        delay_seconds: d.seconds.clamped(pitch, "plane delay")?,
        mode_hz: d.mode_hz.clamped(pitch, "plane delay mode")?,
        db: [*db.first().ok_or("plane delay dB empty")?, *db.get(1).ok_or("plane delay dB needs two components")?],
    }))
}

/// The strike-point fold: strike points past the middle mirror to `1 − x`,
/// then the value is clamped to [0.001, 0.5].
pub(crate) fn strike_point(x: f32) -> f32 {
    let mut x = x;
    if 0.5 < x {
        x = (1.0 - x).max(0.001).min(0.5);
    }
    x.max(0.001).min(0.5)
}

/// The per-strike voice inputs for strike value `v` and soft pedal `soft`:
/// (level gain, damping scale, strike-curve value). The damping scale is
/// taken from the gain, then the gain is scaled by 10^(soft·soft_db/20)
/// when that product is nonzero.
pub(crate) fn strike_inputs(k: &KeyNoteOn, v: f32, soft: f32) -> (f32, f32, f32) {
    let curve = library::interpolate(&k.level_curve.0, &k.level_curve.1, v * 1.007_874, library::Boundary::Clamp);
    let mut gain = no::level_gain(&k.level, k.dynamics, curve, v);
    let damping = no::damping_scale(gain, k.damping_variation);
    if soft != 0.0 && k.soft_db != 0.0 {
        let x = soft * k.soft_db;
        if x != 0.0 {
            gain *= db_to_gain(x);
        }
    }
    let p5 = library::interpolate(&k.strike_curve.0, &k.strike_curve.1, v, library::Boundary::Clamp);
    (gain, damping, p5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harmonics_map_to_their_rows_in_order() {
        // Rows hold partials 1..6; harmonics 1..4 take rows 0..3.
        assert_eq!(harmonic_rows(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0], 4), vec![0, 1, 2, 3]);
        // The scan stops once it has reached the last row.
        assert_eq!(harmonic_rows(&[1.0, 2.0, 3.0], 10), vec![0, 1, 2]);
    }
}
