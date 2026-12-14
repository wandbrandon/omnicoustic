//! The window's view of the [`Session`]: the preset as it is being edited,
//! what there is to choose, and what the status line says.
pub(crate) use omnicoustic::session::{Chosen, Status};
use omnicoustic::session::{Done, Now, Output, Session, saved_presets};
use omnicoustic::{Control, ControlId, Microphones, MidiMessage, OrganPreset, Panel, Patch, Preset};
use std::sync::mpsc::Receiver;

pub(crate) struct Sound {
    session: Session,
    news: Receiver<Done>,
    /// The preset being edited; none while another is on its way.
    editing: Option<Editing>,
    /// The instrument the window shows.
    wanted: String,
    /// The preset playing, and what else there is to choose.
    chosen: Chosen,
    factory: Vec<String>,
    saved: Vec<String>,
    /// The controls the instrument playing declares.
    panel: Panel,
    pub(crate) status: Status,
}

/// A preset that came in, as the window edits it.
struct Editing {
    preset: Patch,
    /// The microphones it came with (the Preset technique).
    factory_mics: Option<Microphones>,
    /// The generation of the [`Done::Loaded`] it came from.
    generation: u64,
    /// Whether it changed since it was last sent to be prepared.
    dirty: bool,
}

impl Editing {
    fn arrived(generation: u64, preset: Option<Patch>, factory_mics: Option<Microphones>) -> Option<Self> {
        Some(Editing { preset: preset?, factory_mics, generation, dirty: false })
    }
}

impl Sound {
    /// The view of a session already playing.
    pub(crate) fn attach(session: Session) -> Self {
        let news = session.listen();
        let Now { generation, id, chosen, preset, factory, factory_mics, panel, status, .. } = session.now();
        let saved = saved_presets(&id);
        Sound {
            session,
            news,
            editing: Editing::arrived(generation, preset, factory_mics),
            wanted: id,
            chosen,
            factory,
            saved,
            panel,
            status,
        }
    }

    /// Switches to another instrument; the old one rings on until the new one is ready and its notes end.
    pub(crate) fn select(&mut self, id: &str) {
        self.wanted = id.into();
        self.factory.clear();
        self.refresh_saved();
        self.select_preset(Chosen::First);
    }

    /// Switches to another preset of the instrument, the same way.
    pub(crate) fn select_preset(&mut self, chosen: Chosen) {
        self.chosen = chosen.clone();
        // The old preset no longer applies; edits wait for the new one.
        self.editing = None;
        self.status = Status::Preparing(self.wanted.clone());
        self.session.load(&self.wanted, chosen);
    }

    /// The instrument the window shows.
    pub(crate) fn wanted(&self) -> &str {
        &self.wanted
    }

    /// Where notes go and what the audio thread reports.
    pub(crate) fn output(&self) -> &dyn Output {
        self.session.output()
    }

    /// The preset playing.
    pub(crate) fn chosen(&self) -> &Chosen {
        &self.chosen
    }

    /// The instrument's factory presets, once it has loaded.
    pub(crate) fn factory_presets(&self) -> &[String] {
        &self.factory
    }

    /// The presets the user saved for this instrument.
    pub(crate) fn saved_presets(&self) -> &[String] {
        &self.saved
    }

    /// Looks again for saved presets, after saving one.
    pub(crate) fn refresh_saved(&mut self) {
        self.saved = saved_presets(&self.wanted);
    }

    /// Changes a parameter of the current preset; it is heard after [`Sound::commit`].
    /// Values outside the parameter's range are ignored.
    pub(crate) fn edit(&mut self, identifier: &str, value: f32) {
        if let Some(editing) = self.editing.as_mut() {
            let before = editing.preset.parameter(identifier).map(|p| p.value);
            if editing.preset.set(identifier, value).is_ok() && before.is_ok_and(|b| b != value) {
                editing.dirty = true;
            }
        }
    }

    /// The controls the instrument declares (an organ's stops, couplers
    /// and pedals), as the current preset holds them.
    pub(crate) fn controls(&self) -> Vec<Control> {
        self.patch().map_or_else(Vec::new, |patch| self.panel.controls(patch))
    }

    /// Changes a declared control in the current preset. The engine
    /// playing is told of it by a message, at once: nothing is prepared
    /// again for it.
    pub(crate) fn edit_control(&mut self, id: ControlId, value: f32) {
        if let Some(editing) = self.editing.as_mut() {
            self.panel.set(&mut editing.preset, id, value);
        }
    }

    /// Tells the stream that has just come in where the declared controls
    /// stand: it was prepared from the preset as it was when asked for,
    /// and a stop may have been drawn since.
    fn resend_controls(&self) {
        for control in self.controls() {
            self.session.output().apply(MidiMessage::Control { id: control.id, value: control.value });
        }
    }

    /// Changes the microphones of the current preset; heard after [`Sound::commit`].
    pub(crate) fn edit_mics(&mut self, f: impl FnOnce(&mut Microphones)) {
        let Some(editing) = self.editing.as_mut() else { return };
        let Some(preset) = editing.preset.keyed_mut() else { return };
        let setup = &mut preset.microphones;
        let before = setup.clone();
        f(setup);
        editing.dirty |= *setup != before;
    }

    /// Changes the effects of the current preset; heard after [`Sound::commit`].
    pub(crate) fn edit_effects(&mut self, f: impl FnOnce(&mut Preset)) {
        if let Some(editing) = self.editing.as_mut()
            && let Some(preset) = editing.preset.keyed_mut()
        {
            f(preset);
            editing.dirty = true;
        }
    }

    pub(crate) fn factory_mics(&self) -> Option<&Microphones> {
        self.editing.as_ref().and_then(|e| e.factory_mics.as_ref())
    }

    /// Prepares the instrument again with the edited preset (nothing to do
    /// if it has not changed since the last time).
    pub(crate) fn commit(&mut self) {
        let Some(editing) = self.editing.as_mut().filter(|e| e.dirty) else { return };
        editing.dirty = false;
        self.status = Status::Preparing(self.wanted.clone());
        self.session.prepare(&self.wanted, editing.preset.clone(), editing.generation);
    }

    /// Puts back a whole preset in place of the one being edited (the
    /// self-check restores its baseline) and prepares it.
    #[cfg(feature = "check")]
    pub(crate) fn restore(&mut self, preset: impl Into<Patch>) {
        if let Some(editing) = self.editing.as_mut() {
            editing.preset = preset.into();
            editing.dirty = true;
        }
        self.commit();
    }

    /// The preset the window shows, of whichever kind.
    pub(crate) fn patch(&self) -> Option<&Patch> {
        self.editing.as_ref().map(|e| &e.preset)
    }

    /// The preset the window shows, when a keyed instrument plays it.
    pub(crate) fn preset(&self) -> Option<&Preset> {
        self.patch()?.keyed()
    }

    /// The preset the window shows, when an organ plays it.
    pub(crate) fn organ(&self) -> Option<&OrganPreset> {
        self.patch()?.organ()
    }

    /// The generation of the preset the window shows, none while one is on
    /// its way: it changes with every preset that comes in, the window's own
    /// picks and the host's alike.
    pub(crate) fn loaded(&self) -> Option<u64> {
        self.editing.as_ref().map(|e| e.generation)
    }

    /// Takes the news; returns true when something changed.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(done) = self.news.try_recv() {
            changed = true;
            let latest = self.session.latest();
            match done {
                // Current unless a newer switch was asked for: edits asked
                // after it come as `Edited`.
                Done::Loaded { generation, now } if generation >= self.session.switched() => {
                    let Now { id, chosen, preset, factory, factory_mics, panel, .. } = *now;
                    self.panel = panel;
                    if id != self.wanted {
                        self.wanted = id;
                        self.refresh_saved();
                    }
                    self.chosen = chosen;
                    self.factory = factory;
                    self.editing = Editing::arrived(generation, preset, factory_mics);
                }
                Done::Loaded { .. } => {}
                Done::Edited(edits) => {
                    if let Some(editing) = self.editing.as_mut() {
                        for (identifier, value) in edits {
                            let _ = editing.preset.set(&identifier, value);
                        }
                    }
                }
                Done::Playing { generation, rate } => {
                    if generation == latest {
                        self.status = Status::Playing { rate };
                    }
                    self.resend_controls();
                }
                Done::Failed { generation, error } => {
                    if generation.is_none_or(|g| g == latest) {
                        self.status = Status::Silent(error);
                    }
                }
            }
        }
        changed
    }
}
