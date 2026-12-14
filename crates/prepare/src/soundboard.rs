//! Soundboard impulse per mic: the parameter block built from the model's
//! string groups and the preset's mics, synthesised by
//! `effects::soundboard_ir`.
//!
//! * Plate block: the group's plate (`library::instrument::Plate`).
//! * Image gains: the group's three-component curve at the lid mix (the
//!   preset's lid mix when its lid switch or the model's is set, else 1;
//!   Venue presets at lid position 0.73).
//! * Mic position: the preset mic position, turned to (x, z, −y) when string
//!   group 0 sets its turned-frame flag, plus the wall distance on uprights
//!   (see [`mic_position`], [`wall_offset`]); the plate height gains the
//!   same offset; the gradient axis comes from azimuth and elevation.
//! * Mic model table: pattern and response curve from `crate::mic_models`
//!   (an id the table lacks takes entry 0).
//!
//! The polynet convolves each group's input with that group's responses
//! (input group·mics + mic → output mic) at unit gain; the convolver entries
//! carry no gain. The mic gain (group 0's mode value, `[1]` when `[0]` is 1 else
//! `[2]`, over the mic's impulse level averaged over the groups) goes to the
//! room reverb builder and, inverted, to the harp's alternative chain; see
//! `mic_gains`. Each voice feeds the groups at its per-group gains
//! ([`group_gains`]); the harp output feeds every group at their mean
//! ([`harp_gain`]).
use crate::Error;
use effects::soundboard_ir::{HeadResponse, SbMic, SbParams, synthesize};
use library::instrument::StringGroup;
use library::preset::Microphone;
use library::{Boundary, Curve, Instrument, Preset};
use physics::mic_model::MicModel;

/// String group 0 sets its turned-frame flag (for every group).
fn turned(inst: &Instrument) -> bool {
    inst.soundboard.string_groups.first().is_some_and(|g| g.turned_frame)
}

/// The preset's wall distance where it applies: an upright whose string
/// group 0 sets its turned-frame flag, else 0. The mic positions and the
/// string groups' centres move by it.
pub fn wall_distance(inst: &Instrument, preset: &Preset) -> f32 {
    if turned(inst) && inst.soundboard.upright { preset.soundboard.wall_distance } else { 0.0 }
}

/// What the plate height gains: the [`wall_distance`] but at least 1 mm
/// where it applies.
pub fn wall_offset(inst: &Instrument, preset: &Preset) -> f32 {
    if turned(inst) && inst.soundboard.upright { wall_distance(inst, preset).max(0.001) } else { 0.0 }
}

/// A preset mic position in the soundboard frame. Only when string group 0
/// sets its turned-frame flag is it turned to (x, z, −y), plus the
/// [`wall_distance`] on the last axis, without the height's 1 mm minimum;
/// otherwise the preset's (x, y, z) is used as is.
pub fn mic_position(inst: &Instrument, preset: &Preset, p: [f32; 3]) -> [f32; 3] {
    turn_mic(p, turned(inst), wall_distance(inst, preset))
}

/// A mic's axis from its azimuth (degrees, from +y towards −x once turned
/// by 90°) and elevation (degrees). In a turned-frame group an axis becomes
/// (x, z, −y); for the binaural ears y is negated first, so theirs becomes
/// (x, z, y) (see `turn_axis`).
pub(crate) fn mic_axis(azimuth: f32, elevation: f32) -> [f32; 3] {
    use std::f64::consts::{FRAC_PI_2, PI};
    let el = ((elevation as f64 * PI) / 180.0) as f32;
    let az = ((azimuth as f64 * PI) / 180.0 + FRAC_PI_2) as f32;
    let (se, ce) = el.sin_cos();
    let (sa, ca) = az.sin_cos();
    [ce * ca, ce * sa, se]
}

fn turn_axis(a: [f32; 3], turned: bool, ear: bool) -> [f32; 3] {
    match (turned, ear) {
        (false, _) => a,
        (true, false) => [a[0], a[2], -a[1]],
        (true, true) => [a[0], a[2], a[1]],
    }
}

fn turn_mic(p: [f32; 3], turned: bool, lid: f32) -> [f32; 3] {
    if turned { [p[0], p[2], -p[1] + lid] } else { p }
}

#[cfg(test)]
mod tests {
    #[test]
    fn mics_turn_only_for_groups_that_ask() {
        // Without the flag the preset position is used as is.
        assert_eq!(super::turn_mic([0.36, 1.34, 1.02], false, 0.0), [0.36, 1.34, 1.02]);
        assert_eq!(super::turn_mic([0.36, 1.34, 1.02], true, 0.5), [0.36, 1.02, -1.34 + 0.5]);
    }

    #[test]
    fn ear_axes_turn_without_the_sign() {
        // The binaural ears keep the sign: the second ear axis (0, −1, 0)
        // becomes (0, 0, −1); other mics' axes take (x, z, −y).
        assert_eq!(super::turn_axis([0.0, -1.0, 0.0], true, true), [0.0, 0.0, -1.0]);
        assert_eq!(super::turn_axis([0.0, -1.0, 0.0], true, false), [0.0, 0.0, 1.0]);
        assert_eq!(super::turn_axis([0.0, -1.0, 0.0], false, true), [0.0, -1.0, 0.0]);
    }

    #[test]
    fn harp_gain_counts_the_first_group_when_model_3d80_is_set() {
        // Three groups at gain 1, first-only set: 1/3.
        let keys = vec![vec![1.0, 1.0, 1.0]; 88];
        assert_eq!(super::harp_gain(&keys, crate::soundboard::Summed::FirstOfEachNote, 3), 1.0 / 3.0);
        assert_eq!(super::harp_gain(&keys, crate::soundboard::Summed::Every, 3), 1.0);
    }
}

/// The binaural head's response: the package's type-10 sample (rate,
/// six channels with the chunk gain applied).
pub type HeadSample = (f32, Vec<Vec<f32>>);

/// The lid mix: the preset's lid position when its lid switch or the model's
/// is set, else 1.
fn lid_mix(inst: &Instrument, preset: &Preset) -> f32 {
    if lid_on(inst, preset) { preset.soundboard.lid_position } else { 1.0 }
}

/// The direct, lid and floor image gains: the group's three-component curve
/// at the lid mix, without the lid's image when neither the preset nor the
/// model has the lid on (U4 Felt II: (1, 0, 0.5) where the curve gives
/// (1, 0.1, 0.5) at mix 1).
fn image_gains(inst: &Instrument, preset: &Preset, g: &StringGroup, lid_mix: f32) -> Result<[f32; 3], Error> {
    let v = g.image_gains.row_at(lid_mix).map_err(|error| Error::Curve { what: "string group image gains", error })?;
    let lid = if lid_on(inst, preset) { v.get(1).copied().unwrap_or(0.0) } else { 0.0 };
    Ok([v.first().copied().unwrap_or(1.0), lid, v.get(2).copied().unwrap_or(0.0)])
}

/// The lid is on: the preset's switch or the model's.
fn lid_on(inst: &Instrument, preset: &Preset) -> bool {
    inst.soundboard.lid_switch || preset.soundboard.lid
}

/// The plate's EQ curves: one or two components, stored knot-major
/// (values[k·n + c]) like every vector curve; two are mixed by the mic pattern.
fn plate_equalizer(g: &StringGroup) -> Vec<Curve> {
    let c = &g.plate.equalizer;
    if c.knots.is_empty() || !c.values.len().is_multiple_of(c.knots.len()) {
        return Vec::new();
    }
    let n = c.values.len() / c.knots.len();
    (0..n)
        .map(|j| Curve { knots: c.knots.clone(), values: c.values.iter().skip(j).step_by(n).copied().collect() })
        .collect()
}

/// One binaural ear: axes (−1, 0, 0) and (0, −1, 0), omni and flagged, with
/// the group's whitening.
fn ear_mic(position: [f32; 3], rotate: bool, group_whiten: f32) -> SbMic {
    SbMic {
        position,
        axis: turn_axis([-1.0, 0.0, 0.0], rotate, true),
        axis2: Some(turn_axis([0.0, -1.0, 0.0], rotate, true)),
        pattern: 0.0,
        response: Vec::new(),
        flag: true,
        whiten: group_whiten,
    }
}

/// One preset mic: pattern and response from the mic model table, axis from
/// azimuth and elevation. The per-mic whitening exponent is the group's for
/// id 0, none for a flagged mic, else the table's.
fn preset_mic(m: &Microphone, position: [f32; 3], rotate: bool, g: &StringGroup) -> SbMic {
    let model = crate::mic_setup::model(m);
    let table = crate::mic_models::entry(model);
    let response = table
        .response
        .map(|v| vec![Curve { knots: crate::mic_models::KNOTS.to_vec(), values: v.to_vec() }])
        .unwrap_or_default();
    let axis = turn_axis(mic_axis(m.azimuth, m.elevation), rotate, false);
    let flag = m.proximity;
    let whiten = if crate::mic_models::table_id(model) == 0 {
        g.plate.whiten
    } else if flag {
        0.0
    } else {
        table.whiten
    };
    SbMic { position, axis, axis2: None, pattern: table.mix, response, flag, whiten }
}

/// The head response with the model's six beam angles, when the Binaural
/// pair's group has one.
fn head_response(inst: &Instrument, head: Option<Option<&HeadSample>>, turned: bool) -> Option<HeadResponse> {
    let Some(Some((rate, channels))) = head else {
        return None;
    };
    Some(HeadResponse { rate: *rate, channels: channels.clone(), angles: inst.mics.binaural_beam_angles, turned })
}

/// `head` is `Some` for the Binaural pair's group: the ears sit on the
/// preset's head, the gradient offset is 3 mm and the head response comes
/// with the model's beam angles when the package has one.
fn params(
    inst: &Instrument,
    preset: &Preset,
    active: &[usize],
    g: &StringGroup,
    rate: f32,
    head: Option<Option<&HeadSample>>,
) -> Result<(SbParams, Vec<String>), Error> {
    let notes = Vec::new();
    let plate = &g.plate;
    // The plate height gains the wall offset (string group 0's flag decides,
    // for every group).
    let lid = wall_offset(inst, preset);
    let lid_mix = lid_mix(inst, preset);
    let image_gains = image_gains(inst, preset, g, lid_mix)?;
    let eq = plate_equalizer(g);
    let rotate = turned(inst);
    let setup = &preset.microphones;
    let mut mics = Vec::new();
    for &i in active {
        let m = setup.mics.get(i).ok_or("active mic out of range")?;
        let position = mic_position(inst, preset, crate::mic_setup::position(setup, i));
        mics.push(if head.is_some() {
            ear_mic(position, rotate, plate.whiten)
        } else {
            preset_mic(m, position, rotate, g)
        });
    }
    let head_response = head_response(inst, head, rotate);
    let p = SbParams {
        plate: plate.clone(),
        out_rate: rate,
        width: g.width,
        height: g.height + lid,
        length: g.length,
        lid_angle_deg: g.lid_angle,
        lid_mix,
        image_gains,
        sound_speed: setup.sound_speed,
        dipole: plate.modes.first().copied().unwrap_or(1.0) as i32 == 2,
        eq,
        gradient_offset: if head_response.is_some() { 0.003 } else { 0.0085 },
        frac_delays: true,
        // Set, unless the model keeps base delays; then only with output
        // mode 3 and delay compensation.
        per_mic_onsets: !inst.mics.keep_base_delays || crate::mic_setup::delays_compensated(setup),
        floor_image: inst.soundboard.string_groups.first().is_some_and(|g0| g0.floor_image),
        mics,
        head: head_response,
    };
    Ok((p, notes))
}

/// The gain of MIDI key `key` into each string group: the lid gain (1
/// unless the group's defaults flag is 0, then the group's lid curve at the
/// lid position, which is the preset's lid mix when its lid switch or the
/// model's is set, else 1) times the group's key curve at the key. Needs the
/// polynet's convolution, which is on whenever the impulses are used.
///
/// # Errors
///
/// A lid-gain or gain curve that cannot be read at the lid position or key ([`Error::Curve`]).
pub fn group_gains(inst: &Instrument, preset: &Preset, key: f32) -> Result<Vec<f32>, Error> {
    let lid = lid_mix(inst, preset);
    let eval =
        |c: &Curve, x: f32, what: &'static str| c.at(x, Boundary::Clamp).map_err(|error| Error::Curve { what, error });
    inst.soundboard
        .string_groups
        .iter()
        .map(|g| {
            let lid_gain = match &g.lid_gain {
                Some(c) => eval(c, lid, "lid gain")?,
                None => 1.0,
            };
            Ok(lid_gain * eval(&g.gain, key, "gain")?)
        })
        .collect()
}

/// Which of a note's group gains the harp output's gain sums.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Summed {
    /// Each note's first gain only.
    FirstOfEachNote,
    /// Every gain of every note.
    Every,
}
/// The harp output's gain into each string group, over the notes in the
/// instrument's key range (`per_key`, each its group gains): every gain
/// (only each note's first for [`Summed::FirstOfEachNote`]) summed, divided by the note
/// count, then by the group count (at least 1). Three groups at gain 1 with
/// it give 1/3.
pub fn harp_gain(per_key: &[Vec<f32>], summed: Summed, groups: usize) -> f32 {
    let first_only = summed == Summed::FirstOfEachNote;
    let mut sum = 0f32;
    for g in per_key {
        if first_only {
            sum += g.first().copied().unwrap_or(0.0);
        } else {
            for &v in g {
                sum += v;
            }
        }
    }
    if !per_key.is_empty() {
        sum /= per_key.len() as f32;
    }
    let g = groups as f32;
    sum / if g < 1.0 { 1.0 } else { g }
}

/// One impulse per (string group, active mic), and the mic gains.
#[derive(Debug)]
pub struct GroupImpulses {
    pub groups: Vec<Vec<Vec<f32>>>,
    pub gains: Vec<f32>,
    pub notes: Vec<String>,
}

/// The gain of each mic from `irs[group][mic]` = (impulse, pre-normalisation
/// level): group 0's mode value over the mean level across groups.
fn mic_gains(g0: &StringGroup, irs: &[Vec<(Vec<f32>, f32)>]) -> Result<Vec<f32>, Error> {
    // Group 0's mode vector.
    let modes = &g0.plate.modes;
    let v = if modes.first() == Some(&1.0) { modes.get(1) } else { modes.get(2) }
        .copied()
        .ok_or("plate modes too short")?;
    let mics = irs.first().map_or(0, Vec::len);
    (0..mics)
        .map(|m| {
            let mean = irs.iter().fold(0f32, |s, g| s + g[m].1) / irs.len() as f32;
            if mean > 0.0 { Ok(v / mean) } else { Err("soundboard impulse level not positive".into()) }
        })
        .collect()
}

/// The soundboard responses per string group and `active` mic
/// (identical groups are synthesised once), with the mic gains.
///
/// # Errors
///
/// A model with no string groups or without the plate modes the impulses need, a soundboard
/// synthesis that fails, an impulse whose level is not positive, or a mic the preset does not
/// have.
pub fn group_impulses(
    inst: &Instrument,
    preset: &Preset,
    active: &[usize],
    rate: f32,
    head: Option<&HeadSample>,
) -> Result<GroupImpulses, Error> {
    // The Binaural pair (10010 / 10011) is synthesised as its own group of
    // two ears, left first.
    let setup = &preset.microphones;
    let model = |i: usize| setup.mics.get(i).map(crate::mic_setup::model);
    let is_ear = |i: usize| model(i).is_some_and(effects::microphones::MicModel::is_ear);
    let mut ears: Vec<usize> = active.iter().copied().filter(|&i| is_ear(i)).collect();
    ears.sort_by_key(|&i| setup.mics[i].model);
    let others: Vec<usize> = active.iter().copied().filter(|&i| !is_ear(i)).collect();
    let groups = &inst.soundboard.string_groups;
    let g0 = groups.first().ok_or("no string groups")?;
    let mut notes = Vec::new();
    // The synthesis inputs per group and mic subset, in order.
    let mut jobs: Vec<(usize, usize, String, SbParams)> = Vec::new();
    for (gi, g) in groups.iter().enumerate() {
        for (si, (subset, mode)) in [(&others, None), (&ears, Some(head))].into_iter().enumerate() {
            if subset.is_empty() {
                continue;
            }
            let (p, n) = params(inst, preset, subset, g, rate, mode)?;
            if notes.is_empty() {
                notes = n;
            }
            let key = format!("{p:?}");
            // Diagnostics: the synthesis inputs per group.
            if std::env::var_os("OMNICOUSTIC_SB_PARAMS").is_some() {
                eprintln!("{key}");
            }
            jobs.push((gi, si, key, p));
        }
    }
    let synthesized = synthesize_distinct(jobs.iter().map(|(_, _, k, p)| (k, p)))?;
    let mut out: Vec<Vec<(Vec<f32>, f32)>> = Vec::new();
    for (gi, g) in groups.iter().enumerate() {
        let mut by_mic: Vec<(usize, (Vec<f32>, f32))> = Vec::new();
        for (si, subset) in [&others, &ears].into_iter().enumerate() {
            if let Some((_, _, key, _)) = jobs.iter().find(|j| j.0 == gi && j.1 == si) {
                by_mic.extend(subset.iter().copied().zip(synthesized[key].clone()));
            }
        }
        let mut irs: Vec<(Vec<f32>, f32)> = active
            .iter()
            .map(|i| by_mic.iter().find(|(m, _)| m == i).map(|(_, v)| v.clone()).unwrap_or_default())
            .collect();
        for (slot, &i) in irs.iter_mut().zip(active) {
            if let Some(id) = model(i).filter(|m| m.is_pickup()) {
                slot.0 = pickup_impulse(inst, preset, g, id, rate)?;
            }
        }
        out.push(irs);
    }
    let mut gains = mic_gains(g0, &out)?;
    // The 10001/10002 pickups have gain 1; both binaural ears take the
    // smaller of their gains.
    let ear_gain = active
        .iter()
        .zip(&gains)
        .filter(|(i, _)| is_ear(**i))
        .fold(1e10f32, |lo, (_, &g)| if lo <= g { lo } else { g });
    for (g, &i) in gains.iter_mut().zip(active) {
        if model(i).is_some_and(effects::microphones::MicModel::is_pickup) {
            *g = 1.0;
        } else if is_ear(i) {
            *g = ear_gain;
        }
    }
    let groups = out.into_iter().map(|irs| irs.into_iter().map(|(ir, _)| ir).collect()).collect();
    Ok(GroupImpulses { groups, gains, notes })
}

/// Synthesises each distinct parameter block once, in parallel and through
/// the disk cache (`effects::cache`), keyed by its exact debug text; callers
/// look results up by key and keep their own order.
fn synthesize_distinct<'a>(
    jobs: impl Iterator<Item = (&'a String, &'a SbParams)>,
) -> Result<std::collections::HashMap<String, Vec<(Vec<f32>, f32)>>, Error> {
    use rayon::prelude::*;
    let mut seen = std::collections::HashSet::new();
    let distinct: Vec<(&String, &SbParams)> = jobs.filter(|(k, _)| seen.insert(*k)).collect();
    distinct
        .into_par_iter()
        .map(|(key, p)| {
            let mut h = effects::cache::Hasher::new();
            h.bytes(key.as_bytes());
            effects::cache::signals("sbimpulse", &h, || synthesize(p).map_err(Error::from)).map(|v| (key.clone(), v))
        })
        .collect()
}

/// A pickup mic's (10001/10002) response in place of the plate's: the dry
/// signal plus 0.2 s of `room_foorvb` on a unit impulse. Combs: the group's
/// delays (one set per pickup), feedback, and output gains with the even
/// ones negated; allpasses: gains and delays from the group's curves at the
/// preset's lid mix when the model or preset lid switch is set, else at 1;
/// block 64.
fn pickup_impulse(
    inst: &Instrument,
    preset: &Preset,
    g: &StringGroup,
    id: MicModel,
    rate: f32,
) -> Result<Vec<f32>, Error> {
    let r = &g.pickup_reverb;
    let mut output = r.comb_output.clone();
    for v in output.iter_mut().step_by(2) {
        *v = -*v;
    }
    let x = lid_mix(inst, preset);
    let curve = |c: &Curve, what: &'static str| c.row_at(x).map_err(|error| Error::Curve { what, error });
    let p = effects::foorvb::Params {
        rate,
        block: 64,
        comb_feedback: r.comb_feedback.clone(),
        comb_delay: r.comb_delays[if id == MicModel::PICKUP_1 { 0 } else { 1 }].clone(),
        comb_output: output,
        allpass_gain: curve(&r.allpass_gain, "gain")?,
        allpass_delay: curve(&r.allpass_delay, "delay")?,
        pre_delay: 0.0,
    };
    if p.comb_feedback.len() != p.comb_delay.len()
        || p.comb_output.len() != p.comb_delay.len()
        || p.allpass_gain.len() != p.allpass_delay.len()
    {
        return Err("pickup reverb vectors differ in length (math_utils.hh)".into());
    }
    let mut ir = effects::foorvb::impulse(&p, 0.2);
    if ir.is_empty() {
        ir.push(0.0);
    }
    ir[0] += 1.0;
    Ok(ir)
}
