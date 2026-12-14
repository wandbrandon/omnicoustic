//! Per-key, per-mic delays.
//!
//! For every string group and every mic but the pickups, the group's
//! geometry is gathered and the rays run ([`rays`]):
//! * mic position: the preset's mic position, turned to (x, z, −y) plus the
//!   wall distance only when string group 0 sets its lid flag
//!   (`soundboard::mic_position`); the group's height gains the wall offset
//!   (at least 1 mm), its centre the wall distance;
//! * per-key delay: the source point for anchor key k is
//!   (width · (k − 21) / 87, depth, height); delay = |source − mic| / sound
//!   speed, linearly interpolated over the anchors for keys 0..127;
//! * base delay: |mic − centre| / sound speed.
//!
//! `compensate` then, when delay compensation is on (output mode 3),
//! subtracts the delay at the group's reference key, the smallest base delay
//! over the mics, and at every key the smallest per-key delay, and scales
//! the per-key delays by stereo width; base delays are scaled too only when
//! the model does not ask to keep them.
//!
//! A note plays its key's delays from the last group plus the model's
//! per-mic curve at the key, shifted by their minimum (`note_delays`). The
//! soundboard (harp) output uses the base delays averaged over the groups
//! (`harp_delays`). Pickup mics (models 10001/10002) get no geometric
//! delays (their per-key tables, times the stereo width, instead); the
//! binaural pair (10010/10011) takes its ears' positions on the head.
use crate::Error;
use dsp::math::lerp;
use library::Instrument;
use library::Preset;
use physics::mic_model::MicModel;

/// Delays in seconds, indexed by active mic.
#[derive(Debug, Clone, PartialEq)]
pub struct MicDelays {
    /// `per_key[key][mic]`, keys 0..128.
    pub per_key: Vec<Vec<f32>>,
    /// Soundboard (harp) output delay per mic.
    pub harp: Vec<f32>,
}

/// A mic's delays in one group.
struct MicRays {
    /// Every mic but the pickups.
    geometric: bool,
    base: f32,
    per_key: Vec<f32>,
}

/// Euclidean distance of two 3-vectors.
fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).fold(0f32, |s, i| (a[i] - b[i]).mul_add(a[i] - b[i], s)).sqrt()
}

/// What [`rays`] needs of a group: width, height and centre each with the
/// lid offset on the last axis, depth, sound speed, key anchors.
#[derive(Debug, Clone, PartialEq)]
pub struct RayGeometry {
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) depth: f32,
    pub(crate) speed: f32,
    pub(crate) centre: [f32; 3],
    pub(crate) anchors: Vec<f32>,
}

/// One mic's rays: delays for keys 0..128, base delay, distance to the
/// centre.
#[derive(Debug, Clone, PartialEq)]
pub struct Rays {
    pub(crate) per_key: Vec<f32>,
    pub(crate) base: f32,
    pub(crate) distance: f32,
}

/// The delays from each anchor key's source point to `mic`,
/// interpolated over keys 0..127 (clamped at the ends), and the base delay
/// from the group's centre.
///
/// # Errors
///
/// Fewer than two key anchors, or key anchors that are not in ascending order.
pub fn rays(g: &RayGeometry, mic: [f32; 3]) -> Result<Rays, Error> {
    let a = &g.anchors;
    if a.len() < 2 {
        return Err("fewer than two key anchors".into());
    }
    if a.windows(2).any(|w| w[1] < w[0]) {
        return Err("key anchors not sorted".into());
    }
    let at: Vec<f32> =
        a.iter().map(|&k| dist([(g.width * (k - 21.0)) / 87.0, g.depth, g.height], mic) / g.speed).collect();
    let n = a.len();
    let per_key = (0..128)
        .map(|i| {
            let x = i as f32;
            if x <= a[0] {
                return at[0];
            }
            if a[n - 1] <= x {
                return at[n - 1];
            }
            let mut j = 1;
            while a[j] < x {
                j += 1;
            }
            let span = a[j] - a[j - 1];
            let t = if span == 0.0 { 1.0 } else { (x - a[j - 1]) / span };
            lerp(at[j - 1], at[j], t)
        })
        .collect();
    let distance = dist(mic, g.centre);
    Ok(Rays { per_key, base: distance / g.speed, distance })
}

/// Delay compensation on one group's mics: with `key` (the group's
/// reference key, when compensation is on in output mode 3) the delay at that key is taken off
/// each mic; then the smallest base delay; then, key by key, the smallest
/// delay over the mics, the rest scaled by `width`. The bases are scaled
/// too unless `keep_base`. Only the geometric mics take part.
fn compensate(mics: &mut [MicRays], key: Option<f32>, width: f32, keep_base: bool) -> Result<(), Error> {
    let on: Vec<usize> = (0..mics.len()).filter(|&i| mics[i].geometric).collect();
    if let Some(key) = key {
        let k = key as i32 as u32 as usize;
        for &i in &on {
            let m = &mut mics[i];
            let d = *m.per_key.get(k).ok_or("compensation key out of range")?;
            for v in &mut m.per_key {
                *v -= d;
            }
            m.base -= d;
        }
    }
    let Some(&first) = on.first() else { return Ok(()) };
    let lo = on.iter().fold(1e10f32, |lo, &i| if lo <= mics[i].base { lo } else { mics[i].base });
    for &i in &on {
        mics[i].base -= lo;
    }
    for k in 0..mics[first].per_key.len() {
        let mut lo = mics[first].per_key[k];
        for &i in &on {
            let v = *mics[i].per_key.get(k).ok_or("per-key delays differ in length")?;
            lo = if lo <= v { lo } else { v };
        }
        for &i in &on {
            let v = &mut mics[i].per_key[k];
            *v = width * (*v - lo);
        }
    }
    if !keep_base {
        for &i in &on {
            mics[i].base *= width;
        }
    }
    Ok(())
}

/// Each mic's base delay averaged over the groups.
fn harp_delays(groups: &[Vec<MicRays>], mics: usize) -> Vec<f32> {
    let r = 1.0 / groups.len() as f32;
    let mut out = vec![0f32; mics];
    for g in groups {
        for (o, m) in out.iter_mut().zip(g) {
            *o = r.mul_add(m.base, *o);
        }
    }
    out
}

/// One key's delays: the last group's delays at the key plus the model curve's components, all raised by their
/// smallest.
fn note_delays(mut d: Vec<f32>, extra: &[f32]) -> Vec<f32> {
    for (m, x) in d.iter_mut().enumerate() {
        *x += extra.get(m).copied().unwrap_or(0.0);
    }
    if let Some(&first) = d.first() {
        let lo = d[1..].iter().fold(first, |lo, &v| if lo <= v { lo } else { v });
        for x in &mut d {
            *x += lo;
        }
    }
    d
}

/// The delays of `active` mics (indices into the preset's mic list).
///
/// # Errors
///
/// A model with no string groups, an active mic the preset does not have, or a group whose delays
/// cannot be compensated (a compensation key beyond the keyboard or per-key delays of different
/// lengths).
pub fn mic_delays(inst: &Instrument, preset: &Preset, active: &[usize]) -> Result<MicDelays, Error> {
    let groups = &inst.soundboard.string_groups;
    let setup = &preset.microphones;
    let (speed, width) = (setup.sound_speed, setup.stereo_width);
    let keep_base = inst.mics.keep_base_delays;
    let mut per_group: Vec<Vec<MicRays>> = Vec::new();
    for g in groups {
        // The plate height gains the wall offset (at least 1 mm), the centre
        // the wall distance itself: hooked on U4 Club (wall distance 0), the
        // trial's rays (0x100590cf8) take height 0.101 and centre height
        // 0.85, so its two mics, level with the centre, get the same base
        // delay to the bit and the harp output reaches both undelayed.
        let (lid, wall) =
            (crate::soundboard::wall_offset(inst, preset), crate::soundboard::wall_distance(inst, preset));
        let centre = g.centre;
        let geometry = RayGeometry {
            width: g.width,
            height: g.height + lid,
            depth: g.depth,
            speed,
            centre: [centre[0], centre[1], centre[2] + wall],
            anchors: g.key_anchors.clone(),
        };
        let mut mics = Vec::new();
        for &i in active {
            let model = crate::mic_setup::model(setup.mics.get(i).ok_or("active mic out of range")?);
            let geometric = !model.is_pickup();
            if !geometric {
                // The pair's per-key delays are model tables over the model's
                // anchors, base delay 0, times the stereo width (the factor
                // that also scales the geometric mics' delays; 1.5 on the
                // Pianet T presets). The tables sit in a nested block in the
                // EP models.
                let (k, v) =
                    (&inst.mics.key_anchors, &inst.mics.pickup_delays[if model == MicModel::PICKUP_1 { 0 } else { 1 }]);
                let per_key = if k.len() == v.len() && !k.is_empty() {
                    (0..128)
                        .map(|key| library::interpolate(k, v, key as f32, library::Boundary::Clamp) * width)
                        .collect()
                } else {
                    vec![0.0; 128]
                };
                mics.push(MicRays { geometric, base: 0.0, per_key });
                continue;
            }
            let pos = crate::soundboard::mic_position(inst, preset, crate::mic_setup::position(setup, i));
            let r = rays(&geometry, pos)?;
            mics.push(MicRays { geometric, base: r.base, per_key: r.per_key });
        }
        let key = crate::mic_setup::delays_compensated(setup).then_some(g.compensation_key);
        compensate(&mut mics, key, width, keep_base)?;
        per_group.push(mics);
    }
    let Some(last) = per_group.last() else { return Err("no string groups".into()) };
    let n = active.len();
    let harp = harp_delays(&per_group, n);
    let per_key = (0..128)
        .map(|k| {
            let d: Vec<f32> = (0..n).map(|m| last[m].per_key[k]).collect();
            let v = inst
                .mics
                .delay_offsets
                .row_at(k as f32)
                .map_err(|error| Error::Curve { what: "mic delay offsets", error })?;
            Ok(note_delays(d, &v))
        })
        .collect::<Result<_, Error>>()?;
    Ok(MicDelays { per_key, harp })
}

/// The mean over the preset's active mics, the pickups (10001/10002) left
/// out, of their distance to the first string group's centre (the mic turned
/// and the centre raised by the wall offset, as for the rays); 1 without
/// such a mic. The loop returns as soon as it
/// has counted a second mic, so only the first two enter the mean (Ph.
/// Schmidt Square Recording: 0.757 from mics at 0.781 and 0.732, its third
/// at 2.35 m left out). Steingraeber Prelude: 0.556565 (mics 0.68593 and
/// 0.42720 from the centre), K2 Basic: 1.049438.
pub fn mean_mic_distance(inst: &Instrument, preset: &Preset) -> f32 {
    let setup = &preset.microphones;
    let Some(g0) = inst.soundboard.string_groups.first() else { return 1.0 };
    let c = g0.centre;
    // The centre moves with the upright's wall distance, as it does for the
    // rays, so the wall distance leaves the mean unchanged (U4 in Hall, 1.55 m:
    // without it the second source lost 1 to 2.5 dB between the partials).
    let lid = crate::soundboard::wall_distance(inst, preset);
    let (mut sum, mut n) = (0.0f32, 0u32);
    for (i, m) in setup.mics.iter().enumerate() {
        let model = crate::mic_setup::model(m);
        if !m.on || !model.renders() || model.is_pickup() {
            continue;
        }
        let p = crate::soundboard::mic_position(inst, preset, crate::mic_setup::position(setup, i));
        sum += dist(p, [c[0], c[1], c[2] + lid]);
        n += 1;
        if n == 2 {
            break;
        }
    }
    if n == 0 { 1.0 } else { sum / n as f32 }
}
