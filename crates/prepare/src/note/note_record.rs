//! Note-record fields of the timbre stage for one key, set from the
//! instrument and the preset. The arithmetic lives in `physics::note_record`;
//! this module locates the values and calls each field's producer.
use crate::Error;
use crate::note::CurveRead;
use library::{CurveFamily, Instrument, Preset};
use physics::note_on::PoleData;
use physics::note_record::{self as nr, ExtraPartials};

/// A curve family as pole data: one curve per pitch (a single pitch, or
/// none, serving every curve).
pub(crate) fn pole_data(family: &CurveFamily, what: &'static str) -> Result<PoleData, Error> {
    let curves: Vec<(Vec<f32>, Vec<f32>)> = family.curves.iter().map(|c| (c.knots.clone(), c.values.clone())).collect();
    if curves.is_empty() || (family.pitches.len() != curves.len() && family.pitches.len() > 1) {
        return Err(Error::Family { what, pitches: family.pitches.len(), curves: curves.len() });
    }
    Ok(PoleData { pitches: family.pitches.clone(), curves })
}

/// The pole-data family's curve at `pitch`, sampled at x = 1, 2, ..., ⌈last
/// knot⌉ (zero below the first knot and above the last), then trailing zeros removed.
fn index_table(family: &PoleData, pitch: f32) -> Result<Vec<f32>, Error> {
    let (k, v) = family.curve_at(pitch);
    let Some(&last) = k.last() else { return Ok(Vec::new()) };
    let n = last.ceil() as u32 as usize;
    if n > 999 {
        return Err("index table: more than 999 entries".into());
    }
    let mut out: Vec<f32> =
        (1..=n).map(|x| library::interpolate(&k, &v, x as f32, library::Boundary::ZeroOutside)).collect();
    while out.last() == Some(&0.0) {
        out.pop();
    }
    Ok(out)
}

/// Timbre-stage record fields of one key. Fields whose producer is not yet
/// recovered for this data version are `Err` with the reason.
#[derive(Debug)]
pub struct TimbreRecord {
    pub(crate) reference_position: f32,
    pub(crate) position_scale: f32,
    pub(crate) level: f32,
    pub(crate) slope: f32,
    pub(crate) coupling_a: (f32, f32),
    pub(crate) coupling_b: (f32, f32),
    pub(crate) string_length: f32,
    pub(crate) extra_damping: Vec<f32>,
    pub(crate) extra: ExtraPartials,
    pub(crate) extra_offset_scale: f32,
    pub(crate) log_gain: f32,
    pub(crate) hammer_tine_noise_nepers: f32,
    pub(crate) duplex_level: Result<f32, Error>,
    pub(crate) second_extra_offset_scale: Result<f32, Error>,
    pub(crate) row_floor_nepers: Result<f32, Error>,
    pub(crate) soft_pedal_row_db: Vec<f32>,
    pub(crate) strike_row_db: Vec<f32>,
    pub(crate) blend_low: [f32; 3],
    pub(crate) blend_high: [f32; 3],
    /// Inputs of `note_record::row_levels`: ln of the model's row knots, and
    /// two model curves at the pitch, times ln10/20 (dB to nepers).
    pub(crate) row_level_knots: Vec<f32>,
    pub(crate) row_level_a: Vec<f32>,
    pub(crate) row_level_b: Vec<f32>,
}

/// The timbre record of `key`: the instrument's per-key curves and tables read at that pitch.
///
/// # Errors
///
/// A model table with no row for `key` ([`Error::NoKey`]), a curve that cannot be read at the key,
/// or a row with the wrong number of components (two for polar pairs, three for blends).
pub fn timbre_record(inst: &Instrument, preset: &Preset, key: u32) -> Result<TimbreRecord, Error> {
    let pitch = key as f32;
    let per_key = |v: &[f32], what: &'static str| -> Result<f32, Error> {
        v.get(key as usize - 1).copied().ok_or(Error::NoKey { what, key })
    };
    let polar = |c: &library::Curve, what: &'static str| -> Result<(f32, f32), Error> {
        let z = c.row_or_empty(pitch, what)?;
        if z.len() != 2 {
            return Err(Error::Components { what, count: "two" });
        }
        Ok(nr::polar(z[0], z[1]))
    };
    let condition = crate::note::condition(preset);
    let extra = &inst.extra_partials.first;
    let extra_partials = ExtraPartials::new(
        extra.positions.row_or_empty(pitch, "extra positions")?,
        extra.level_a.row_or_empty(pitch, "extra levels A")?,
        extra.level_b.row_or_empty(pitch, "extra levels B")?,
    )
    .ok_or("extra-partial level lists do not match positions")?;
    let triple = |c: &library::Curve, what: &'static str| -> Result<[f32; 3], Error> {
        nr::blend_triple(&c.row_or_empty(pitch, what)?).ok_or(Error::Components { what, count: "three" })
    };
    let rows = &inst.rows;
    // Row knots in ln, levels in nepers.
    let knots: Vec<f32> = rows.level_knots.iter().map(|k| k.ln()).collect();
    let scaled = |c: &library::Curve, what: &'static str| -> Result<Vec<f32>, Error> {
        Ok(c.row_or_empty(pitch, what)?.into_iter().map(|v| v * dsp::math::DB_TO_LN).collect())
    };
    let table = |f: &CurveFamily, what: &'static str| index_table(&pole_data(f, what)?, pitch);
    let hammer = &inst.hammer;
    Ok(TimbreRecord {
        soft_pedal_row_db: table(&rows.soft_pedal_db, "soft pedal row dB")?,
        strike_row_db: table(&rows.strike_db, "strike row dB")?,
        blend_low: triple(&inst.strings.blend_low, "blend low")?,
        blend_high: triple(&inst.strings.blend_high, "blend high")?,
        row_level_a: scaled(&rows.level_below, "row levels below")?,
        row_level_b: scaled(&rows.level_above, "row levels above")?,
        row_level_knots: knots,
        reference_position: hammer.comb_reference.clamped(pitch, "comb reference")?,
        position_scale: hammer.comb_scale.clamped(pitch, "comb scale")?,
        level: per_key(&inst.modes.key_level, "key level")?,
        slope: per_key(&inst.modes.key_slope, "key slope")?,
        coupling_a: polar(&inst.modes.coupling_a, "coupling A")?,
        coupling_b: polar(&inst.modes.coupling_b, "coupling B")?,
        string_length: nr::string_length(
            preset.strings.length_per_key.clamped(pitch, "string length")?,
            preset.strings.length,
        ),
        extra_damping: extra.damping.row_or_empty(pitch, "extra damping")?,
        extra: extra_partials,
        extra_offset_scale: extra.offset_scale.clamped(pitch, "extra offset scale")?,
        log_gain: nr::log_gain(inst.pinch.glissando_row_floor_db.clamped(pitch, "glissando row floor")?),
        hammer_tine_noise_nepers: nr::hammer_tine_noise_nepers(
            preset.pickups.hammer_tine_noise_per_key.clamped(pitch, "hammer tine noise")?,
            preset.pickups.hammer_tine_noise,
            inst.pickup.hammer_tine_noise_scale,
            condition,
            pitch,
        )
        .map_err(Error::NoteRecord)?,
        // Clamped to [0, 3] by the caller.
        duplex_level: nr::clamped_duplex_level(
            preset.strings.duplex_resonance_per_key.clamped(pitch, "duplex scale")?,
            preset.strings.duplex_resonance,
            condition,
            pitch,
        )
        .map_err(Error::NoteRecord),
        second_extra_offset_scale: inst.extra_partials.second.offset_scale.clamped(pitch, "second extra offset scale"),
        row_floor_nepers: rows.floor_db.clamped(pitch, "row floor").map(nr::row_floor_nepers),
    })
}
