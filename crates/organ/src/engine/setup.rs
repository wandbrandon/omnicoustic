//! The console: keyboards, their slots and the ranks a preset's slots
//! draw.
//!
//! Every slot names a stop style; each member stop of the style becomes
//! its own rank, clipped to the keyboard's compass. A mixture is a style
//! with several members whose compasses cover their part of the keyboard:
//! there is no break table.

use super::tremulant::TREMULANTS;
use crate::flue::setup::NOISE_SEED_BASE;
use library::instrument::organ::{Organ, Pipe, Stop};
use library::preset::organ::{OrganPreset, Slot};

/// The keyboards: the pedal, then three manuals.
pub const KEYBOARDS: usize = 4;

/// Slots per keyboard; the third keyboard (the Grand Orgue) has twenty.
pub const SLOTS: [usize; KEYBOARDS] = [10, 10, 20, 10];

/// Each keyboard's (division's) compass, MIDI keys inclusive: the pedal
/// 36..=67, the manuals 36..=96 (the trial's division records, as its
/// "Four keyboards" mapping reports them).
pub const COMPASS: [(u32, u32); KEYBOARDS] = [(36, 67), (36, 96), (36, 96), (36, 96)];

/// The seed of a rank's stop: 845213 plus the number of earlier slots of
/// the division that draw the same style.
const RANK_SEED: f32 = NOISE_SEED_BASE as f32;

/// The kind of pipe a rank has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeKind {
    Flue,
    Reed,
}

/// One rank: a library stop placed on a division by a slot.
#[derive(Debug, Clone)]
pub struct Rank {
    pub division: usize,
    pub slot: usize,
    /// The library stop's index in [`Organ::stops`].
    pub stop: usize,
    /// The keys it sounds, inclusive: the stop's compass clipped to the
    /// division's.
    pub low: u32,
    pub high: u32,
    pub kind: PipeKind,
    /// The tremulant (0..4) whose LFO its pipes read, if any.
    pub tremulant: Option<usize>,
    /// The swell box (0..3) it stands in, if any.
    pub swell_box: Option<usize>,
    /// The per-duplicate seed (rank record +0x38d0).
    pub seed: f32,
}

impl Rank {
    /// The keys of its compass, lowest first.
    pub fn keys(&self) -> impl Iterator<Item = u32> + use<> {
        self.low..=self.high
    }

    /// Key `key`'s index in the rank, if it has a pipe for it.
    pub fn index(&self, key: u32) -> Option<usize> {
        (self.low..=self.high).contains(&key).then(|| (key - self.low) as usize)
    }

    pub fn len(&self) -> usize {
        (self.high - self.low + 1) as usize
    }

    pub fn is_empty(&self) -> bool {
        false
    }
}

/// What can stop a preset from being set up.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SetupError {
    #[error("the preset has {0} keyboards; the console has four")]
    Keyboards(usize),
    #[error("keyboard {keyboard} has {slots} slots; it takes {max}")]
    Slots { keyboard: usize, slots: usize, max: usize },
    #[error("slot {keyboard}.{slot} draws style {code}, and the organ has no styles")]
    NoStyle { keyboard: usize, slot: usize, code: String },
    #[error("style {style} draws stop {code}, which the organ lacks")]
    NoStop { style: String, code: String },
    #[error("output mode {0} is not ported (only 1, stereo)")]
    OutputMode(u32),
    #[error("stop {code} has a compass from key {low} down to {high}")]
    Compass { code: String, low: u32, high: u32 },
    #[error("division {division} has an equalizer band of unknown kind {kind}")]
    EqKind { division: usize, kind: u32 },
}

/// The ranks of a preset, in the original's order: division by division,
/// slot by slot, member by member.
pub fn resolve_ranks(organ: &Organ, preset: &OrganPreset) -> Result<Vec<Rank>, SetupError> {
    if preset.keyboards.len() > KEYBOARDS {
        return Err(SetupError::Keyboards(preset.keyboards.len()));
    }
    let mut ranks = Vec::new();
    for (division, keyboard) in preset.keyboards.iter().enumerate() {
        if keyboard.slots.len() > SLOTS[division] {
            return Err(SetupError::Slots { keyboard: division, slots: keyboard.slots.len(), max: SLOTS[division] });
        }
        let (division_low, division_high) = COMPASS[division];
        let mut codes: Vec<&str> = Vec::new();
        for (slot, settings) in keyboard.slots.iter().enumerate() {
            let Some(code) = settings.stop.as_deref() else { continue };
            // A code that names no style plays the first style of the
            // library (the original's style lookup returns it, and the slot
            // takes its settings from it).
            let style = organ.style(code).or_else(|| organ.styles.first()).ok_or_else(|| SetupError::NoStyle {
                keyboard: division,
                slot,
                code: code.to_owned(),
            })?;
            let duplicates = codes.iter().filter(|&&c| c == style.code).count();
            for member in &style.members {
                let index = organ
                    .stops
                    .iter()
                    .position(|s| &s.code == member)
                    .ok_or_else(|| SetupError::NoStop { style: code.to_owned(), code: member.clone() })?;
                let stop: &Stop = &organ.stops[index];
                if stop.compass.low > stop.compass.high {
                    let (low, high) = (stop.compass.low, stop.compass.high);
                    return Err(SetupError::Compass { code: member.clone(), low, high });
                }
                if stop.compass.disabled || stop.compass.low > division_high || stop.compass.high < division_low {
                    continue;
                }
                ranks.push(Rank {
                    division,
                    slot,
                    stop: index,
                    low: stop.compass.low.max(division_low),
                    high: stop.compass.high.min(division_high),
                    kind: match stop.pipe {
                        Pipe::Flue(_) => PipeKind::Flue,
                        Pipe::Reed(_) => PipeKind::Reed,
                    },
                    tremulant: settings.tremulant.map(|t| t as usize).filter(|&t| t < TREMULANTS),
                    swell_box: settings.expression_box.map(|b| b as usize).filter(|&b| b < 3),
                    seed: RANK_SEED + duplicates as f32,
                });
            }
            codes.push(&style.code);
        }
    }
    Ok(ranks)
}

/// The slot that placed `rank`.
pub fn slot<'a>(preset: &'a OrganPreset, rank: &Rank) -> &'a Slot {
    &preset.keyboards[rank.division].slots[rank.slot]
}
