//! Action noises from the instrument's recorded samples: the per-key
//! hammer knock a voice mixes into its own signal, the key-release sound,
//! and the sustain pedal's down / up sounds.
//!
//! Levels: Hammer Noise (linear, default 1) and Key Release Noise (dB,
//! default 0) are parameter defaults; the factory presets do not store
//! them. The pedal sounds' levels are the woosh's (`crate::woosh_config`,
//! from Pedal Noise). The voice render scales the slot sample with the
//! strings by the voice's volume × level gain (the template's `voice_gain`)
//! times a further factor, 1 except for a few model kinds. The sample is the
//! nearest recorded key's. Stereo pedal sounds are summed to mono for the
//! soundboard bus.
//!
//! The key-release sample is the key noise: each voice plays slices of it at
//! note-off (`slice_list`, `physics::key_release`), at the per-key level
//! of `release_level`.
use crate::Error;
use effects::pqresample::resample;
use engine::NoiseSamples;
use library::instrument::SampleSlice;
use library::{Instrument, Sample, SampleKind};

/// Hammer Noise default.
pub(crate) const HAMMER_NOISE: f32 = 1.0;

/// The slices a voice plays: each span (s) with its three-component curve
/// read at 0, 0.5, 1.
pub(crate) fn slice_list(slices: &[SampleSlice]) -> Result<Vec<physics::key_release::Slice>, Error> {
    slices
        .iter()
        .map(|e| {
            let [start, end] = e.span;
            if end < start {
                return Err(Error::Unusable("slice span decreases"));
            }
            let mut points = [[0f32; 3]; 3];
            for (i, x) in [0.0f32, 0.5, 1.0].iter().enumerate() {
                let v = e.shape.row_at(*x).map_err(|error| Error::Curve { what: "slice curve", error })?;
                for k in 0..3 {
                    points[i][k] = v.get(k).copied().unwrap_or(0.0);
                }
            }
            Ok(physics::key_release::Slice { span: (start, end), points })
        })
        .collect()
}

/// The key-release level for MIDI `key`: the model's level at Key Release
/// Noise (dB) plus its per-key curve, gated by the action-noise switch,
/// times the strike level at velocity 32/127 (`level_gain_32`). The random
/// variation is not applied. `worn_db` is the key's Condition term
/// (`physics::key_release::worn`).
pub(crate) fn release_level(
    inst: &Instrument,
    preset: &library::Preset,
    key: u8,
    worn_db: f32,
    level_gain_32: f32,
) -> Result<f32, Error> {
    let noises = &preset.noises;
    let curve = noises
        .key_release_noise_per_key
        .at(key as f32, library::Boundary::Clamp)
        .map_err(|error| Error::Curve { what: "key release noise curve", error })?;
    Ok(physics::key_release::release_level(
        inst.noises.key_release_level,
        noises.key_release_noise + curve,
        worn_db,
        noises.on,
        level_gain_32,
    ))
}

/// A sample at the engine rate, gain applied: the channels summed
/// (`samples`) and kept apart (`channels`, for the stereo pedal samples).
struct Chunk {
    kind: SampleKind,
    key: u32,
    samples: Vec<f32>,
    channels: Vec<Vec<f32>>,
}

fn at_rate(samples: &[Sample], sample_rate: f32) -> Vec<Chunk> {
    let mut out = Vec::new();
    for c in samples {
        if !matches!(
            c.kind,
            SampleKind::HammerKnock | SampleKind::KeyRelease | SampleKind::PedalDown | SampleKind::PedalUp
        ) {
            continue;
        }
        let audio = &c.audio;
        let n = audio.channels.len() as f32;
        let len = audio.frames();
        let gain = c.gain;
        let mono: Vec<f32> = (0..len).map(|i| audio.channels.iter().map(|ch| ch[i]).sum::<f32>() * gain / n).collect();
        let rate = audio.rate as f32;
        let at_rate = |x: Vec<f32>| if rate == sample_rate { x } else { resample(&x, rate, sample_rate) };
        let channels = if matches!(c.kind, SampleKind::PedalDown | SampleKind::PedalUp) {
            audio.channels.iter().map(|ch| at_rate(ch.iter().map(|v| v * gain).collect())).collect()
        } else {
            Vec::new()
        };
        out.push(Chunk { kind: c.kind, key: c.key, samples: at_rate(mono), channels });
    }
    out
}

/// A sample's channels averaged, times its gain, at `sample_rate`.
fn mono(s: &Sample, sample_rate: u32) -> Vec<f32> {
    let (audio, n) = (&s.audio, s.audio.channels.len() as f32);
    let mono: Vec<f32> =
        (0..audio.frames()).map(|i| audio.channels.iter().map(|ch| ch[i]).sum::<f32>() * s.gain / n).collect();
    let rate = audio.rate as f32;
    if rate == sample_rate as f32 { mono } else { resample(&mono, rate, sample_rate as f32) }
}

/// The instrument's first recorded sample of `kind` at `sample_rate`, mono.
pub(crate) fn recorded(samples: &[Sample], kind: SampleKind, sample_rate: u32) -> Option<std::sync::Arc<[f32]>> {
    samples.iter().find(|s| s.kind == kind).map(|s| mono(s, sample_rate).into())
}

/// The recorded onset noises at `sample_rate` as the onset player's bank:
/// one sample for each recorded key. `None` when the instrument has none.
pub(crate) fn onset_bank(samples: &[Sample], sample_rate: u32) -> Option<engine::percussion::Bank> {
    let mut recorded: Vec<(u32, std::sync::Arc<[f32]>)> = samples
        .iter()
        .filter(|s| s.kind == SampleKind::Onset)
        .map(|s| (s.key, std::sync::Arc::from(mono(s, sample_rate))))
        .collect();
    recorded.sort_by_key(|(k, _)| *k);
    recorded.dedup_by_key(|(k, _)| *k);
    (!recorded.is_empty()).then(|| engine::percussion::Bank {
        keys: recorded.iter().map(|(k, _)| *k).collect(),
        variants: recorded.into_iter().map(|(_, x)| vec![x]).collect(),
    })
}

/// The instrument's action noises at `sample_rate`. `None` when it has no
/// hammer knock, key release or pedal samples.
pub(crate) fn noise_samples(
    samples: &[Sample],
    sample_rate: u32,
    release_slices: &[physics::key_release::Slice],
) -> Option<NoiseSamples> {
    let chunks = at_rate(samples, sample_rate as f32);
    if chunks.is_empty() {
        return None;
    }
    let mut n = NoiseSamples { hammer_gain: HAMMER_NOISE, ..Default::default() };
    for c in chunks {
        match c.kind {
            SampleKind::HammerKnock => n.percussion.push((c.key.min(127) as u8, c.samples)),
            SampleKind::KeyRelease if n.key_release.is_none() && !release_slices.is_empty() => {
                n.key_release = Some(engine::KeyReleaseNoise { samples: c.samples, slices: release_slices.to_vec() });
            }
            SampleKind::PedalDown if n.pedal_down.is_none() => n.pedal_down = Some(c.channels),
            SampleKind::PedalUp if n.pedal_up.is_none() => n.pedal_up = Some(c.channels),
            _ => {}
        }
    }
    n.percussion.sort_by_key(|(k, _)| *k);
    Some(n)
}

/// The binaural head's response (which must hold six channels): the
/// instrument's first head sample at its own rate, each channel times the
/// sample's gain. `None` without one.
///
/// # Errors
///
/// [`Error::HeadChannels`] when the head sample does not hold six channels.
pub fn head_response(samples: &[Sample]) -> Result<Option<(f32, Vec<Vec<f32>>)>, Error> {
    let Some(c) = samples.iter().find(|c| c.kind == SampleKind::Head) else { return Ok(None) };
    if c.audio.channels.len() != 6 {
        return Err(Error::HeadChannels(c.audio.channels.len()));
    }
    let gain = c.gain;
    Ok(Some((c.audio.rate as f32, c.audio.channels.iter().map(|ch| ch.iter().map(|v| v * gain).collect()).collect())))
}

/// The sampled excitation: the instrument's first excitation sample,
/// channel 0 times its gain, at its own rate. Only the K2 carries one.
pub(crate) fn excitation_waveform(samples: &[Sample]) -> Option<(f32, Vec<f32>)> {
    first_mono(samples, SampleKind::Excitation)
}

/// The rattle pedal's grain sample, as [`excitation_waveform`] reads the
/// excitation. I. Besendorfer and the Steinway B carry one.
pub(crate) fn rattle_sample(samples: &[Sample]) -> Option<(f32, Vec<f32>)> {
    first_mono(samples, SampleKind::Rattle)
}

/// The instrument's first sample of `kind`: channel 0 times its gain, at
/// its own rate.
fn first_mono(samples: &[Sample], kind: SampleKind) -> Option<(f32, Vec<f32>)> {
    let c = samples.iter().find(|c| c.kind == kind)?;
    let w = c.audio.channels.first().map(|ch| ch.iter().map(|v| v * c.gain).collect()).unwrap_or_default();
    Some((c.audio.rate as f32, w))
}
