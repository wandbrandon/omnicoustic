//! The note-on stages: the timbre and phantom stages, mode selection,
//! phase variation and the bank's initial state.
use super::*;
use physics::coefficients::AmplitudeLimit;

/// One strike's inputs.
#[derive(Debug, Default)]
pub struct Strike<'a> {
    /// The note-on response input: velocity / 128 plus the dither.
    pub input: f32,
    /// The engine draw that seeds the voice's perturbation state.
    pub seed: u32,
    /// A drawn strike point; `None`: the preset's (`KeyNoteOn::strike_point`).
    pub point: Option<f32>,
    /// The instrument's phase-coherence ring (`physics::coherence`) with the
    /// strike's offset in its block.
    pub coherence: Option<physics::coherence::Timing<'a>>,
    /// The carry-over of a recent voice on the same string.
    pub carry: no::Carry,
    /// The guitar string's damping factor and articulation (1 and plucked
    /// elsewhere).
    pub string: no::StringPlacement,
    /// The pedals at the strike (the soft pedal 0 at rest).
    pub pedals: no::StrikePedals,
}

impl Strike<'_> {
    /// Velocity layer `velocity` (1..=127) without the event dispatcher's
    /// dither: response input velocity / 128 (the event value) and a per-key,
    /// per-velocity seed, so renders stay deterministic.
    pub fn layer(pk: &PreparedKey, velocity: u8) -> Self {
        Strike {
            input: velocity as f32 / 128.0,
            seed: pk.note_on.record.key.wrapping_mul(0x9e37_79b9) ^ velocity as u32,
            ..Default::default()
        }
    }
}

/// A strike's voice together with the merged mode table it emits, as (frequency, damping, amplitude,
/// phase) per mode, row-major `rows x components`.
#[derive(Debug)]
pub struct VoiceStage {
    pub modes: Vec<[f32; 4]>,
    pub components: usize,
    pub rows: usize,
    /// Primary rows before the extra partials.
    pub base_rows: usize,
    /// The extra-partial rows in `modes`, up to the phantoms.
    pub(crate) extra: std::ops::Range<usize>,
    /// The table's reference row.
    pub(crate) reference_row: usize,
    /// Indices into `modes` the generator keeps, by plane; the voice's
    /// modes are these in order.
    pub selected: Vec<Vec<usize>>,
    pub voice: PreparedVoice,
    /// The voice RNG after the phase variation: the state the percussion
    /// setup draws from next.
    pub rng_after_phases: dsp::rng::Xorshift128,
    /// The level gain and the timbre outputs the percussion setup reads.
    pub level_gain: f32,
    /// The percussion players' velocity gain.
    pub(crate) percussion_gain: f32,
    pub p5: f32,
    pub timbre: no::TimbreOut,
}

impl PreparedKey {
    /// The voice of one strike: per-strike perturbation, the timbre stage,
    /// phantoms and normalisation, the array merge, then the coefficients
    /// at the voice gain (volume × level gain) and the strike glide's
    /// first-block frequency factor ([`Provisional::pitch_factor`] in its
    /// place when set).
    ///
    /// # Errors
    ///
    /// Anything [`PreparedKey::note_on_stage`] rejects, or a stage of the voice (array merge,
    /// phase variation, mode selection, glide, coefficients) that fails.
    pub fn voice_stage(&self, strike: Strike<'_>) -> Result<VoiceStage, Error> {
        let pk = self;
        let (sample_rate, provisional) = (pk.sample_rate, &pk.provisional);
        let k = &pk.note_on;
        let s = pk.note_on_stage(&strike, None)?;
        let reference_damping = {
            let (r, c) = (s.voice.reference_row, s.after_phantoms.components);
            let row = &s.after_phantoms.damping[r * c..(r + 1) * c];
            row.iter().fold(f32::INFINITY, |m, d| if *d < m { *d } else { m }).max(1.0)
        };
        let mut merged = from_table(&s.after_phantoms);
        let primary_rows = merged.rows;
        let secondary = s.secondary.as_ref().map(|(_, t)| from_table(t));
        merge_arrays(&mut merged, s.base_rows, secondary, pk.levels.as_deref(), pk.second_level, pk.merge_switch)?;
        let pickup = k.tine.map(|t| {
            use physics::tine;
            let fs = sample_rate as f32;
            tine::Pickup {
                saturation: (t.saturation != 0.0).then(|| tine::Saturation {
                    amount: t.saturation * ((t.reach * k.record.fundamental.sqrt()) / fs),
                    divisor: t.distance * t.distance,
                    sum: 0.0,
                }),
                contact: if k.note_array.tine_blend != 0.0 {
                    tine_contact(&mut merged, k, t, &s, k.volume * s.gain, fs)
                } else {
                    None
                },
                preamp: Some(t.preamp),
            }
        });
        let rng_after_phases = vary_phases(&mut merged, k, s.random)?;
        let (flight, lift) = no::flight(k.flight[0], k.flight[1], s.flight_strike, s.voice.celeste, sample_rate as f32);
        // Strike value above 0.01: the strike joins the instrument's coherence
        // ring and starts its shared partials in step, late by the register delay
        // and the flight time.
        if let Some(physics::coherence::Timing { ring, offset, register }) = strike.coherence
            && 0.01 < s.strike
        {
            let offset = offset + register.map_or(0, |r| r.samples(s.strike, sample_rate)) + flight;
            let freq: Vec<f32> = merged.modes.iter().map(|m| m.frequency).collect();
            let amp: Vec<f32> = merged.modes.iter().map(|m| m.amplitude).collect();
            let mut phase: Vec<f32> = merged.modes.iter().map(|m| m.phase).collect();
            ring.strike(
                k.record.key as i32,
                offset,
                &freq,
                &amp,
                &mut phase,
                merged.components,
                merged.rows,
                primary_rows,
            );
            for (m, p) in merged.modes.iter_mut().zip(phase) {
                m.phase = p;
            }
        }
        let planes = select(&merged, s.base_rows, k, s.limit, sample_rate as f32)?;
        let selected: Vec<Mode> = planes.iter().flatten().map(|&i| merged.modes[i]).collect();
        // The merged table's reference-row damping, component 0.
        let glide_damping = merged.modes[s.voice.reference_row * merged.components].damping;
        let glide_reference_hz = merged.modes[s.voice.reference_row * merged.components].frequency;
        let law = lifecycle::PitchGlide::at_strike(
            k.glide_a,
            k.glide_c,
            s.strike,
            s.gain,
            glide_damping,
            k.glide_exponential,
            k.glide_released,
        );
        let per_sample = (1.0 / sample_rate as f64) as f32;
        let pitch_factor = provisional.pitch_factor.unwrap_or_else(|| law.factor(0, per_sample).unwrap_or(1.0));
        let gain = k.volume * s.gain;
        let bank = emit(&selected, gain, sample_rate, provisional, pitch_factor, pk.excitation_mode);
        // From the strike's table (primary rows), the string positions and the
        // strike value.
        let plane_delay = k.plane_delay.as_ref().and_then(|r| {
            let t = &s.after_phantoms;
            physics::plane_delay::Setup::new(
                r,
                &t.frequency,
                t.components,
                s.base_rows,
                &k.record.positions,
                s.voice.strike,
                sample_rate as f32,
            )
        });
        let mode_hz: Vec<f32> = selected.iter().map(|m| m.frequency).collect();
        let reference_hz = glide_reference_hz;
        // physics::blooming: the envelope over this strike's inertia and the
        // per-mode profile scaled by the blooming gain over the inertia.
        let blooming = match &k.blooming {
            Some(b) if s.voice.bloom_gain != 0.0 => {
                let scale = s.voice.bloom_gain / s.inertia;
                let profile = physics::blooming::profile(&b.profile, scale, &mode_hz, reference_hz);
                // Fade = min(c0 + c1·strike·energy, 0.98), fused; the strike is the
                // value after the velocity curve, not the raw input.
                let [c0, c1] = k.bloom_fade;
                let fade = (c1 * s.voice.strike).mul_add(s.energy, c0).min(0.98);
                let envelope =
                    physics::blooming::Envelope::new(b.envelope.clone(), s.inertia, sample_rate as f32, &profile, fade);
                Some((envelope, std::sync::Arc::new(profile)))
            }
            _ => None,
        };
        // Onset periods: the hard and soft onset curves blended by the glissando
        // pedal (softer onsets towards the soft curve), components 0 and 1 mixed
        // by the strike value, times the internal key over 21. f₀ is the mean
        // frequency of the merged table's reference row.
        let blend = s.glissando;
        let soft = (k.onset_hard[0] - k.onset_soft[0]) * blend + k.onset_soft[0];
        let hard = (k.onset_hard[1] - k.onset_soft[1]) * blend + k.onset_soft[1];
        let periods = ((soft * (1.0 - s.strike) + hard * s.strike) * pk.internal_key() as f32) / 21.0;
        let row =
            &merged.modes[s.voice.reference_row * merged.components..(s.voice.reference_row + 1) * merged.components];
        let f0 = row.iter().fold(0f32, |a, m| a + m.frequency) / merged.components as f32;
        // Without a glide an inert law (a = 0) stays, with the modes'
        // frequencies and decays, for a vibrato's pitch; it keeps the model's
        // form and the factor the damper ends on.
        let law = match law.term(0, per_sample) {
            Some(_) => law,
            None => lifecycle::PitchGlide {
                a: 0.,
                b: 0.,
                c: 0.,
                damping: 0.,
                exponential: law.exponential,
                released: law.released,
            },
        };
        let voice = PreparedVoice {
            feedback: bank.feedback,
            excitation: bank.excitation,
            old: bank.old,
            current: bank.current,
            layout_shift: 0,
            excitation_mode: pk.excitation_mode,
            floor: s.limit.limits().0,
            reference_damping,
            gain,
            strike: s.strike,
            planes: planes.iter().map(Vec::len).collect(),
            plane_groups: k.plane_groups.clone(),
            pickup,
            quadratic: (s.phantom.quadratic_plane, s.phantom.quadratic_send),
            glide: Some(VoiceGlide {
                law,
                factor: pitch_factor,
                scale: provisional.damping_scale,
                modes: bank.tuning,
                start: bank.start,
            }),
            onset: Some(lifecycle::OnsetEnvelope::new(periods, f0, sample_rate as f32, k.onset_square)),
            plane_delay,
            flight,
            lift,
            mode_hz,
            mode_index: planes.iter().flatten().map(|&i| i as u32).collect(),
            base_rows: s.base_rows as u32,
            reference_hz,
            blooming,
            release_offsets: s.release_offsets,
            bands: s.bands,
        };
        Ok(VoiceStage {
            modes: merged.modes.iter().map(|m| [m.frequency, m.damping, m.amplitude, m.phase]).collect(),
            components: merged.components,
            rows: merged.rows,
            base_rows: s.base_rows,
            extra: s.base_rows..s.after_timbre.rows.max(s.base_rows),
            reference_row: s.voice.reference_row,
            selected: planes,
            voice,
            rng_after_phases,
            level_gain: s.gain,
            percussion_gain: no::percussion_gain(&k.level, s.strike),
            p5: s.p5,
            timbre: s.timbre,
        })
    }
}

/// The note-on scalars and the primary table after the timbre generator and
/// after phantoms / normalisation ([`PreparedKey::note_on_stage`]).
#[derive(Debug)]
pub struct NoteOnStage {
    pub strike: f32,
    /// The strike value before the pedals ([`no::StrikePedals`]): the
    /// flight time's.
    pub(crate) flight_strike: f32,
    /// The glissando pedal at the strike ([`no::StrikeExtras::glissando`]),
    /// which also blends the onset curves.
    pub(crate) glissando: f32,
    pub gain: f32,
    pub damping_scale: f32,
    pub p5: f32,
    pub voice: no::Voice,
    pub entry: ModeTable,
    pub after_timbre: ModeTable,
    pub after_phantoms: ModeTable,
    /// Rows of the primary table before the extra partials.
    pub(crate) base_rows: usize,
    /// The second array entering and leaving `timbre_pol`.
    pub secondary: Option<(ModeTable, ModeTable)>,
    /// The voice state after the strike perturbation.
    pub(crate) random: dsp::rng::Xorshift128,
    /// The timbre generator's outputs.
    pub(crate) timbre: no::TimbreOut,
    /// The phantom stage's row count and quadratic terms.
    pub(crate) phantom: no::PhantomOut,
    /// The mode selection's amplitude limit: deep with a drawn blooming
    /// energy above 0.01 (or a spectrum-EQ electric piano), else standard.
    pub(crate) limit: AmplitudeLimit,
    /// The drawn blooming inertia (seconds) and blooming energy.
    pub(crate) inertia: f32,
    pub(crate) energy: f32,
    /// See [`PreparedVoice::release_offsets`].
    pub(crate) release_offsets: (f32, f32),
    /// See [`PreparedVoice::bands`].
    pub(crate) bands: no::BandFactors,
}

impl PreparedKey {
    /// The note-on stage of one strike; `entry` replaces the (randomly
    /// perturbed) table entering the timbre generator.
    ///
    /// # Errors
    ///
    /// A strike perturbation, timbre stage ([`Error::NoteOn`]) or later note-on stage that fails.
    pub fn note_on_stage(&self, strike: &Strike<'_>, entry: Option<ModeTable>) -> Result<NoteOnStage, Error> {
        let pk = self;
        let Strike { input, point: strike_point, carry, string, pedals, .. } = *strike;
        let seed = lcg_seed(strike.seed);
        let k = &pk.note_on;
        // The flight time keeps the strike value from before the pedals.
        let (flight_strike, v) = pk.strike_value(input, pedals);
        let soft = pedals.soft;
        let (gain, damping_scale, p5) = strike_inputs(k, v, soft);
        // The blooming energy and inertia through their modifiers, from the voice
        // state before the perturbation (the inertia only advances the state
        // here). The draw order must not change.
        let mut random = seed;
        // The key-release player's arming, before the strike: two draws of the
        // Key Release Noise modifier around 0 dB.
        let release_offsets = match k.release_modifier {
            Some(m) => {
                let db = mode_preparation::random_range(0.0, Some(m), &mut random).clamp(-96.0, 32.0);
                (db, if db != 0.0 { mode_preparation::random_range(0.0, Some(m), &mut random) / 40.0 } else { 0.0 })
            }
            None => (0.0, 0.0),
        };
        let energy = match k.blooming_energy_modifier {
            Some(m) => mode_preparation::random_range(k.blooming_energy, Some(m), &mut random).clamp(0.0, 6.0),
            None => k.blooming_energy,
        };
        let inertia = mode_preparation::random_range(k.blooming_inertia, k.blooming_inertia_modifier, &mut random)
            .clamp(0.05, 30.0);
        let voice = no::Voice {
            strike: v,
            // The soft pedal at the strike.
            soft,
            celeste: k.celeste.factor(pedals.celeste),
            damping_factor: string.damping,
            legato: string.legato,
            carry,
            strike_position: strike_point.unwrap_or(k.strike_point),
            reference_row: reference_row(&pk.primary, pk.fundamental),
            bloom_gain: match k.bloom_strike_weights {
                Some(c) if energy != 0.0 => {
                    energy * library::interpolate(&[0.0, 0.5, 1.0], &c, v, library::Boundary::Clamp)
                }
                _ => 0.0,
            },
            hammer_factors: None,
        };
        // The perturbation also runs on a supplied entry, only to advance the
        // voice state that the phase variation continues.
        let mut perturbed = to_table(&pk.primary);
        if k.strike_variation != 0.0 {
            perturb_table(&mut perturbed, k.strike_variation, &mut random)?;
        }
        let entry = entry.unwrap_or(perturbed);
        let mut table = entry.clone();
        let voice = no::Voice {
            hammer_factors: physics::hammer::draw_factors(&k.record.hammer.modifiers, &mut random),
            ..voice
        };
        // The pinch-harmonic and glissando pedals at the strike.
        let extras = no::StrikeExtras { pinch: pedals.pinch, glissando: pedals.glissando };
        let out = no::timbre_struck(&mut table, &k.record, &k.note_array, &voice, &extras, damping_scale, p5, false)
            .map_err(|source| Error::NoteOn { stage: "timbre", source })?;
        // The carried strike's variation covers the rows the timbre was given;
        // the rows it appended take the band walk instead.
        mode_preparation::vary_carried_amplitudes(
            &mut random,
            &mut table.amplitude,
            table.components,
            entry.rows,
            k.carry_variation,
            carry.amount(),
        )
        .map_err(|source| Error::ModePreparation { stage: "timbre", source })?;
        let mut bands = carry.bands();
        if let Some(b) = &k.carry_bands {
            mode_preparation::walk_carried_bands(
                &mut random,
                &table.frequency,
                &mut table.amplitude,
                table.components,
                entry.rows,
                out.first_extra_rows,
                &mut bands,
                carry.amount(),
                b,
            )
            .map_err(|source| Error::ModePreparation { stage: "timbre", source })?;
        }
        let after_timbre = table.clone();
        let phantom = no::phantom_stage(&mut table, &k.record, &k.note_array, v, &extras, &mut random)
            .map_err(|source| Error::NoteOn { stage: "phantoms", source })?;
        let secondary = match &pk.secondary {
            Some(second) => {
                let entry = to_table(second);
                let mut t = entry.clone();
                let voice = no::Voice {
                    reference_row: reference_row(second, pk.fundamental),
                    hammer_factors: physics::hammer::draw_factors(&k.record.hammer.modifiers, &mut random),
                    ..voice
                };
                no::timbre_struck(&mut t, &k.record, &k.note_array, &voice, &extras, damping_scale, p5, true)
                    .map_err(|source| Error::NoteOn { stage: "timbre_pol", source })?;
                mode_preparation::vary_carried_amplitudes(
                    &mut random,
                    &mut t.amplitude,
                    t.components,
                    entry.rows,
                    k.carry_variation,
                    carry.amount(),
                )
                .map_err(|source| Error::ModePreparation { stage: "timbre_pol", source })?;
                Some((entry, t))
            }
            None => None,
        };
        // The deep limit of the key without blooming energy (the electric
        // pianos) stays.
        let type5 = k.amplitude_limit == AmplitudeLimit::Deep && k.blooming_energy <= 0.01;
        let limit = if energy > 0.01 || type5 { AmplitudeLimit::Deep } else { AmplitudeLimit::Standard };
        Ok(NoteOnStage {
            strike: v,
            flight_strike,
            glissando: extras.glissando,
            gain,
            damping_scale,
            p5,
            voice,
            entry,
            after_timbre,
            after_phantoms: table,
            base_rows: out.base_rows,
            secondary,
            random,
            timbre: out,
            phantom,
            limit,
            inertia,
            energy,
            release_offsets,
            bands,
        })
    }
}

/// The kept mode indices by plane, from the merged table.
pub(crate) fn select(
    t: &ModeArray,
    base_rows: usize,
    k: &KeyNoteOn,
    limit: AmplitudeLimit,
    sample_rate: f32,
) -> Result<Vec<Vec<usize>>, Error> {
    if k.planes == 0 || k.planes > 3 {
        return Err(Error::Planes(k.planes));
    }
    let plane_band = match (k.planes, k.plane_band) {
        (1, b) => b.unwrap_or(0.0),
        (_, Some(b)) => b,
        _ => return Err("several planes need the model plane band curve".into()),
    };
    let limits = limit.limits();
    let log2_cut = dsp::math::log2_positive(limits.1)
        .map_err(|source| Error::Domain { stage: "log2 of the amplitude cut", source })?;
    let column = |f: fn(&Mode) -> f32| t.modes.iter().map(f).collect::<Vec<f32>>();
    Ok(coefficients::select_modes(
        &column(|m| m.frequency),
        &column(|m| m.damping),
        &column(|m| m.amplitude),
        t.components,
        t.rows,
        base_rows,
        k.planes,
        plane_band,
        sample_rate,
        limits,
        log2_cut,
    ))
}

/// The per-strike phase variation on the merged table (see `mode_preparation::vary_phases`).
pub(crate) fn vary_phases(
    t: &mut ModeArray,
    k: &KeyNoteOn,
    mut random: dsp::rng::Xorshift128,
) -> Result<dsp::rng::Xorshift128, Error> {
    let frequency: Vec<f32> = t.modes.iter().map(|m| m.frequency).collect();
    let mut phase: Vec<f32> = t.modes.iter().map(|m| m.phase).collect();
    mode_preparation::vary_phases(
        &mut random,
        &frequency,
        &mut phase,
        t.components,
        t.rows,
        k.phase_start_row as usize,
        k.phase_spread,
        k.frequency_phase_spread,
    )
    .map_err(|source| Error::ModePreparation { stage: "phase variation", source })?;
    for (m, p) in t.modes.iter_mut().zip(phase) {
        m.phase = p;
    }
    Ok(random)
}

/// The frequency perturbation on the first array, by `amount`.
pub(crate) fn perturb_table(t: &mut ModeTable, amount: f32, state: &mut dsp::rng::Xorshift128) -> Result<(), Error> {
    let mut f = t.frequency.clone();
    let groups = f.len().div_ceil(4);
    f.resize(groups * 4, 0.0);
    mode_preparation::perturb_modes(state, &mut f, t.components, t.rows, groups, amount, 0.0)
        .map_err(|source| Error::ModePreparation { stage: "strike perturbation", source })?;
    let n = t.frequency.len();
    t.frequency.copy_from_slice(&f[..n]);
    Ok(())
}

/// A voice's bank as [`emit`] prepares it: the coefficients and state in
/// mode order, with each mode's tuning and start for a retune.
pub(crate) struct EmittedBank {
    feedback: Vec<f32>,
    excitation: Vec<f32>,
    old: Vec<f32>,
    current: Vec<f32>,
    tuning: Vec<coefficients::ModeTuning>,
    start: BankStart,
}

/// An `excitation_mode` that drives the bank (sampled): the bank starts at rest
/// and each mode takes the excitation pair [a·sin φ, a·sin(ω − φ)·r], so the
/// block-0 unit impulse rings each mode as a·sin(φ + nω)·rⁿ from the second
/// sample on. Otherwise the bank runs free from its initial state.
pub(crate) fn emit(
    table: &[Mode],
    gain: f32,
    sample_rate: u32,
    provisional: &Provisional,
    pitch_factor: f32,
    excitation_mode: excitation::Mode,
) -> EmittedBank {
    let driven = excitation_mode.drives_bank();
    let dt = 1. / sample_rate as f32;
    let neg_dt = -dt;
    // ω = (dt·2π·pitch_factor)·frequency, with 2π and the product in float.
    let step = dt * std::f32::consts::TAU * pitch_factor;
    let (mut modes, sines): (Vec<_>, Vec<_>) =
        table.iter().map(|m| coefficients::ModeTuning::at(m.frequency, m.damping, step)).unzip();
    // Damping = mode damping · (damping scale · max(1, pitch_factor)); the
    // damper offset is 0 while the key is held.
    let scale = provisional.damping_scale * pitch_factor.max(1.0);
    coefficients::set_decays(&mut modes, scale, neg_dt);
    let mut feedback = Vec::with_capacity(table.len() * 2);
    let mut excitation = Vec::with_capacity(table.len() * 2);
    let mut old = Vec::with_capacity(table.len());
    let mut current = Vec::with_capacity(table.len());
    let mut drive = Vec::new();
    let mut initial = Vec::new();
    for ((mode, t), sin_omega) in table.iter().zip(&modes).zip(sines) {
        let r = t.decay;
        if driven {
            let a = mode.amplitude * gain;
            let (sin_phase, cos_phase) = sincos(mode.phase);
            let c = emit_mode(
                PreparedMode {
                    decay: r,
                    cos_omega: t.cos,
                    drive_cos: a * cos_phase,
                    sin_omega,
                    drive_sin: a * sin_phase,
                },
                physics::coefficients::Layout::Standard,
                physics::coefficients::Drive::Driven,
            );
            feedback.extend_from_slice(&c.feedback);
            excitation.extend_from_slice(&c.excitation);
            drive.push(a * cos_phase);
            old.push(0.0);
            current.push(0.0);
            continue;
        }
        let state = free_initial_state(mode.amplitude * gain, mode.frequency * step, mode.phase);
        initial.push([mode.amplitude * gain, mode.phase]);
        let c = emit_mode(
            PreparedMode { decay: r, cos_omega: t.cos, drive_cos: 0., sin_omega, drive_sin: 0. },
            physics::coefficients::Layout::Standard,
            physics::coefficients::Drive::Free,
        );
        feedback.extend_from_slice(&c.feedback);
        excitation.extend_from_slice(&c.excitation);
        old.push(state.old);
        // The mode starts one decayed step on: current = r·a·sin(φ + ω).
        current.push(state.current * r);
    }
    let start = if driven { BankStart::Driven(drive) } else { BankStart::Free(initial) };
    EmittedBank { feedback, excitation, old, current, tuning: modes, start }
}
