//! Solving one key's modes.
use super::*;

/// The mode solve for one key and mode array `index`: array 1 differs only
/// in its band limit and its boundary (with its own array-1 multipliers).
pub(crate) fn solve_modes(
    inst: &Instrument,
    preset: &Preset,
    inputs: &KeyInputs,
    sample_rate: f32,
    provisional: &Provisional,
    index: usize,
    string: Option<&StringSolve>,
) -> Result<physical_modes::Tables, Error> {
    let key = inputs.internal_key;
    let row = key.checked_sub(1).and_then(|k| inst.keys.partials.get(k as usize)).ok_or("missing key row")?;
    let indices = &row.indices[..];
    // The key's first partial index.
    let first_index = row.first_index;
    let controls = crate::note::grid::boundary_controls(preset, key)?;
    // Each candidate's boundary offset (dB) is a curve family at the record
    // pitch, evaluated at the candidate frequency, plus an extra level: 0 on
    // the primary path, 10 log10(g_i) on the secondary one. Without the
    // family it is 0.
    let offsets_db = crate::note::note_record::pole_data(&inst.boundary.offset_db, "boundary offsets").ok();
    let prepared = prepared_inputs(inst, preset, inputs)?;
    let (offsets, curvatures, base_frequency, frequency_scale, quadratic, extra_db) = match string {
        None => (
            prepared.component_offsets,
            prepared.component_curvatures,
            prepared.base_frequency,
            prepared.frequency_scale,
            inputs.quadratic as f64,
            0.0,
        ),
        Some(s) => {
            let root = (s.quadratic as f64 + 1.0).sqrt();
            let scale = ((inputs.fundamental + s.offset) / s.ratio) as f64;
            (
                vec![s.offset],
                vec![s.curvature],
                inputs.fundamental as f64 / root,
                scale / root,
                s.quadratic as f64,
                s.level_db,
            )
        }
    };
    physical_modes::construct(
        &physical_modes::Input {
            indices,
            component_offsets: &offsets,
            component_curvatures: &curvatures,
            base_frequency,
            frequency_scale,
            quadratic,
            first_index,
            sample_rate,
            band_limit: match index {
                0 => inst.modes.band_limit,
                _ => inst.boundary.second_array.as_ref().ok_or("model has one mode array")?.band_limit,
            },
            pitch_query: inputs.pitch,
            random_control: inputs.random_control,
            damping_ratio: inputs.damping_ratio,
            configuration: provisional.solver_configuration,
        },
        |frequency, reference| {
            boundary_without_mutation(
                inst,
                &controls,
                &BoundaryQuery {
                    internal_key: key,
                    fundamental: inputs.fundamental,
                    reference,
                    candidate_frequency: frequency,
                    offset_db: offsets_db.as_ref().map_or(0.0, |p| p.value_at(inputs.pitch, frequency)) + extra_db,
                },
                index,
            )
            .map_err(Box::new)
        },
    )
    .map_err(Error::PhysicalModes)
}

/// Diagnostic view of the prepared A4 modes: (row, frequency, damping, amplitude).
///
/// # Errors
///
/// Anything `prepare_voice`'s preparation of A4 at velocity 100 rejects.
pub fn mode_table(
    inst: &Instrument,
    preset: &Preset,
    provisional: &Provisional,
) -> Result<Vec<(usize, f32, f32, f32)>, Error> {
    let prepared = prepare(inst, preset, 69, 100, 48_000, provisional)?;
    let n = prepared.components;
    Ok(prepared.table.iter().enumerate().map(|(i, m)| (i / n, m.frequency, m.damping, m.amplitude)).collect())
}
