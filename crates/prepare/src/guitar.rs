//! The guitar driver's settings and the string event's inputs.
use crate::percussion;
use library::preset::{DiatonicSwitch, GuitarLegato};
use library::{Boundary, Instrument, Preset};
use std::sync::Arc;

/// The guitar string event's inputs, or `None` when it isn't armed: see [`percussion::StringEvent`].
pub(crate) fn string_event(inst: &Instrument, preset: &Preset) -> Option<percussion::StringEvent> {
    let guitar = inst.kind.is_guitar();
    if !(guitar || preset.guitar.diatonic_switch == DiatonicSwitch::Keyswitches) {
        return None;
    }
    // The fields are set with the 36-float string table.
    if inst.guitar.string_factors.len() != 36 {
        return Some(percussion::StringEvent::Untabled);
    }
    let virtuosity = preset.guitar.virtuosity;
    Some(percussion::StringEvent::Tabled {
        threshold: inst.guitar.string_event_threshold,
        probability: inst.guitar.string_event_probability.at(virtuosity, Boundary::Clamp).unwrap_or(0.0),
        virtuosity,
    })
}

/// The guitar's open strings for tuning 1, standard E A D G B E (MIDI).
const GUITAR_STANDARD: [u8; 6] = [40, 45, 50, 55, 59, 64];

/// The playable range bounds per string with the wide ranges on.
const GUITAR_WIDE_BOUNDS: [u8; 6] = [40, 45, 50, 58, 65, 71];

/// The guitar driver's settings on the Classical Guitar presets: the
/// Diatonic Mode Switch's keyswitches (off on Cosmic Bow, Stacatissimo and
/// à la piano) turn on the keyswitches and the same-string fade; Guitar easy
/// fingering, or the switch off, selects the wide ranges; the capo keys
/// need the Keyboard Range Switch on and the wide ranges off (off on Prelude
/// and Binaural); Guitar Legato sets the legato span; Virtuosity sets the
/// fret detune's scale; under a Condition c string i is flat by 10·c·u
/// cents, u the hash of the seed and i.
pub(crate) fn guitar_setup(inst: &Instrument, preset: &Preset) -> engine::GuitarSetup {
    let g = &preset.guitar;
    let keyswitches = g.diatonic_switch == DiatonicSwitch::Keyswitches;
    let wide = g.easy_fingering || g.diatonic_switch == DiatonicSwitch::Off;
    engine::GuitarSetup {
        open: GUITAR_STANDARD,
        bounds: if wide { GUITAR_WIDE_BOUNDS } else { GUITAR_STANDARD },
        keyswitches,
        capo_keys: preset.keys.keyboard_range && !wide,
        legato_span: g.legato.span(),
        tapping: g.legato == GuitarLegato::Tapping,
        mute: keyswitches,
        detune_scale: 1.0 - g.virtuosity,
        slide_chance: inst.guitar.hand_noises.slide.rate.at(g.virtuosity, Boundary::Clamp).unwrap_or(0.0),
        string_detune: std::array::from_fn(|i| {
            let c = &preset.condition;
            let hash = physics::resonance::condition_hash_words(0, 0xf2b2_27fe, c.seed, i as u32);
            dsp::rng::unit(hash) * -c.amount * 10.0
        }),
        hand: keyswitches,
        momentary: g.momentary_articulations,
        string_table: {
            let mut t = [0f32; 36];
            for (d, s) in t.iter_mut().zip(&inst.guitar.string_factors) {
                *d = *s;
            }
            t
        },
    }
}

/// The hand's noises at `sample_rate`: the slide's six samples and the
/// two squeak sets synthesised from the model's recipes, their levels and
/// random variations, the squeak chance per `block`-frame driver block and
/// the preset's noise level (Pedal Noise, within −96 to 9 dB). `None` when
/// the model lacks a string's slide sample.
pub(crate) fn hand_noises(
    inst: &Instrument,
    preset: &Preset,
    sample_rate: u32,
    block: u32,
) -> Option<Arc<engine::HandNoises>> {
    let noises = &inst.guitar.hand_noises;
    let variation = |n: &library::instrument::HandNoise| {
        n.level_variation.map(|v| physics::mode_preparation::RandomModifier { mode: v.kind, lo: v.low, hi: v.high })
    };
    let level = |n: &library::instrument::HandNoise, i: usize| n.level_db.at(i as f32, Boundary::Clamp).unwrap_or(0.0);
    let slide = percussion::bank(&noises.slide.samples, sample_rate)?;
    let string = |s: u32| {
        let i = slide.keys.iter().position(|&k| k == s + 1)?;
        slide.variants[i].first().cloned()
    };
    // A squeak set's samples in the order of the model's key list.
    let squeaks = |n: &library::instrument::HandNoise| {
        let bank = percussion::bank(&n.samples, sample_rate).unwrap_or_default();
        let samples = (n.samples.keys.iter().enumerate())
            .filter_map(|(i, key)| {
                let at = bank.keys.iter().position(|k| k == key)?;
                Some((bank.variants[at].first()?.clone(), level(n, i)))
            })
            .collect();
        engine::Squeaks { samples, variation: variation(n) }
    };
    let blocks = sample_rate as f32 / block as f32;
    Some(Arc::new(engine::HandNoises {
        slide: [string(0)?, string(1)?, string(2)?, string(3)?, string(4)?, string(5)?],
        slide_db: std::array::from_fn(|s| level(&noises.slide, s)),
        slide_variation: variation(&noises.slide),
        squeaks: [squeaks(&noises.squeaks[0]), squeaks(&noises.squeaks[1])],
        squeak_chance: noises.squeaks[0].rate.at(preset.guitar.virtuosity, Boundary::Clamp).unwrap_or(0.0) / blocks,
        noise_db: preset.noises.pedal_noise.clamp(-96.0, 9.0),
        blocks,
    }))
}
