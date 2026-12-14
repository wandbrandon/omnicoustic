//! An [`Instrument`]: its factory presets and rooms, and the players it
//! prepares from a preset, over the [`Works`] of whichever kind it is.
use crate::keyed::KeyedWorks;
use crate::player::Voices;
use crate::{Error, Mapping, Panel, Patch, Player, Preset, Result};

/// An instrument of the library ([`library::Library::instrument`]), of
/// any kind: a keyed one, an organ.
pub struct Instrument {
    name: String,
    works: Box<dyn Works>,
}

impl std::fmt::Debug for Instrument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Instrument").finish_non_exhaustive()
    }
}

/// One kind of instrument: everything an [`Instrument`] asks of it. A kind
/// is one implementation of this and of [`Voices`], opened in
/// [`crate::library::Library::instrument`].
pub(crate) trait Works: Send + Sync {
    /// Its factory presets' names.
    fn preset_names(&self) -> Vec<&str>;
    /// A copy of the factory preset `name`; `None` without one of that name.
    fn patch(&self, name: &str) -> Option<Result<Patch>>;
    /// A preset saved for this kind ([`Patch::to_ron`]), from its RON.
    fn saved(&self, text: &str) -> Result<Patch>;
    /// Prepares `patch` at `sample_rate` for the instrument called `name`;
    /// [`Error::Unusable`] for a patch of another kind.
    fn play(&self, name: &str, patch: &Patch, sample_rate: u32) -> Result<Box<dyn Voices>>;
    /// The reverb rooms presets name.
    fn set_rooms(&mut self, rooms: Vec<::library::Room>);
    /// Turns `switch` on or off for players made afterwards; a kind
    /// without the part it switches takes no notice.
    fn set_switch(&mut self, switch: Switch, on: bool);
    /// The model a keyed instrument's `preset` plays.
    fn model(&self, _name: &str, _preset: &Preset) -> Result<&::library::Instrument> {
        Err(Error::Unusable("a keyed instrument's model on another kind of instrument"))
    }
    /// The controls it declares; none unless it says so.
    fn panel(&self) -> Panel {
        Panel::default()
    }
    /// How MIDI devices play it when it comes in: as they send, unless its
    /// keyboards are channels.
    fn played(&self) -> Mapping {
        Mapping::Channels
    }
}

/// A part of an instrument's players that can be left out
/// ([`Works::set_switch`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Switch {
    /// The per-mic soundboard impulses.
    Soundboard,
    /// The recorded action noises.
    Noises,
    /// The demo's muted keys kept silent, as the trial does.
    TrialMute,
}

impl Instrument {
    /// A keyed instrument of `models` and their factory `presets`, without rooms.
    pub fn new(name: impl Into<String>, models: Vec<::library::Instrument>, presets: Vec<Preset>) -> Self {
        Self::of(name, KeyedWorks::new(models, presets))
    }

    /// The instrument `works`, of any kind.
    pub(crate) fn of(name: impl Into<String>, works: impl Works + 'static) -> Self {
        Self { name: name.into(), works: Box::new(works) }
    }

    /// The controls the instrument declares beside its keys and the pedal
    /// inputs (an organ's console), for a window to draw and to keep its
    /// patch in step with.
    pub fn panel(&self) -> Panel {
        self.works.panel()
    }

    /// How MIDI devices play the instrument when it comes in
    /// ([`crate::Keyboards`]); a window may choose another mapping after.
    pub fn played(&self) -> Mapping {
        self.works.played()
    }

    /// Keeps the demo's muted keys silent on an organ, as the trial does,
    /// for players made afterwards (off by default: they sound).
    pub fn set_trial_mute(&mut self, on: bool) -> &mut Self {
        self.works.set_switch(Switch::TrialMute, on);
        self
    }

    /// Gives players the reverb rooms, so presets with the reverb on play
    /// through theirs. Without them every player is dry.
    pub fn set_rooms(&mut self, rooms: Vec<::library::Room>) -> &mut Self {
        self.works.set_rooms(rooms);
        self
    }

    /// Turns the per-mic soundboard impulses (on by default) on or off for
    /// a keyed instrument's players made afterwards.
    pub fn set_soundboard(&mut self, on: bool) -> &mut Self {
        self.works.set_switch(Switch::Soundboard, on);
        self
    }

    /// Turns the recorded action noises (hammer knock, key release, pedal;
    /// on by default) on or off for a keyed instrument's players made
    /// afterwards.
    pub fn set_noises(&mut self, on: bool) -> &mut Self {
        self.works.set_switch(Switch::Noises, on);
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn preset_names(&self) -> Vec<&str> {
        self.works.preset_names()
    }

    fn no_preset(&self, name: &str) -> Error {
        Error::NoFactoryPreset { instrument: self.name.clone(), name: name.to_owned() }
    }

    /// A copy of the named factory preset of a keyed instrument.
    ///
    /// # Errors
    ///
    /// No such preset; another kind of instrument has none of this kind
    /// ([`Self::patch`]).
    pub fn preset(&self, name: &str) -> Result<Preset> {
        match self.works.patch(name) {
            Some(Ok(Patch::Keyed(preset))) => Ok(preset),
            Some(Err(error)) => Err(error),
            Some(Ok(_)) | None => Err(self.no_preset(name)),
        }
    }

    /// A copy of the named factory preset, of any kind of instrument.
    ///
    /// # Errors
    ///
    /// No such preset, or its file does not read.
    pub fn patch(&self, name: &str) -> Result<Patch> {
        self.works.patch(name).ok_or_else(|| self.no_preset(name))?
    }

    /// A preset saved for this instrument ([`Patch::to_ron`]), from its RON.
    ///
    /// # Errors
    ///
    /// Text that is not a preset of this kind of instrument, or a number in
    /// it that is not finite.
    pub fn saved(&self, text: &str) -> Result<Patch> {
        self.works.saved(text)
    }

    /// Prepares `patch` at `sample_rate`, off the audio thread: a keyed
    /// instrument every playable key (a fraction of a second), an organ
    /// every pipe of its stops (about two seconds the first time).
    ///
    /// # Errors
    ///
    /// Besides the preparation's own: a patch of another kind of
    /// instrument.
    pub fn play(&self, patch: &Patch, sample_rate: u32) -> Result<Player> {
        Ok(Player { voices: self.works.play(&self.name, patch, sample_rate)? })
    }

    /// [`Self::play`] for a keyed instrument's preset.
    ///
    /// # Errors
    ///
    /// The preparation's own, and [`Error::Unusable`] on another kind of
    /// instrument.
    pub fn player(&self, preset: &Preset, sample_rate: u32) -> Result<Player> {
        self.play(&Patch::Keyed(preset.clone()), sample_rate)
    }

    /// The model `preset` plays: one of a keyed instrument's variants.
    ///
    /// # Errors
    ///
    /// No variant matches the preset's identity; [`Error::Unusable`] on
    /// another kind of instrument.
    pub fn model(&self, preset: &Preset) -> Result<&::library::Instrument> {
        self.works.model(&self.name, preset)
    }
}
