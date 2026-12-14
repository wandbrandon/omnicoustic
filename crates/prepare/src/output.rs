//! The output chain: the active mics through the final mixer, the global
//! gain, the peak limiter, the per-key mic delays, the soundboard impulses,
//! the mic mix and the effect slots; the engine configuration.
use crate::Error;
use crate::{mic_setup, polynet, soundboard};
use effects::final_mixer::{Bus as MixerBus, FinalMixerConfig};
use effects::microphones::{active_mics, master_gain_db};
use effects::peak_limiter::PeakLimiterConfig;
use engine::{Config, OutputConfig, SoundboardConfig};
use library::preset::LevelMode;
use library::{Instrument, Preset};
use std::sync::Arc;

/// Full-scale guard on the device output, after the peak limiter.
pub fn safety_clamp(x: f32) -> f32 {
    x.clamp(-1., 1.)
}

/// The Max Polyphony host option when none is given (the original makes it
/// a user preference, `voices` in its prefs file).
pub const DEFAULT_POLYPHONY: usize = 96;

/// The engine configuration for `polyphony` voices (soft polyphony); the voice slots leave room for the voices still
/// fading out after a steal.
///
/// # Errors
///
/// A `sample_rate` the engine does not support, or a polyphony that leaves no voice slots; see
/// [`engine::Config::new`].
pub fn engine_config(sample_rate: u32, max_modes: usize, polyphony: usize) -> Result<Config, Error> {
    Ok(Config {
        polyphony,
        max_modes: max_modes.max(1),
        queue_capacity: 4096,
        threads: 0,
        priority: engine::Priority::default(),
        ..Config::new(sample_rate, (polyphony + 32).max(128), 4096)?
    })
}

/// The output chain of `preset`: its active mics routed by the final mixer
/// to the buses, the global output gain (preset Post Effect Gain + the
/// model's gain selected by the output mode + the preset's output level, in
/// dB), the peak limiter with the model's shelf and order, and the per-key
/// mic delays of [`polynet::mic_delays`]. Not applied: mic level
/// compensation and the binaural head (mode 4).
/// The room reverb is left off; [`room::room_setup`] builds it from the
/// plugin's room definitions and [`room::RoomSetup::config`] fills
/// `reverb`.
pub(crate) fn output_config(inst: &Instrument, preset: &Preset, sample_rate: u32) -> Result<OutputConfig, Error> {
    let setup = &preset.microphones;
    let mics = mic_setup::mixer_mics(setup);
    let active = active_mics(&mics, 0, effects::microphones::Pickups::Allowed);
    if active.is_empty() {
        return Err("preset has no active microphone".into());
    }
    let out = &preset.output;
    // The level mode selects the instrument's output gain.
    let gain = match out.level_mode {
        LevelMode::Power => 0,
        LevelMode::Decibels => 1,
    };
    let gain_db = master_gain_db(out.volume_db, out.post_effect_gain_db, inst.output.gain_db, gain, true)?;
    let delays = polynet::mic_delays(inst, preset, &active)?;
    let channels = 2;
    let limiter = &out.limiter;
    Ok(OutputConfig {
        mixer: FinalMixerConfig {
            sample_rate: sample_rate as f32,
            block_size: 256,
            buses: Some(setup.buses.iter().map(|b| MixerBus { gain_db: b.volume_db, pan: b.pan, channels }).collect()),
            sends: active.iter().map(|&i| mics[i].sends.clone()).collect(),
            outputs: channels,
        },
        gain_db,
        level: 1.0,
        limiter: PeakLimiterConfig::from_preset(
            sample_rate as f32,
            channels,
            limiter.on as u32,
            limiter.sharpness,
            limiter.threshold_db,
            limiter.gain_db,
            inst.output.limiter_shelf,
            inst.output.limiter_order,
        ),
        reverb: None,
        mic_delays: Some(engine::MicDelayConfig { per_key: Arc::new(delays.per_key), harp: delays.harp }),
        soundboard: None,
        harp_spatap: None,
        effects: effects_config(inst, preset),
        mic_mix: None,
    })
}

/// The soundboard impulses of `preset`'s active mics for
/// [`OutputConfig::soundboard`], with notes on stand-ins (see
/// [`soundboard`]). Takes a fraction of a second per distinct string group.
/// `head` is the package's binaural head response (for the Binaural pair).
pub(crate) fn soundboard_config(
    inst: &Instrument,
    preset: &Preset,
    sample_rate: u32,
    head: Option<&soundboard::HeadSample>,
) -> Result<SoundboardSetup, Error> {
    let setup = &preset.microphones;
    let active = active_mics(&mic_setup::mixer_mics(setup), 0, effects::microphones::Pickups::Allowed);
    let r = soundboard::group_impulses(inst, preset, &active, sample_rate as f32, head)?;
    let mut gains =
        (0..128).map(|k| soundboard::group_gains(inst, preset, k as f32)).collect::<Result<Vec<_>, Error>>()?;
    // The harp gain over the note records, one per playable key.
    let keys = crate::note::reference_note::playable_keys(inst, preset);
    let per_key: Vec<Vec<f32>> = keys.iter().map(|&k| gains[k as usize].clone()).collect();
    gains.push(vec![
        soundboard::harp_gain(
            &per_key,
            if inst.soundboard.harp_first_group_only {
                crate::soundboard::Summed::FirstOfEachNote
            } else {
                crate::soundboard::Summed::Every
            },
            r.groups.len()
        );
        r.groups.len()
    ]);
    // With only pickups (10001/10002) active the polynet output carries none
    // of the harp; the harp reaches the mics directly and through the pickup
    // reverb convolver, i.e. through the pickup response once. Here it goes
    // through the groups and skips the direct share.
    let pickups_only = !active.is_empty()
        && active.iter().all(|&i| setup.mics.get(i).is_some_and(|m| mic_setup::model(m).is_pickup()));
    Ok(SoundboardSetup {
        config: Arc::new(SoundboardConfig { impulses: r.groups, gains, harp_direct: !pickups_only }),
        mic_gains: r.gains,
        notes: r.notes,
    })
}

/// The harp output diffusion, style "ultra" per active mic at
/// `0.04 / max(mic gain, 1)` seconds (the soundboard's mic gains, 1 without
/// them) and seed `ULTRA_SEED` + mic; `None` when the model turns diffusion off.
pub(crate) fn harp_spatap(
    inst: &Instrument,
    preset: &Preset,
    mic_gains: Option<&[f32]>,
    sample_rate: u32,
) -> Option<Arc<Vec<physics::spatap::Filter>>> {
    use physics::spatap as sp;
    if inst.diffusion.off {
        return None;
    }
    let active = active_mics(&mic_setup::mixer_mics(&preset.microphones), 0, effects::microphones::Pickups::Allowed);
    let filters = (0..active.len())
        .map(|m| {
            let v = mic_gains.and_then(|g| g.get(m).copied()).unwrap_or(1.0).max(1.0);
            sp::design(&sp::Style::ultra(0.04 / v), sample_rate as f32, sp::ULTRA_SEED + m as u32)
        })
        .collect();
    Some(Arc::new(filters))
}

/// The polynet's soundboard stage and the mic gains it
/// hands to the room stage.
pub(crate) struct SoundboardSetup {
    pub(crate) config: Arc<SoundboardConfig>,
    pub(crate) mic_gains: Vec<f32>,
    pub(crate) notes: Vec<String>,
}

/// The three effect slots (effect, switch, sync flag, sync mode and the
/// effect's settings), and the instrument's wah. `None` when every slot is
/// empty.
fn effects_config(inst: &Instrument, preset: &Preset) -> Option<engine::EffectsConfig> {
    use effects::EffectKind;
    use effects::chain::SlotConfig;
    let slots: Vec<SlotConfig> = preset
        .effects
        .iter()
        .map(|s| {
            let mut slot = SlotConfig::new(effect_kind(&s.effect), s.on, effect_settings(&s.effect));
            if s.tempo_sync {
                slot.tempo_sync = effects::tempo::NoteValue::from_mode(s.tempo_division as i32);
            }
            slot
        })
        .collect();
    if slots.iter().all(|s| s.kind == EffectKind::None) {
        return None;
    }
    let w = &inst.wah;
    let wah = effects::WahModel {
        bandpass_gain_db: w.bandpass_db,
        bandwidth: w.bandwidth,
        lowpass_gain_db: w.lowpass_db,
        env_attack_s: w.envelope_attack,
        env_release_s: w.envelope_release,
        freq_min_hz: w.frequency_min,
        freq_max_hz: w.frequency_max,
        env_range_db: w.envelope_range_db,
    };
    Some(engine::EffectsConfig { slots, wah })
}

/// The effect kind a slot holds.
fn effect_kind(e: &library::preset::Effect) -> effects::EffectKind {
    use effects::EffectKind as K;
    use library::preset::Effect;
    match e {
        Effect::None => K::None,
        Effect::Tremolo(_) => K::Tremolo,
        Effect::Wah(_) => K::Wah,
        Effect::Chorus(_) => K::Chorus,
        Effect::Flanger(_) => K::ChorusB,
        Effect::Fuzz(_) => K::Fuzz,
        Effect::Delay(_) => K::Delay,
        Effect::Amp(_) => K::ComboAmp,
        Effect::Compressor(_) => K::Compressor,
        Effect::Equalizer(_) => K::ParametricEq,
        Effect::Phaser(_) => K::Phaser,
        Effect::Compressor2(_) => K::Compressor2,
    }
}

/// An effect's settings in the order its `effects::AudioEffect::prepare`
/// reads them; a switch is 1 when on.
fn effect_settings(e: &library::preset::Effect) -> Vec<f32> {
    use library::preset::Effect;
    let switch = |on: bool| if on { 1.0 } else { 0.0 };
    match e {
        Effect::None => Vec::new(),
        Effect::Tremolo(t) => vec![0.0, t.rate_hz, t.depth_db, switch(t.mono), t.shape, t.skew],
        Effect::Wah(w) => vec![w.pedal, w.mix, w.rate_hz, w.depth, w.threshold_db],
        Effect::Chorus(c) => vec![0.0, c.mix, c.rate_hz, c.depth, c.stereo],
        Effect::Flanger(f) => vec![0.0, f.mix, f.rate_hz, f.depth, f.stereo, f.delay_ms, f.feedback],
        Effect::Fuzz(f) => vec![0.0, f.mix, f.level_db, f.drive],
        Effect::Delay(d) => {
            vec![0.0, d.mix, switch(d.polarity_inverted), 0.0, d.tone, d.time_ms, d.feedback, switch(d.ping_pong)]
        }
        Effect::Amp(a) => vec![0.0, a.mix, 0.0, a.drive_db, a.bass, a.middle, a.treble],
        Effect::Compressor(c) => {
            vec![0.0, c.mix, c.ratio, c.makeup_db, c.threshold_db, c.attack_ms, c.release_ms, c.knee_db]
        }
        Effect::Compressor2(c) => vec![0.0, c.mix, c.ratio, c.makeup_db, c.threshold_db, c.attack_ms, c.release_ms],
        // Four values per band from the second (frequency, gain, Q, filter), then the bands' switches.
        Effect::Equalizer(eq) => std::iter::once(0.0)
            .chain(eq.bands.iter().flat_map(|b| [b.frequency_hz, b.gain_db, b.q, b.filter as f32]))
            .chain(eq.bands.iter().map(|b| switch(b.on)))
            .collect(),
        Effect::Phaser(p) => vec![p.pedal, p.mix, p.rate_hz, p.intensity, p.spread, p.stages as f32, p.feedback],
    }
}
