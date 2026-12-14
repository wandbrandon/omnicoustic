//! An organ preset: the stops placed on each keyboard with their settings,
//! the registration (what is drawn), couplers, combinations, tremulants,
//! expression boxes, division mixing, reverb and output. Keyboards and
//! divisions are numbered from 0, the pedal first; the manuals follow.
use super::{BinauralHead, Identity, Limiter};
use crate::{Curve, EqBand};
use serde::{Deserialize, Serialize};

/// One organ preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrganPreset {
    /// The name, description and the organ it plays (`instrument`).
    pub identity: Identity,
    pub author: String,
    /// Style tags, e.g. `German Baroque`.
    pub tags: Vec<String>,
    pub tuning: OrganTuning,
    /// Volume, dB.
    pub volume_db: f32,
    /// The action and ambient noises' volume, dB.
    pub noise_volume_db: f32,
    /// The slots of each keyboard (at most 10, 10, 20 and 10).
    pub keyboards: Vec<Keyboard>,
    pub couplers: Vec<Coupler>,
    pub registration: Registration,
    pub crescendo: Crescendo,
    pub combinations: Vec<CombinationBank>,
    pub tremulants: Vec<Tremulant>,
    /// The three expression (swell) boxes.
    pub expression: Vec<ExpressionBox>,
    /// One per keyboard.
    pub divisions: Vec<Division>,
    pub reverb: OrganReverb,
    pub output: OrganOutput,
    /// The MIDI mapping the preset selects, by name (`Four keyboards`).
    pub midi_mapping: String,
}

/// Tuning.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrganTuning {
    /// Diapason: A4's frequency, Hz.
    pub diapason_hz: f32,
    /// The temperament: each key's offset, cents, added to every slot's
    /// detune (inferred unit).
    pub temperament_cents: Curve,
    /// The tuning system the keys' degrees follow before the temperament's
    /// per-key offsets are added.
    pub temperament: Temperament,
}

/// The organ's tuning systems, in the console's order (the preset stores
/// the index).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Temperament {
    Equal,
    Pythagorean,
    Zarlino,
    QuarterCommaMeantone,
    WellTemperament,
    WerckmeisterIII,
    KirnbergerIII,
    SixthCommaSilbermann,
    RousseauDAlembert,
    Rameau,
    Flat,
    Vallotti,
    NinthCommaCavailleColl,
    TenthCommaCavailleColl,
}

impl Temperament {
    /// Every temperament, in index order.
    pub const ALL: [Temperament; 14] = [
        Temperament::Equal,
        Temperament::Pythagorean,
        Temperament::Zarlino,
        Temperament::QuarterCommaMeantone,
        Temperament::WellTemperament,
        Temperament::WerckmeisterIII,
        Temperament::KirnbergerIII,
        Temperament::SixthCommaSilbermann,
        Temperament::RousseauDAlembert,
        Temperament::Rameau,
        Temperament::Flat,
        Temperament::Vallotti,
        Temperament::NinthCommaCavailleColl,
        Temperament::TenthCommaCavailleColl,
    ];

    /// The temperament stored as `index`.
    pub fn from_index(index: u32) -> Option<Self> {
        Self::ALL.get(index as usize).copied()
    }

    /// The index the preset stores.
    pub fn index(self) -> u32 {
        self as u32
    }
}

/// One keyboard's stop slots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Keyboard {
    pub slots: Vec<Slot>,
}

/// A stop placed on a keyboard, with the settings its pipes read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    /// The style code it draws (a [`crate::instrument::organ::StopStyle`]'s);
    /// `None` for an empty slot.
    pub stop: Option<String>,
    /// The stop is drawn (its switch as saved).
    pub drawn: bool,
    /// The slot's static wind, 0..1 (0.5 the nominal pressure).
    pub wind: f32,
    /// Stop Volume, dB (value plus per-key curve).
    pub volume_db: SlotSetting,
    /// Stop Detune, cents, with the temperament added (clamped to ±100).
    pub detune_cents: SlotSetting,
    /// Stop Air Noise: the pipe's own air noise, dB (clamped to ±9).
    pub air_noise_db: SlotSetting,
    /// Stop Wind Jitter, 0..1 (value times per-key curve).
    pub wind_jitter: SlotSetting,
    /// Stop Chiff, dB (−50 is off; clamped to −50..9).
    pub chiff_db: SlotSetting,
    /// Stop Brightness, 0..1 (0.5 neutral for flues).
    pub brightness: SlotSetting,
    /// Stop Tremulant: how much of the tremulant the pipes take, 0..1
    /// (value times per-key curve).
    pub tremulant_depth: SlotSetting,
    /// Stop Reverb Mix, dB.
    pub reverb_mix_db: f32,
    /// The expression box it sits in (0..=2), if any.
    pub expression_box: Option<u32>,
    /// The tremulant (0..=3) whose LFO its pipes read, if any.
    pub tremulant: Option<u32>,
    /// Drawn by the crescendo pedal at each of its 24 stages.
    pub crescendo_stages: Vec<bool>,
    /// Semitones added to the key before it is folded into the compass.
    pub key_offset: i32,
    /// For trapezoidal-tongue reeds: the tongue frequency follows the wind
    /// pressure (wind source 2). Inferred name.
    pub tongue_follows_wind: bool,
}

/// A slot setting: a value and a curve over the key, combined as the
/// setting's doc says (added, or multiplied for the 0..1 settings).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlotSetting {
    pub value: f32,
    pub per_key: Curve,
}

/// A coupler: keys of one keyboard also play another division.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Coupler {
    /// The keyboard whose keys it takes, and the division they play.
    pub from: u32,
    pub to: u32,
    /// Semitones.
    pub transpose: i32,
    /// Keys it reaches through another coupler pass on too.
    pub transitive: bool,
    /// The MIDI keys it couples, both inclusive (0 and 128 couple every
    /// key).
    pub low_key: u32,
    pub high_key: u32,
    /// Switched on by the crescendo pedal at each of its 24 stages.
    pub crescendo_stages: Vec<bool>,
}

/// What is switched on, as the preset was saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Registration {
    /// One per coupler. Inferred role (as many words as couplers).
    pub couplers: Vec<bool>,
    /// The four mono couplers (Bass I, Bass II, Récit, Positif). Inferred
    /// role.
    pub mono_couplers: Vec<bool>,
    /// One per tremulant.
    pub tremulants: Vec<bool>,
    /// Tutti: every non-empty slot drawn. Inferred role.
    pub tutti: bool,
    /// The three expression pedals' positions, 0..1. Inferred role.
    pub expression_pedals: Vec<f32>,
    /// The crescendo pedal's position, 0..1. Inferred role.
    pub crescendo_pedal: f32,
    /// The combination system's position: bank and combination. Inferred
    /// role.
    pub combination: [u32; 2],
}

/// The crescendo pedal's stages beyond the slots' and couplers': 24 per
/// mono coupler and per tremulant. Inferred: which list is which follows
/// the source's layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Crescendo {
    pub mono_coupler_stages: Vec<Vec<bool>>,
    pub tremulant_stages: Vec<Vec<bool>>,
}

/// A bank of the combination system: up to ten combinations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombinationBank {
    pub name: String,
    /// Each combination's settings.
    pub combinations: Vec<Vec<CombinationItem>>,
}

/// One setting a combination recalls: a slot's switch, a coupler, a mono
/// coupler or a tremulant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombinationItem {
    pub state: Recall,
    /// The slot, as (keyboard, slot).
    pub keyboard: Option<u32>,
    pub slot: Option<u32>,
    pub coupler: Option<u32>,
    pub mono_coupler: Option<u32>,
    pub tremulant: Option<u32>,
}

/// What a combination does to a switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Recall {
    Off,
    On,
    /// Leaves it as it is.
    Leave,
}

/// A tremulant's LFO.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tremulant {
    pub rate_hz: f32,
    pub amplitude: f32,
    /// The LFO's skew, as a fraction (−0.11 for −11 %).
    pub skew: f32,
    pub shape: f32,
}

/// An expression (swell) box: a gain and a high shelf, each interpolated
/// between the pedal closed (0) and open (1).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ExpressionBox {
    pub gain_closed_db: f32,
    pub gain_open_db: f32,
    pub shelf_gain_closed_db: f32,
    pub shelf_gain_open_db: f32,
    pub shelf_hz: f32,
    pub shelf_q: f32,
}

/// A division's mix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Division {
    /// Division Gain, dB.
    pub gain_db: f32,
    /// Division Box Presence. Inferred: one of the two values beside the
    /// gain is the parameter (no unique match); this one stays in 0..1.
    pub box_presence: f32,
    /// The other value (0.5..2.5 in the factory data). Untraced.
    pub box_factor: f32,
    /// Division EQ: three sections (a low shelf, a peak and a high shelf in
    /// the factory data).
    pub eq: Vec<EqBand>,
}

/// The reverb.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrganReverb {
    pub on: bool,
    /// The room's name and id (`Cathedral`, `cathedral1`). The room's
    /// impulse is not in the data: the trial builds it into its program.
    pub room: String,
    pub room_id: String,
    pub mix_db: f32,
    /// Room Dimensions, m.
    pub size_m: f32,
    /// Reverb Resampling, as a ratio (1 in the factory data). Inferred.
    pub resampling: f32,
    pub duration_s: f32,
    /// Reverb Envelope (0 in the factory data). Inferred.
    pub envelope: f32,
    pub pre_delay_s: f32,
    pub early_reflections_db: f32,
    pub tone: f32,
}

/// The output stage: microphones, the binaural head and the limiter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrganOutput {
    /// The output mode, 1..=5 (1 in the factory data).
    pub mode: u32,
    pub microphones: Vec<OrganMicrophone>,
    /// Mic level and delay compensation. Inferred, as in the trial's record
    /// of the same shape.
    pub level_compensation: bool,
    pub delay_compensation: bool,
    /// The binaural head. Inferred, as in the trial's record of the same
    /// shape.
    pub head: BinauralHead,
    /// A 0/1 matrix, 8 × 8 (the identity, or with rows 2–5 permuted).
    /// Inferred: channel routing.
    pub routing: Vec<Vec<u32>>,
    pub limiter: Limiter,
    /// Stereo Width, 0..1: the base of the pan law that spreads the
    /// divisions over the two channels (0.28..0.34 in the factory data).
    pub stereo_width: f32,
    /// Mic Spacing, 0..1 (0 to 0.8 m at 0.5 to 30 m at 1): how far apart
    /// the listening points stand, also the spatial diffuser's amount
    /// (0.5..0.9 in the factory data).
    pub mic_spacing: f32,
}

/// One microphone. Inferred names, from the trial's microphone record of
/// the same shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrganMicrophone {
    pub on: bool,
    /// x, y, z, m.
    pub position_m: [f32; 3],
    pub azimuth_deg: f32,
    pub elevation_deg: f32,
    /// The microphone model's id (below 1000).
    pub model: u32,
    /// Per output channel: level (dB), delay (s) and polarity inversion.
    pub channel_levels_db: Vec<f32>,
    pub channel_delays_s: Vec<f32>,
    pub channel_inverts: Vec<bool>,
}
