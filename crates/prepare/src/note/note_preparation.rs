//! Connects the instrument's data to recovered physical calculations. This
//! is still a partial note path: caller must supply recovered preset
//! controls, fundamental/reference values and establish that mutation is
//! disabled.
use crate::Error;
use crate::note::CurveRead;
use crate::note::grid::BoundaryControls;
use dsp::numeric::complex::Complex64;
use library::{Boundary, Instrument, Preset};
use physics::boundary_response::{self, Input, Model};

#[derive(Debug)]
pub struct BoundaryQuery {
    pub(crate) internal_key: u32,
    pub(crate) fundamental: f32,
    pub(crate) reference: f32,
    pub(crate) candidate_frequency: f32,
    pub(crate) offset_db: f32,
}

/// The key's inharmonicity in cents (the quadratic coefficient is
/// 2^(cents/600) − 1), from a preset curve at the key times a preset scale
/// and six instrument scalars. The instrument's log inharmonicity curve, when
/// it has one, selects the branch. The arithmetic is `physics::key_physics`.
///
/// # Errors
///
/// A preset curve that cannot be read at the key (string length), or a key-physics calculation
/// that fails, as [`Error::KeyPhysics`].
pub fn stored_key_physics_scalar(
    inst: &Instrument,
    preset: &Preset,
    key: u32,
) -> Result<physics::key_physics::Prepared, Error> {
    let t = &inst.tuning;
    let input = physics::key_physics::Input {
        key,
        preset_shape: preset.strings.length_per_key.clamped(key as f32, "string length")? * preset.strings.length,
        model_shape: inst.strings.reference_length,
        shift_falloff: t.shift_falloff,
        amplitude: t.inharmonicity_amplitude,
        center: t.inharmonicity_centre,
        distance_scale: t.inharmonicity_distance_scale,
        smoothing_square: t.inharmonicity_smoothing,
    };
    match &t.log_inharmonicity {
        None => physics::key_physics::without_stored_curve_scalar(&input),
        Some(curve) => physics::key_physics::with_stored_curve_scalar(&input, &|x| curve.at(x, Boundary::Clamp).ok()),
    }
    .map_err(|source| Error::KeyPhysics { stage: "key physics calculation failed", source })
}

/// Boundary response of mode array `index`: the array's parameters, the
/// phase curve (linear, clamped) at the candidate frequency, the blend and
/// the resonances. The arithmetic is
/// `physics::boundary_response::respond`.
///
/// # Errors
///
/// A mode array the model does not have, a curve that cannot be read at the key or frequency
/// (including the phase curve), or a boundary response calculation that fails, as
/// [`Error::BoundaryResponse`].
pub fn boundary_without_mutation(
    inst: &Instrument,
    controls: &BoundaryControls,
    query: &BoundaryQuery,
    index: usize,
) -> Result<Complex64, Error> {
    let parameters = crate::note::grid::boundary_parameters(inst, query.internal_key, controls, index)?;
    let b = &inst.boundary;
    let phase_degrees = b.phase.clamped(query.candidate_frequency, "boundary phase lookup failed")?;
    boundary_response::respond(
        &Model {
            amplitude: parameters.amplitude,
            minimum_reference: parameters.minimum_reference,
            slope: parameters.slope,
            resonance_positions: &b.resonance_positions,
            resonance_gains: &b.resonance_gains,
            blend: b.blend,
        },
        &Input {
            fundamental: query.fundamental,
            reference: query.reference,
            frequency: query.candidate_frequency,
            offset_db: query.offset_db,
            phase_degrees,
        },
    )
    .map_err(|source| Error::BoundaryResponse { stage: "boundary response failed", source })
}
