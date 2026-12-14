//! Inputs of the resonance stage: per-key send levels and blooming, and the
//! harp's model and preset fields. Arithmetic:
//! `physics::{resonance, harp_description}`.
use crate::Error;
use crate::note::CurveRead;
use library::{Boundary, Curve, Instrument, InstrumentKind, Preset};
use physics::harp_description::{HarpInputs, HarpKey, describe};
use physics::resonance::{self as rs, ResonanceSends, SendInputs};
use physics::soundboard::HarpDescription;

/// Resonance fields of one key.
#[derive(Debug)]
pub struct KeyResonance {
    pub(crate) sympathetic_send: f32,
    /// `Result` for the instrument's callers; always `Ok`.
    pub(crate) duplex_send: Result<f32, Error>,
    pub(crate) second_sympathetic_send: Result<f32, Error>,
    pub(crate) reverb_send: Result<f32, Error>,
}

/// The resonance fields of MIDI key `key`.
///
/// # Errors
///
/// A preset curve that cannot be read at the key, a model key grid that is unusable, or a per-key
/// send list shorter than the grid ([`Error::ShorterThanGrid`]).
pub fn key_resonance(inst: &Instrument, preset: &Preset, key: u32) -> Result<KeyResonance, Error> {
    let x = key as f32;
    let c = crate::note::condition(preset);
    let s = &preset.strings;
    let sym = rs::sympathetic_level(
        s.sympathetic_resonance,
        s.sympathetic_resonance_per_key.clamped(x, "sympathetic resonance")?,
        x,
        c,
        inst.kind == InstrumentKind::StruckBars,
    );
    let dup = rs::duplex_level(s.duplex_resonance, s.duplex_resonance_per_key.clamped(x, "duplex scale")?, x, c);
    // Interpolation weight of the key within the model's key list.
    let w = rs::key_weight(&inst.keys.grid, x).ok_or("key grid unusable")?;
    // A per-grid-key list interpolated at that weight.
    let lerp = |v: &[f32], what: &'static str| rs::key_lerp(v, w).ok_or(Error::ShorterThanGrid(what));
    let net = &inst.string_network;
    let sends = ResonanceSends::new(SendInputs {
        sympathetic: sym,
        duplex: dup,
        sympathetic_weight: lerp(&net.sympathetic_send, "sympathetic send")?,
        duplex_weight: lerp(&net.duplex_send, "duplex send")?,
        second_sympathetic_weight: lerp(&net.second_sympathetic_send, "second sympathetic send")?,
        reverb_weight: eval(&net.reverb_send, x),
        send_gate: net.norm,
    });
    Ok(KeyResonance {
        sympathetic_send: sends.sympathetic_send,
        duplex_send: Ok(sends.duplex_send),
        second_sympathetic_send: Ok(sends.second_sympathetic_send),
        reverb_send: Ok(sends.reverb_send),
    })
}

/// Component `c` of a curve at `x`, clamped; NaN when the curve can't be
/// read there.
fn eval_c(curve: &Curve, x: f32, c: usize) -> f32 {
    if curve.components() == 1 {
        return curve.at(x, Boundary::Clamp).unwrap_or(f32::NAN);
    }
    curve.row_at(x).map_or(f32::NAN, |v| v[c])
}

fn eval(curve: &Curve, x: f32) -> f32 {
    eval_c(curve, x, 0)
}

/// The harp reverb send at key 127: the harp output's share of the reverb
/// input.
pub fn harp_reverb_return(inst: &Instrument) -> f32 {
    eval(&inst.string_network.reverb_send, 127.0)
}

/// Everything the harp stage needs from the model and preset, prepared.
#[derive(Debug)]
pub struct HarpData {
    pub(crate) rows: Vec<u32>,
    pub(crate) band: f32,
    pub(crate) norm: f32,
    pub(crate) spread: f32,
    pub(crate) spread_cap: f32,
    pub(crate) copy_lo: f32,
    pub(crate) copy_hi: f32,
    pub(crate) copy_scale: f32,
    pub(crate) copy_level: f32,
    pub(crate) jitter: f32,
    pub(crate) phase_scale: f32,
    pub(crate) rate_step: f32,
    pub(crate) instrument_level: f32,
    pub(crate) is_guitar: bool,
    /// A harp or a guitar. The network's pedal floor is then held at 1, so
    /// its strings ring whatever the sustain pedal does.
    pub(crate) floor_held: bool,
    curves: [Curve; 11],
    /// Damper → lift factor.
    pub(crate) damper_curve: Curve,
}

pub fn harp_data(inst: &Instrument, preset: &Preset) -> HarpData {
    let net = &inst.string_network;
    let kind = inst.kind;
    HarpData {
        rows: net.rows.clone(),
        band: net.band,
        norm: net.norm,
        spread: net.spread,
        spread_cap: net.spread_cap,
        copy_lo: net.copy_low,
        copy_hi: net.copy_high,
        copy_scale: net.copy_scale,
        copy_level: net.copy_level,
        jitter: net.jitter,
        phase_scale: net.phase_scale,
        rate_step: net.rate_step,
        instrument_level: net.instrument_level,
        is_guitar: kind.is_guitar(),
        floor_held: kind == InstrumentKind::Harp || kind.is_guitar(),
        curves: [
            net.rate_damped.clone(),
            net.rate_free.clone(),
            net.copy.clone(),
            net.level_group_0.clone(),
            net.level_group_1.clone(),
            net.level_copies.clone(),
            preset.strings.resonance_duration.clone(),
            preset.strings.resonance_equalizer.clone(),
            net.entries.clone(),
            net.weight.clone(),
            net.string_level.clone(),
        ],
        damper_curve: net.damper.clone(),
    }
}

impl HarpData {
    /// The harp description over `keys`.
    ///
    /// # Errors
    ///
    /// A harp description that fails for these keys ([`Error::HarpDescription`]).
    pub fn describe(&self, keys: &[HarpKey], sample_rate: f32, update_frames: u32) -> Result<HarpDescription, Error> {
        let c = &self.curves;
        let pair = |k: usize| move |f: f32| [eval_c(&c[k], f, 0), eval_c(&c[k], f, 1)];
        let one = |k: usize| move |f: f32| eval(&c[k], f);
        let (r0, r1) = (pair(0), pair(1));
        let (copy, l0, l1, lc, dur, eq, ent, w, sl) =
            (one(2), one(3), one(4), one(5), one(6), one(7), one(8), one(9), one(10));
        let h = HarpInputs {
            rows: &self.rows,
            band: self.band,
            norm: self.norm,
            spread: self.spread,
            spread_cap: self.spread_cap,
            copy_lo: self.copy_lo,
            copy_hi: self.copy_hi,
            copy_scale: self.copy_scale,
            copy_level: self.copy_level,
            jitter: self.jitter,
            phase_scale: self.phase_scale,
            rate_step: self.rate_step,
            amplitude_scale: self.instrument_level / sample_rate,
            update_frames,
            sample_rate,
            is_guitar: self.is_guitar,
            rate_curve_damped: &r0,
            rate_curve_free: &r1,
            copy_curve: &copy,
            level_group0: &l0,
            level_group1: &l1,
            level_copies: &lc,
            duration: &dur,
            equalizer: &eq,
            entries: &ent,
            weight: &w,
            string_level: &sl,
        };
        describe(keys, &h).map_err(|source| Error::HarpDescription { stage: "harp description", source })
    }
}
