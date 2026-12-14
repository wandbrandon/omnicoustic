//! The sympathetic-string / soundboard network over the prepared keys, and
//! its HarpReverb.
use crate::Error;
use crate::guitar::guitar_setup;
use crate::note::resonance::{harp_data, key_resonance};
use crate::{damper_woosh, note};
use engine::{HarpSetup, VoiceBank};
use library::{Boundary, Instrument, InstrumentKind, Preset};
use physics::harp_description::HarpKey;

/// A bank's sympathetic-string / soundboard network (`harp_setup`).
#[derive(Debug, Clone)]
pub struct BuiltHarp {
    pub setup: HarpSetup,
    /// Why it has no HarpReverb although it may need one.
    pub reverb_note: Option<String>,
}

/// Frames per harp update: only sets the harp's rate slew per update.
const HARP_UPDATE_FRAMES: u32 = 64;

/// The harp stage of `preset` over the prepared keys, with why the
/// HarpReverb is missing when its inputs are incomplete. `damping` holds
/// the prepared keys' damping times.
pub(crate) fn harp_setup(
    inst: &Instrument,
    preset: &Preset,
    keys: &[(u8, HarpKey)],
    bank: &VoiceBank,
    damping: &[f32],
    sample_rate: u32,
) -> Result<(HarpSetup, Option<String>), Error> {
    let data = harp_data(inst, preset);
    let list: Vec<HarpKey> = keys.iter().map(|(_, k)| k.clone()).collect();
    let description = data.describe(&list, sample_rate as f32, HARP_UPDATE_FRAMES)?;
    let mut strings = vec![None; 128];
    let mut sends = vec![[0f32; 3]; 128];
    let mut has_damper = vec![true; 128];
    let mut reverb_sends: Result<Vec<f32>, Error> = Ok(vec![0f32; 128]);
    for (j, (key, _)) in keys.iter().enumerate() {
        let r = key_resonance(inst, preset, *key as u32)?;
        strings[*key as usize] = Some(j);
        sends[*key as usize] = [r.sympathetic_send, r.second_sympathetic_send?, r.duplex_send?];
        if let Ok(v) = reverb_sends.as_mut() {
            match r.reverb_send {
                Ok(d) => v[*key as usize] = d,
                Err(e) => reverb_sends = Err(e.during("reverb send")),
            }
        }
    }
    for k in 0..128u8 {
        has_damper[k as usize] = bank.key_params(k).damper.has_damper;
    }
    let sending = sends.iter().flatten().any(|s| *s != 0.0);
    let mut setup = HarpSetup {
        description,
        damper_curve: (data.damper_curve.knots.clone(), data.damper_curve.values.clone()),
        strings,
        sends,
        has_damper,
        floor_held: data.floor_held,
        guitar: data.is_guitar.then(|| guitar_setup(inst, preset)),
        hand_noises: data
            .is_guitar
            .then(|| crate::guitar::hand_noises(inst, preset, sample_rate, HARP_UPDATE_FRAMES))
            .flatten(),
        reverb: None,
        woosh: None,
    };
    let mut notes = Vec::new();
    // The network runs only when a key sends into it (0x100055428 sets its
    // run flag, harp +0x10c, for a nonzero sympathetic, second sympathetic
    // or duplex send; 0x100120244 runs it, the woosh and thumps with it, on
    // that flag alone, and the HarpReverb on its own flag, +0x10d): without
    // sends the network has no input and the woosh is never heard (SK-EX
    // with Strings Pad's pad layer, at Sympathetic and Duplex Resonance 0,
    // stays silent under its pedals; the trial's layer idles 0.5 s after
    // each pedal event).
    if sending {
        match damper_woosh::setup(inst, preset, sample_rate, HARP_UPDATE_FRAMES) {
            Ok(w) => setup.woosh = w,
            Err(e) => notes.push(format!("damper woosh not built: {e}")),
        }
    }
    match reverb_sends.and_then(|d| harp_reverb(inst, preset, d, damping, sample_rate)) {
        Ok(r) => setup.reverb = r,
        Err(e) => notes.push(format!("harp reverb not built: {e}")),
    }
    Ok((setup, if notes.is_empty() { None } else { Some(notes.join("; ")) }))
}

/// The HarpReverb (see `effects::harp_reverb`), or `None` when no key sends
/// to it. Its level = min(mean impedance level, 1) over the 88 keys
/// 21..=108, each key's level being preset Impedance × its per-key curve at
/// the key under the condition term
/// ([`physics::resonance::impedance_level`]). The pedal smoother's kernel
/// ([`physics::pedal_smoother`]) takes the model's window and decay curve at
/// max(1e-4, mean damping time) over `damping`.
fn harp_reverb(
    inst: &Instrument,
    preset: &Preset,
    sends: Vec<f32>,
    damping: &[f32],
    sample_rate: u32,
) -> Result<Option<engine::HarpReverbSetup>, Error> {
    use effects::harp_reverb::{HarpReverbChannel, HarpReverbParams, PREDELAY_SPREAD};
    if sends.iter().all(|d| *d == 0.0) {
        return Ok(None);
    }
    let r = &inst.harp_reverb;
    let channels = r
        .comb_delays
        .iter()
        .zip(PREDELAY_SPREAD)
        .map(|(delays, spread)| HarpReverbChannel { comb_delays: delays.clone(), predelay: r.predelay + 0.01 * spread })
        .collect();
    let params = HarpReverbParams {
        sample_rate: sample_rate as f32,
        decay_time: r.decay_time,
        allpass_gains: r.allpass_gains.clone(),
        allpass_delays: r.allpass_delays.clone(),
        fir_taps_44k: r.fir_taps_44k,
        cutoff: r.cutoff,
        channels,
    };
    let impedance = preset.soundboard.impedance;
    let condition = note::condition(preset);
    let struck_bars = inst.kind == InstrumentKind::StruckBars;
    // The mean over the instrument's note records, one per playable key.
    let keys = crate::note::reference_note::playable_keys(inst, preset);
    let mut level = 0.0;
    for &key in &keys {
        let x = key as f32;
        let curve = preset
            .soundboard
            .impedance_per_key
            .at(x, Boundary::Clamp)
            .map_err(|error| Error::Curve { what: "impedance per key", error })?;
        level += physics::resonance::impedance_level(impedance, curve, x, condition, struck_bars);
    }
    let level = if keys.is_empty() { 1.0 } else { (level / keys.len() as f32).min(1.0) };
    let harp_return = crate::note::resonance::harp_reverb_return(inst);
    if damping.is_empty() {
        return Err("no damping times".into());
    }
    let release_time = (damping.iter().sum::<f32>() / damping.len() as f32).max(1e-4);
    let rate = sample_rate as f32;
    let decay = physics::pedal_smoother::decay(
        rate,
        inst.woosh
            .smoother_decay
            .at(release_time, Boundary::Clamp)
            .map_err(|error| Error::Curve { what: "pedal smoother decay", error })?,
    );
    let smoother = physics::pedal_smoother::Kernel::new(
        decay,
        physics::pedal_smoother::length(rate, inst.woosh.smoother_window),
        HARP_UPDATE_FRAMES as usize,
    );
    let points = |c: &library::Curve| (c.knots.clone(), c.values.clone());
    Ok(Some(engine::HarpReverbSetup {
        params,
        sends,
        harp_return,
        input_curve: points(&r.input),
        feedback_curve: points(&r.feedback),
        level,
        smoother,
        measured_keys: keys.to_vec(),
    }))
}
