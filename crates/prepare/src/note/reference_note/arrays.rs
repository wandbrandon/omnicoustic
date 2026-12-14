//! Mode arrays: the per-string mode tables, their levels and phase offsets,
//! and the secondary strings merged in.
use super::*;
use dsp::math::db_to_gain;

/// One prepared mode array.
pub(crate) struct ModeArray {
    pub(crate) modes: Vec<Mode>,
    pub(crate) rows: usize,
    pub(crate) components: usize,
}

/// One mode array of a key at two checkpoints: the coupled solver's output
/// and the amplitude stage's output (after which come the damping,
/// amplitudes and phases).
/// Row-major `rows x components`.
#[derive(Debug, Clone)]
pub struct StageArray {
    pub rows: usize,
    pub components: usize,
    pub solver_frequencies: Vec<f32>,
    pub solver_damping: Vec<f32>,
    pub damping: Vec<f32>,
    pub amplitudes: Vec<f32>,
    pub phases: Vec<f32>,
}

pub(crate) fn stage_array(
    inst: &Instrument,
    preset: &Preset,
    inputs: &KeyInputs,
    sample_rate: f32,
    provisional: &Provisional,
    index: usize,
) -> Result<StageArray, Error> {
    if let Some(strings) = &inputs.strings {
        return secondary_stage_array(inst, preset, inputs, strings, sample_rate, provisional, index);
    }
    let modes = solve_modes(inst, preset, inputs, sample_rate, provisional, index, None)?;
    let (rows, components) = (modes.rows, modes.components);
    let amplitudes = mode_amplitudes::prepare(&mode_amplitudes::Input {
        frequencies: &modes.frequencies,
        damping: &modes.damping,
        rows,
        components,
        weights: &inputs.weights,
        damping_leak_percent: inputs.damping_leak_percent,
        floor_db: inputs.floor_db,
        shape: inputs.shape,
        phase_scale: inputs.phase_scale,
    })
    .map_err(|source| Error::ArrayAmplitudes { array: index, source })?;
    let mut phases = amplitudes.phases;
    add_phase_offsets(&mut phases, &modes.frequencies, &inputs.indices, rows, components, &inputs.phase_offsets);
    Ok(StageArray {
        rows,
        components,
        solver_frequencies: modes.frequencies,
        solver_damping: modes.damping,
        damping: amplitudes.damping,
        amplitudes: amplitudes.amplitudes,
        phases,
    })
}

/// π, which the phase offsets divide by 180 to turn degrees into radians.
pub(crate) const PHASE_OFFSET_PI: f64 = std::f64::consts::PI;

/// The phase offsets of the mode preparation, added after the random phases:
/// a common offset in degrees on every mode; then per row whose partial index
/// is an integer, an offset in radians on every component of even indices,
/// and on component 1 (two or more components) of odd indices
/// (π/180)·φ_deg − 2π·τ·f, of even ones the same with their own φ_deg and τ,
/// f the row's component-1 frequency (τ a time in seconds).
pub(crate) fn add_phase_offsets(
    phases: &mut [f32],
    frequencies: &[f32],
    indices: &[f32],
    rows: usize,
    n: usize,
    p: &[f32; 6],
) {
    let d = PHASE_OFFSET_PI;
    if p[1] != 0.0 {
        let a = ((d / 180.0) * p[1] as f64) as f32;
        for v in phases.iter_mut() {
            *v += a;
        }
    }
    for r in 0..rows.min(indices.len()) {
        let idx = indices[r];
        if idx != (idx as i32 as u32) as f32 {
            continue;
        }
        let even = (idx as u32) & 1 == 0;
        if even && n != 0 {
            for v in &mut phases[r * n..(r + 1) * n] {
                *v += p[0];
            }
        }
        if n < 2 {
            continue;
        }
        let (deg, time) = if even { (p[3], p[5]) } else { (p[2], p[4]) };
        if deg != 0.0 || time != 0.0 {
            let f = frequencies[r * n + 1];
            phases[r * n + 1] += ((d / 180.0) * deg as f64) as f32 - (((d + d) * time as f64) as f32) * f;
        }
    }
}

/// One string of the secondary branch: its offset, curvature, quadratic
/// coefficient, ratio and extra level in dB.
pub(crate) struct StringSolve {
    pub(crate) offset: f32,
    pub(crate) curvature: f32,
    pub(crate) quadratic: f32,
    pub(crate) ratio: f32,
    pub(crate) level_db: f32,
}

/// The secondary branch: for each string i the coupled solver runs with that
/// string's offset and curvature alone, base frequency `f0 / √(q_i + 1)`,
/// frequency scale `((f0 + offset_i) / ratio_i) / √(q_i + 1)` and the extra
/// level `10 log10(g_i)`; the amplitude stage follows with the record's
/// weights (every second one when the ratios are [0.5, 0.5]), and the
/// amplitudes are scaled by a per-string factor. String i fills component
/// column i. Rows past a string's own count continue its
/// last frequency by multiples of its first row, add one per row to its
/// last damping and take amplitude 1e-20 (phase 0).
pub(crate) fn secondary_stage_array(
    inst: &Instrument,
    preset: &Preset,
    inputs: &KeyInputs,
    strings: &SecondaryStrings,
    sample_rate: f32,
    provisional: &Provisional,
    index: usize,
) -> Result<StageArray, Error> {
    let prepared = prepared_inputs(inst, preset, inputs)?;
    let n = prepared.component_offsets.len();
    if strings.ratios.len() != n || strings.gains.len() < n || strings.levels.len() < n || strings.quadratics.len() != n
    {
        return Err(Error::SecondaryStrings { components: n, ratios: strings.ratios.len() });
    }
    let weights: Vec<f32> = if strings.ratios == [0.5, 0.5] {
        let w = &inputs.weights;
        (0..w.len()).map(|k| w[(2 * k + 1).min(w.len() - 1)]).collect()
    } else {
        inputs.weights.clone()
    };
    let mut columns = Vec::with_capacity(n);
    for i in 0..n {
        // _log10f (host leaf, as for the stored key physics).
        let level_db = strings.levels[i].log10() * 10.0;
        let solve = StringSolve {
            offset: prepared.component_offsets[i],
            curvature: prepared.component_curvatures[i],
            quadratic: strings.quadratics[i],
            ratio: strings.ratios[i],
            level_db,
        };
        let modes = solve_modes(inst, preset, inputs, sample_rate, provisional, index, Some(&solve))?;
        let amplitudes = mode_amplitudes::prepare(&mode_amplitudes::Input {
            frequencies: &modes.frequencies,
            damping: &modes.damping,
            rows: modes.rows,
            components: 1,
            weights: &weights,
            damping_leak_percent: inputs.damping_leak_percent,
            floor_db: inputs.floor_db,
            shape: inputs.shape,
            phase_scale: inputs.phase_scale,
        })
        .map_err(|source| Error::StringAmplitudes { string: i, source })?;
        let gain = strings.gains[i];
        let amps: Vec<f32> = amplitudes.amplitudes.iter().map(|a| gain * a).collect();
        columns.push((modes, amplitudes.damping, amps, amplitudes.phases));
    }
    let rows = columns.iter().map(|c| c.0.rows).max().unwrap_or(0);
    let mut out = StageArray {
        rows,
        components: n,
        solver_frequencies: vec![0.0; rows * n],
        solver_damping: vec![0.0; rows * n],
        damping: vec![0.0; rows * n],
        amplitudes: vec![0.0; rows * n],
        phases: vec![0.0; rows * n],
    };
    for (i, (modes, damping, amps, phases)) in columns.iter().enumerate() {
        for r in 0..modes.rows {
            out.solver_frequencies[r * n + i] = modes.frequencies[r];
            out.solver_damping[r * n + i] = modes.damping[r];
            out.damping[r * n + i] = damping[r];
            out.amplitudes[r * n + i] = amps[r];
            out.phases[r * n + i] = phases[r];
        }
    }
    // Zero-frequency entries after resizing are continued from the last real row.
    for c in 0..n {
        let mut last = 0usize;
        let mut was_zero = false;
        for r in 0..rows {
            let zero = out.solver_frequencies[r * n + c] == 0.0;
            if zero {
                let step = (r - last) as f32;
                out.solver_frequencies[r * n + c] =
                    out.solver_frequencies[last * n + c] + step * out.solver_frequencies[c];
                out.damping[r * n + c] = out.damping[last * n + c] + step;
                out.solver_damping[r * n + c] = out.solver_damping[last * n + c] + step;
                out.amplitudes[r * n + c] = 1.0e-20_f32;
            } else {
                if was_zero {
                    return Err("secondary strings: a mode follows a padded row".into());
                }
                last = r;
            }
            was_zero = zero;
        }
    }
    // The phase offsets apply here as on the primary path (Celtic Harp: 90°,
    // every mode a quarter turn ahead).
    add_phase_offsets(&mut out.phases, &out.solver_frequencies, &inputs.indices, rows, n, &inputs.phase_offsets);
    Ok(out)
}

/// The prepared offsets and curvatures (both branches).
pub(crate) fn prepared_inputs(
    inst: &Instrument,
    preset: &Preset,
    inputs: &KeyInputs,
) -> Result<physical_inputs::Prepared, Error> {
    let key = inputs.internal_key;
    let offsets =
        crate::note::grid::component_offsets(inst, key, &crate::note::grid::component_controls(preset, key)?)?;
    // (f₀ / 440 Hz)^p, p the instrument's exponent.
    let offset_power_scale = dsp::math::positive_scalar(inputs.fundamental / 4.4e2_f32, inst.strings.offset_power)
        .map_err(|source| Error::Domain { stage: "offset power failed", source })?;
    physical_inputs::prepare(&physical_inputs::Input {
        component_offsets: &offsets,
        offset_power_scale,
        fundamental: inputs.fundamental,
        quadratic: inputs.quadratic,
        first_curvature: inputs.first_curvature,
        curvature_control: inputs.curvature_control,
        // The primary branch divides by the first string ratio.
        first_index: string_ratio_first(inst)?,
    })
    .map_err(|source| Error::PhysicalInputs { stage: "physical inputs", source })
}

pub(crate) fn mode_array(
    inst: &Instrument,
    preset: &Preset,
    inputs: &KeyInputs,
    sample_rate: f32,
    provisional: &Provisional,
    index: usize,
) -> Result<ModeArray, Error> {
    let s = stage_array(inst, preset, inputs, sample_rate, provisional, index)?;
    let modes = (0..s.rows * s.components)
        .map(|i| Mode {
            frequency: s.solver_frequencies[i],
            damping: s.damping[i],
            amplitude: s.amplitudes[i],
            phase: s.phases[i],
        })
        .collect();
    Ok(ModeArray { modes, rows: s.rows, components: s.components })
}

/// Per-component array levels: 10^(v/20) for each dB value v of the
/// instrument's array levels at the pitch (1 when v = 0).
pub(crate) fn array_levels(inst: &Instrument, pitch: f32) -> Result<Option<Vec<f32>>, Error> {
    let db = inst.boundary.array_levels.row(pitch, "array levels")?;
    db.into_iter().map(|v| Ok(db_to_gain(v))).collect::<Result<Vec<_>, _>>().map(Some)
}

/// Sum of squares accumulated in four lanes, then combined as
/// `(l0 + l2) + (l1 + l3)`; the zero padding of the last group adds nothing.
/// The summation order is part of the result.
pub(crate) fn energy_simd4(values: &[f32]) -> f32 {
    let mut lanes = [0f32; 4];
    for group in values.chunks(4) {
        for (lane, v) in lanes.iter_mut().zip(group) {
            *lane += v * v;
        }
    }
    (lanes[0] + lanes[2]) + (lanes[1] + lanes[3])
}

/// The tine contact setup, run when the model's tine parameter b is non-zero
/// (the electric pianos). Every row but the reference row before the base rows (the
/// harmonic rows) and every row past the extra partials (the phantoms) is
/// scaled by `tine::table_factor(b)` (1e−20 at b = 1: the pickup makes the
/// harmonics); the energies before and after set the pickup's input gain.
pub(crate) fn tine_contact(
    t: &mut ModeArray,
    k: &crate::note::key_note_on::KeyNoteOn,
    pickup: crate::note::key_note_on::TinePickup,
    s: &NoteOnStage,
    gain: f32,
    sample_rate: f32,
) -> Option<physics::tine::TineContact> {
    use physics::tine;
    let b = k.note_array.tine_blend;
    let c = t.components;
    let (reference_row, base_rows, extra_end) = (s.voice.reference_row, s.base_rows, s.after_timbre.rows);
    let energy = |t: &ModeArray| {
        t.modes[..extra_end.min(t.rows) * c].iter().fold(0f64, |e, m| e + (m.amplitude * m.amplitude) as f64)
    };
    let e0 = energy(t);
    let f = tine::table_factor(b);
    for r in 0..t.rows {
        if r != reference_row && (r < base_rows || extra_end <= r) {
            for m in &mut t.modes[r * c..(r + 1) * c] {
                m.amplitude *= f;
            }
        }
    }
    let e1 = energy(t);
    tine::setup(
        &tine::Setup {
            hardness: s.timbre.hardness_a,
            gain,
            stiffness: pickup.stiffness,
            blend: b,
            mix: pickup.mix,
            distance: pickup.distance,
            symmetry: pickup.symmetry,
            sample_rate,
            fundamental: k.record.fundamental,
        },
        e0,
        e1,
    )
}

/// The level and merge step (after the timbre stage, which is not applied
/// here): level 0 scales the first n rows of the first array, n being the
/// smaller row count of the two arrays, or (rows + 1) / 2 on one-array
/// models. The second array is scaled to
/// `level₁ · second_level / (√energy + 1e-20)` and, when the merge switch is
/// not positive, appended as extra rows.
pub(crate) fn merge_arrays(
    table: &mut ModeArray,
    base_rows: usize,
    secondary: Option<ModeArray>,
    levels: Option<&[f32]>,
    second_level: f32,
    merge_switch: f32,
) -> Result<(), Error> {
    let components = table.components;
    if let Some(levels) = levels {
        let n = match &secondary {
            Some(second) => base_rows.min(second.rows),
            None => base_rows.div_ceil(2),
        };
        for mode in &mut table.modes[..n * components] {
            mode.amplitude *= levels[0];
        }
    }
    let Some(mut second) = secondary else { return Ok(()) };
    let levels = levels.filter(|l| l.len() >= 2).ok_or("two mode arrays need two array levels")?;
    if second.components != components {
        return Err("mode arrays differ in component count".into());
    }
    if merge_switch > 0.0 {
        return Err("second-array merge (merge switch > 0) not translated".into());
    }
    let amplitudes: Vec<f32> = second.modes.iter().map(|m| m.amplitude).collect();
    let energy = energy_simd4(&amplitudes);
    if energy < 0.0 {
        return Err("negative second-array energy".into());
    }
    let scale = (levels[1] * second_level) / (energy.sqrt() + 1.0e-20_f32);
    for mode in &mut second.modes {
        mode.amplitude *= scale;
    }
    table.rows += second.rows;
    table.modes.extend(second.modes);
    Ok(())
}

/// Four state words from one seed: the seed, then three steps of the linear
/// congruential generator s ← 1103515245·s + 12345 (mod 2³²). Seeds the
/// second array's perturbation (the key), each strike's voice state (one
/// engine draw) and the engine state.
pub fn lcg_seed(seed: u32) -> dsp::rng::Xorshift128 {
    dsp::rng::Xorshift128::seeded(seed)
}

pub(crate) fn secondary_seed(internal_key: u32) -> dsp::rng::Xorshift128 {
    lcg_seed(internal_key)
}

/// The frequency perturbation on the second array: frequencies perturbed
/// with a per-key seed (the LCG above) by a multiplicative and an additive
/// amount from two model curves. Both are 0 when the variation flag is
/// clear.
pub(crate) fn perturb_secondary(
    inst: &Instrument,
    inputs: &KeyInputs,
    array: &mut ModeArray,
    provisional: &Provisional,
) -> Result<(), Error> {
    let (multiplicative, additive) = if provisional.variation_enabled {
        let b = &inst.boundary;
        (
            b.random_multiplicative.clamped(inputs.pitch, "random multiplicative")?,
            b.random_additive.clamped(inputs.pitch, "random additive")?,
        )
    } else {
        (0.0, 0.0)
    };
    let mut state = secondary_seed(inputs.internal_key);
    let mut frequencies: Vec<f32> = array.modes.iter().map(|m| m.frequency).collect();
    let groups = frequencies.len().div_ceil(4);
    frequencies.resize(groups * 4, 0.0);
    mode_preparation::perturb_modes(
        &mut state,
        &mut frequencies,
        array.components,
        array.rows,
        groups,
        multiplicative,
        additive,
    )
    .map_err(|source| Error::ModePreparation { stage: "second-array perturbation", source })?;
    for (mode, f) in array.modes.iter_mut().zip(frequencies) {
        mode.frequency = f;
    }
    Ok(())
}
