//! Strikes: how a voice is prepared for a key, velocity and pedal state, and
//! the random draws each strike takes.
use super::*;

/// 1/127 as f32: the velocity dither spans one MIDI velocity step.
const RECIPROCAL_127: f32 = 0.007_874_016;

/// A key's voice for one strike: `input` is the note-on response input (the
/// event value velocity / 128 plus the dispatcher's dither), `seed` the
/// engine draw that seeds the voice's perturbation state, `strike_point` the
/// drawn strike point or `None` for the preset's. `None` falls back to the
/// velocity layers.
pub trait StrikeVoice: Send + Sync {
    /// The strike point drawn from the engine state between the velocity
    /// dither and the voice seed, when the key randomises it, as `point`
    /// takes it, before the mirror and clamp.
    fn strike_point(&self, _draw: &mut dyn FnMut() -> u32, _point: PointInput) -> Option<f32> {
        None
    }
    /// The strike value of response input `input` under `pedals`; `None`
    /// when the key does not compute it.
    fn strike_value(&self, _input: f32, _pedals: physics::note_on::StrikePedals) -> Option<f32> {
        None
    }
    /// `coherence`: the instrument's phase-coherence ring, the strike's
    /// offset in its 64-sample block (unrounded, a bounce's remainder added),
    /// and its register's start delay (the generator start offset adds both).
    /// `carry`: the state of a strike continuing a recent voice.
    /// `pedals`: what the strike reads of the pedals (the soft pedal and the
    /// strike value's pedal factor).
    fn voice(
        &self,
        input: f32,
        seed: u32,
        strike_point: Option<f32>,
        coherence: Option<physics::coherence::Timing<'_>>,
        carry: physics::note_on::Carry,
        pedals: physics::note_on::StrikePedals,
    ) -> Option<VoiceTemplate>;
    /// [`voice`](Self::voice) as the guitar driver placed the note.
    fn voice_on_string(
        &self,
        input: f32,
        seed: u32,
        strike_point: Option<f32>,
        coherence: Option<physics::coherence::Timing<'_>>,
        carry: physics::note_on::Carry,
        _note: Option<GuitarNote>,
        pedals: physics::note_on::StrikePedals,
    ) -> Option<VoiceTemplate> {
        self.voice(input, seed, strike_point, coherence, carry, pedals)
    }
}

/// A note the guitar driver placed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuitarNote {
    /// The string, 0..6.
    pub string: u8,
    pub legato: physics::note_on::Legato,
    /// The string equalizer's amount for a note off its default string, 0
    /// for none.
    pub eq: f32,
    /// The string's detune (cents), in the pitch sum.
    pub(crate) detune: f32,
    /// The key is the string's open key.
    pub open: bool,
}

/// Per-key [`StrikeVoice`]s.
#[derive(Clone, Default)]
pub struct StrikeVoices(pub(crate) Vec<Option<Arc<dyn StrikeVoice>>>);

impl StrikeVoices {
    /// `key`'s per-strike voice, if it has one.
    pub fn get(&self, key: u8) -> Option<&Arc<dyn StrikeVoice>> {
        self.0.get(key as usize).and_then(|v| v.as_ref())
    }
}

impl std::fmt::Debug for StrikeVoices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "StrikeVoices({} keys)", self.0.iter().filter(|v| v.is_some()).count())
    }
}

/// The engine's strike generator: xorshift128 seeded with
/// `0x232a56 + offset` and three steps of `s ← s · 0x41c64e6d + 0x3039`.
/// Each note-on draws the velocity dither (when dithering is on), then the
/// strike routine draws the voice seed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StrikeRng(pub(crate) [u32; 4]);

impl StrikeRng {
    pub(crate) fn seeded(offset: u32) -> Self {
        StrikeRng(dsp::rng::lcg_state(0x0023_2a56u32.wrapping_add(offset)))
    }

    pub(crate) fn draw(&mut self) -> u32 {
        Xorshift128::step(&mut self.0)
    }

    /// One draw as a fraction of 2³² ([`dsp::rng::unit`]).
    pub(crate) fn fraction(&mut self) -> f32 {
        dsp::rng::unit(self.draw())
    }

    /// The response input of a note-on at `velocity` (fractional): velocity
    /// / 128, plus `draw · 2^-32 / 127` when `dither` is set.
    pub(crate) fn note_on_value(&mut self, velocity: f32, dither: bool) -> f32 {
        let value = velocity / 128.0;
        if !dither || velocity == 0.0 {
            return value;
        }
        let u = self.fraction();
        value + u * RECIPROCAL_127
    }
}
