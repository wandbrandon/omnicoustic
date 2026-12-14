//! The damper-woosh synth's data: the noise burst played when dampers move.
//!
//! * Level = L · 10^(N/20), with N the Pedal Noise in dB and L the
//!   instrument's level; 0 when Action Noises is off or N ≤ −90 dB.
//! * Noise table: 22272 draws of the engine's xorshift128 (seed 2468, three
//!   LCG steps) minus 0.5, through the model's equalizer at 44.1 kHz,
//!   resampled to the engine rate (quality 10), cut to whole blocks; the
//!   last ceil(0.05 s / block) blocks fade linearly into the table's start,
//!   where the loop resumes.
//! * Weights: over the keys the preset plays (the Keyboard Range switch
//!   included), damped keys take the model's weight curve at the key, then
//!   all are scaled to mean 1. The level follows their count (K2 Basic, 71
//!   keys up to its last damper against the model grid's 83: 1.4 dB
//!   quieter, as the trial's pedal is).
//! * Envelope drive offset = (40 − Dynamics) / 4; range = 20·log10(max(count
//!   / max weight, 1.1)), with count the number of damped keys; the output
//!   and input scales are count / 545 and 545 / count.
//! * The process gain x is the celeste factor at the pedal's position (R·K up)
//!   (Reversed Celeste times the celeste amount; see `woosh_config`), 0
//!   unless Reversed Celeste is set. It raises the envelope's drive and
//!   switches on the synth's celeste equalizer, whose master gain is
//!   10^(2x·G/20) with G the model's gain in dB.
use crate::Error;
use dsp::math::db_to_gain;
use effects::eq::{BandKind, BandSpec, EqSpec};
use engine::damper_woosh::DamperWooshSetup;
use library::{EqBand, Instrument, SampleKind};

/// Samples of the table before resampling.
const RAW_LEN: usize = 22272;
/// Rate the table is equalised at.
const RAW_RATE: f32 = 44100.0;
/// Seed of the table's generator.
const SEED: u32 = 0x9a4;

/// The noise table at `rate`, `block`-aligned, and its loop start.
pub(crate) fn table(bands: &[EqBand], rate: f32, block: usize) -> Result<(Vec<f32>, usize), Error> {
    use effects::eq::{BandKind, BandSpec, EqSpec, ParametricEq};
    let mut rng = dsp::rng::Xorshift128::seeded(SEED);
    let noise: Vec<f32> = Vec::from_fn(RAW_LEN, |_| rng.centred());
    let mut eq = ParametricEq::new(RAW_RATE, 1);
    let spec = EqSpec {
        master_gain: 1.0,
        bands: bands
            .iter()
            .map(|b| BandSpec::new(BandKind::from_stored(b.kind), b.frequency, b.gain_db, b.q))
            .collect(),
        zero_gain_without_gain_control: false,
    };
    eq.configure(RAW_RATE, 1, &spec, effects::eq::Ramp::Jump);
    let mut buf = vec![noise];
    eq.process(&mut buf);
    let x = buf.pop().unwrap_or_default();
    // The quality-10 resampler (zero-padded output), cut to whole blocks.
    let mut y = effects::pqresample::resample(&x, RAW_RATE, rate);
    y.truncate(y.len() / block * block);
    let fade = (block + (rate * 0.05) as usize - 1) / block * block;
    if fade > y.len() {
        return Err("damper woosh table shorter than its cross-fade".into());
    }
    let n = y.len();
    for i in 0..fade {
        let r = i as f32 / fade as f32;
        y[n - fade + i] = (1.0 - r) * y[n - fade + i] + y[i] * r;
    }
    Ok((y, fade))
}

/// The synth's data, or `None` when the model does not use it or its level
/// is 0.
pub(crate) fn setup(
    inst: &Instrument,
    preset: &library::Preset,
    sample_rate: u32,
    block: u32,
) -> Result<Option<DamperWooshSetup>, Error> {
    let woosh = &inst.woosh;
    if !woosh.synthesized {
        return Ok(None);
    }
    let db = preset.noises.pedal_noise;
    if !preset.noises.on || db <= -90.0 {
        return Ok(None);
    }
    let level = woosh.levels[0] * db_to_gain(db);
    if level == 0.0 {
        return Ok(None);
    }
    let rate = sample_rate as f32;
    let (table, loop_start) = table(&woosh.equalizer, rate, block as usize)?;
    let last = physics::lifecycle::last_damper_override(preset.dampers.last_damper);
    let model_last = inst.dampers.last_damper;
    let mut weights = vec![0f32; 128];
    let (mut count, mut sum) = (0f32, 0f32);
    for k in crate::note::reference_note::playable_keys(inst, preset) {
        let x = k as f32;
        if !physics::lifecycle::has_damper(x, last, model_last) {
            continue;
        }
        let w = woosh
            .key_weight
            .at(x, library::Boundary::Clamp)
            .map_err(|error| Error::Curve { what: "damper woosh key weight", error })?;
        count += 1.0;
        sum += w;
        if (k as usize) < weights.len() {
            weights[k as usize] = w;
        }
    }
    if sum > 0.0 {
        let s = count / sum;
        for w in &mut weights {
            *w *= s;
        }
    }
    let peak = weights.iter().fold(0f32, |p, w| if w.abs() <= p { p } else { w.abs() });
    let sends = inst.string_network.woosh_sends;
    let out_scale = count / 545.0;
    let celeste = crate::note::celeste(preset);
    let celeste_bands: Vec<[f32; 4]> =
        inst.celeste.equalizer.iter().map(|b| [b.frequency, b.gain_db, b.q, b.kind]).collect();
    Ok(Some(DamperWooshSetup {
        level,
        table: table.into(),
        loop_start,
        weights,
        block_seconds: block as f32 / rate,
        base: woosh.base,
        dynamics: (40.0 - preset.dynamics.range_db) * 0.25,
        range: dsp::math::gain_to_db((count / peak).max(1.1)),
        gain_scale: woosh.gain_scale,
        out_scale,
        in_scale: 1.0 / out_scale,
        celeste,
        celeste_eq: (!celeste_bands.is_empty()).then(|| {
            let bands = celeste_bands
                .iter()
                .map(|&[f, g, q, kind]| BandSpec::new(BandKind::from_stored(kind), f, g, q))
                .collect();
            (EqSpec { master_gain: 1.0, bands, zero_gain_without_gain_control: false }, woosh.celeste_depth_db)
        }),
        to_output: sends[0],
        to_reverb: sends[1],
        // From the model's recipes, or recorded where it has none (the
        // trial's thump player holds the SK-EX's and YC5's recordings).
        thumps: [(0, SampleKind::PressThump), (1, SampleKind::ReleaseThump)].map(|(d, kind)| {
            crate::percussion::first_sample(&woosh.thumps[d], sample_rate)
                .or_else(|| crate::noises::recorded(&inst.samples, kind, sample_rate))
        }),
        // Pedal Noise scales the knock heard directly as it scales `level`,
        // which the share into the network rides on.
        thump_gains: woosh.thump_gains.map(|[to_network, to_output]| [to_network, to_output * db_to_gain(db)]),
    }))
}
