//! The voice bank: every key's prepared templates and parameters, built off
//! the audio thread and swapped in whole.
use super::*;

/// The harpsichord registers that are on, one bit each (register r is bit r).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Registers(u32);

impl Default for Registers {
    /// Every register on, as an instrument without register switches plays.
    fn default() -> Self {
        Registers(u32::MAX)
    }
}

impl Registers {
    /// No register on.
    pub const NONE: Registers = Registers(0);

    /// Register `index` set on or off.
    pub fn with(mut self, index: usize, on: bool) -> Self {
        self.0 = self.0 & !(1 << index) | (on as u32) << index;
        self
    }

    /// Register `index` flipped.
    pub fn toggle(&mut self, index: usize) {
        self.0 ^= 1 << index;
    }

    /// Whether register `index` is on.
    pub fn is_on(self, index: usize) -> bool {
        self.0 >> index & 1 != 0
    }

    /// Whether none of the first `count` registers is on.
    pub fn none_on(self, count: u8) -> bool {
        self.0 & ((1 << count) - 1) == 0
    }
}

/// One harpsichord register: the note-on strikes
/// every register that is on in turn, each voice taking its strike-point
/// and seed draws from the engine generator after the shared velocity
/// dither, and starting late by its jack delay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Register {
    /// The instrument's register number (its bit in the engine's mask).
    pub index: usize,
    /// Jack-delay offset at this register, and that vector's maximum.
    pub offset: f32,
    pub max_offset: f32,
}

impl Register {
    /// The jack delay with `min` the smallest offset of the registers on
    /// (the instrument is rebuilt whenever a register turns on or off, and
    /// measures from the earliest one then).
    pub fn delay(&self, min: f32) -> RegisterDelay {
        RegisterDelay { offset: self.offset - min, max_offset: self.max_offset }
    }
}

/// NFX Monophonic: one note at a time. A new note takes over the held one
/// with the legato attack (0.1 s) and, with the portamento on (above 5 ms),
/// a glide of that time from the old pitch, at a constant rate or not.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Monophony {
    pub legato: bool,
    pub portamento: f32,
    pub constant_rate: bool,
}

/// Prepared voices per MIDI key and velocity layer.
#[derive(Debug, Clone)]
pub struct VoiceBank {
    /// `layers[key]` = (velocity, template), sorted by velocity.
    pub(crate) layers: Vec<Vec<(u8, Arc<VoiceTemplate>)>>,
    pub(crate) keys: Vec<KeyParams>,
    /// Gain applied to every voice.
    pub gain: f32,
    /// Action noises, or `None` to play without them.
    pub noises: Option<Arc<NoiseSamples>>,
    /// Sustain response table, from the preset's Sustain Velocity curve;
    /// identity by default.
    pub sustain_response: [f32; 129],
    /// Note-off response table, from the preset's Note-Off Velocity curve;
    /// flat at 1 by default.
    pub note_off_response: [f32; 129],
    /// The preset's hammer bounce, when switched on.
    pub bounce: Option<BounceConfig>,
    /// Per-strike voices; keys without one use the velocity layers.
    pub strike: StrikeVoices,
    /// Dither note-on velocities.
    pub velocity_dither: bool,
    /// Added to the generator seed: the layer index in a layered preset
    /// (each layer is its own engine, seeded 0x232a56 + index), else 0.
    pub rng_seed_offset: u32,
    /// The NFX rate (Hz) of the engine's LFO phase.
    pub nfx_rate: f32,
    /// NFX Monophonic, with its legato and portamento.
    pub mono: Option<Monophony>,
    /// Preset Mute: the dampers' mute before the key's Mute curve is added.
    pub mute: f32,
    /// The model's Mute reduction: the dampers' mute is
    /// (Mute + the key's Mute curve)·(1 − this).
    pub mute_reduction: f32,
    /// Reversed Thunder: the thunder pedal's shape in the strike gain
    /// ([`lc::voice_gain_with`]).
    pub reversed_thunder: f32,
    /// Damper Velocity Threshold (as velocity/128): a note softer than
    /// this, played with the sustain pedal fully down while its key still
    /// rings, damps the key instead of striking it. Off unless the preset switches
    /// it on.
    pub damper_velocity_threshold: Option<f32>,
    /// "Sostenuto ignores sustain": the sostenuto latches only keys whose own
    /// dampers are up, and the super sostenuto reads the key's lift without
    /// the network floor.
    pub sostenuto_ignores_sustain: bool,
    /// How the dampers follow the sustain pedal: on/off for the Clavinet,
    /// the pedal's value for the rest.
    pub sustain_kind: physics::lifecycle::SustainKind,
    /// The harpsichord register this bank plays, when the preset plays
    /// several.
    pub register: Option<Register>,
    /// The instrument's further registers, struck after this bank's own
    /// voice at every note-on while they are on, in order. They share the
    /// engine: one string network, soundboard and pedal set, fed by every
    /// register's voices.
    pub registers: Vec<Arc<VoiceBank>>,
    /// Per MIDI key, what this bank's voices send into the string network
    /// (its model's sympathetic, second and duplex sends); empty when the
    /// network's own apply.
    pub network_sends: Vec<[f32; 3]>,
    /// The registers the preset has on (bit r = register r), the engine's
    /// mask when the bank is installed.
    pub registers_on: Registers,
    /// The registers whose voices follow the buff stop (0x1000b21e8):
    /// every one on an instrument of fewer than two registers, else those
    /// the preset switches to it.
    pub buff_registers: Registers,
    /// The pedal each input plays (indexed by [`PedalInput`]: MIDI CC 67,
    /// 69, 66, 64), `None` for none: the preset's pedal assignment
    /// ([`Pedal::from_assignment`]).
    pub pedal_events: [Option<Pedal>; 4],
    /// The glissando, when the preset's switch is on.
    pub glissando: Option<GlissandoSetup>,
    /// The black keys are the harp's pedal switches
    /// (`AudioEngine::harp_pedal`; the Diatonic harps).
    pub harp_pedals: bool,
    /// Register switch keys: with n > 0, the note-on of MIDI key 21 + r
    /// (r < n) toggles register r and sounds nothing; its note-off passes
    /// as usual. These note-ons are taken before the dispatcher. n is the
    /// number of registers.
    pub register_switches: u8,
    /// The sampled excitation waveform at the engine rate; voices of a
    /// driven template read it.
    pub excitation_waveform: Option<Arc<[f32]>>,
    /// The rattle pedal's grain sample at the engine rate (`rattle`).
    pub rattle_table: Option<Arc<[f32]>>,
}

impl Default for VoiceBank {
    fn default() -> Self {
        Self::new(1.)
    }
}

impl VoiceBank {
    pub fn new(gain: f32) -> Self {
        Self {
            layers: vec![Vec::new(); 128],
            keys: (0..128).map(KeyParams::provisional).collect(),
            gain,
            noises: None,
            sustain_response: SUSTAIN_RESPONSE,
            note_off_response: NOTE_OFF_RESPONSE,
            bounce: None,
            strike: StrikeVoices(vec![None; 128]),
            velocity_dither: false,
            rng_seed_offset: 0,
            nfx_rate: 0.,
            mono: None,
            mute: 0.0,
            mute_reduction: 0.0,
            reversed_thunder: 0.0,
            damper_velocity_threshold: None,
            sostenuto_ignores_sustain: false,
            sustain_kind: physics::lifecycle::SustainKind::Continuous,
            register: None,
            registers: Vec::new(),
            network_sends: Vec::new(),
            registers_on: Registers::default(),
            buff_registers: Registers::default(),
            register_switches: 0,
            pedal_events: DEFAULT_PEDAL_EVENTS,
            glissando: None,
            harp_pedals: false,
            excitation_waveform: None,
            rattle_table: None,
        }
    }

    /// Prepare `key`'s voice per strike through `voice`.
    pub fn set_strike_voice(&mut self, key: u8, voice: Arc<dyn StrikeVoice>) {
        self.strike.0[key as usize & 127] = Some(voice);
    }

    pub fn insert(&mut self, key: u8, velocity: u8, template: VoiceTemplate) {
        let slot = &mut self.layers[key as usize & 127];
        slot.retain(|(v, _)| *v != velocity);
        slot.push((velocity, Arc::new(template)));
        slot.sort_by_key(|(v, _)| *v);
    }

    pub fn set_key_params(&mut self, key: u8, params: KeyParams) {
        self.keys[key as usize & 127] = params;
    }

    /// The key-release noise a voice of `register` plays: its own register
    /// model's recording (each register has one), else this bank's.
    pub(crate) fn key_release(&self, register: u8) -> Option<&KeyReleaseNoise> {
        fn own(bank: &VoiceBank) -> Option<&KeyReleaseNoise> {
            bank.noises.as_ref()?.key_release.as_ref()
        }
        let bank = (register as usize).checked_sub(1).and_then(|r| self.registers.get(r));
        bank.and_then(|b| own(b)).or_else(|| own(self))
    }

    /// What a voice of `register` on `key` sends into the string network,
    /// when its register model says (each register sends at its own
    /// model's levels into the first one's network).
    pub(crate) fn network_send(&self, register: u8, key: u8) -> Option<[f32; 3]> {
        let bank = (register as usize).checked_sub(1).and_then(|r| self.registers.get(r))?;
        bank.network_sends.get(key as usize).copied()
    }

    /// Whether a strike on `key` starts a voice: the key has a per-strike
    /// voice or a velocity layer.
    pub(crate) fn sounds(&self, key: u8) -> bool {
        let k = key as usize & 127;
        self.strike.0[k].is_some() || !self.layers[k].is_empty()
    }

    pub fn key_params(&self, key: u8) -> &KeyParams {
        &self.keys[key as usize & 127]
    }

    pub fn max_modes(&self) -> usize {
        let own = self.layers.iter().flatten().map(|(_, t)| t.modes().max(t.max_modes)).max().unwrap_or(0);
        self.registers.iter().map(|r| r.max_modes()).fold(own, usize::max)
    }

    /// Nearest prepared layer and the linear scale for `velocity`.
    /// Provisional: the bank is linear in its initial state, so amplitude
    /// between layers is scaled by `velocity / layer_velocity`.
    pub fn select(&self, key: u8, velocity: u8) -> Option<(&VoiceTemplate, f32)> {
        let slot = &self.layers[key as usize & 127];
        let (v, t) = slot.iter().min_by_key(|(v, _)| (*v as i16 - velocity as i16).abs())?;
        Some((t, velocity.max(1) as f32 / (*v).max(1) as f32))
    }
}
