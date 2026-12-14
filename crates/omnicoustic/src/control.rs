//! The controls an instrument declares beside its keys and the pedal
//! inputs: an organ's stops, couplers, tremulants and pedals. A window
//! draws whatever is declared, a [`MidiMessage::Control`] plays one, and
//! the [`Panel`] writes it into the patch, so the patch saved or prepared
//! again has the controls as they stand.
//!
//! [`MidiMessage::Control`]: crate::MidiMessage::Control
use crate::Patch;
use std::sync::Arc;

/// Which of an instrument's controls: its place in the list the
/// instrument declares for a patch ([`Panel::controls`]). It holds for
/// that patch and the players prepared from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ControlId(pub(crate) u32);

impl ControlId {
    /// Its place in the declared list.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// One declared control, as the patch holds it.
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    pub id: ControlId,
    pub name: String,
    pub place: Place,
    pub kind: ControlKind,
    /// A switch is 0 (off) or 1; a dial is within its range.
    pub value: f32,
    /// The MIDI controller that plays it, on any channel, its 7-bit value
    /// across the dial's range ([`crate::MidiMessage::Controller`]).
    pub controller: Option<u8>,
    /// The patch's parameters that are this control's own (a stop's
    /// voicing, a tremulant's motion), for a window to show with it. They
    /// are set like any parameter, and heard when the patch is prepared
    /// again.
    pub settings: Vec<Setting>,
}

/// One of a control's own parameters ([`Control::settings`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setting {
    /// What it is called beside its control.
    pub label: &'static str,
    /// The parameter's identifier in the patch.
    pub parameter: &'static str,
}

impl Control {
    /// The dial's value a controller's 7-bit `value` plays; a switch is on
    /// from the middle up.
    pub fn at_controller(&self, value: u8) -> f32 {
        let turn = f32::from(value) / 127.0;
        match self.kind {
            ControlKind::Switch => turn.round(),
            ControlKind::Dial { min, max, .. } => min + (max - min) * turn,
        }
    }
}

impl Control {
    /// Whether a switch is on.
    pub fn on(&self) -> bool {
        self.value >= 0.5
    }
}

/// Where a control belongs on the instrument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// With one of the instrument's keyboards (an organ's stops).
    Keyboard(usize),
    /// On the instrument's panel, with the others of the group's name.
    Group(&'static str),
    /// It is this parameter of the patch, played without preparing again.
    Parameter(&'static str),
}

/// What a control is to the hand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ControlKind {
    Switch,
    /// A continuous control, and where it rests.
    Dial {
        min: f32,
        max: f32,
        rest: f32,
    },
}

/// One kind of instrument's controls.
pub(crate) trait Declares: Send + Sync {
    /// The controls of `patch`, each [`ControlId`] its place in the list;
    /// none for a patch of another kind.
    fn controls(&self, patch: &Patch) -> Vec<Control>;
    /// Writes a control's value into `patch`.
    fn set(&self, patch: &mut Patch, id: ControlId, value: f32);
}

/// An instrument's controls, apart from the instrument: a window keeps it
/// to draw them and to keep its patch in step ([`crate::Instrument::panel`]).
/// An instrument that declares none has an empty one, the default.
#[derive(Clone, Default)]
pub struct Panel(Option<Arc<dyn Declares>>);

impl std::fmt::Debug for Panel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Panel").finish_non_exhaustive()
    }
}

impl Panel {
    pub(crate) fn of(declares: impl Declares + 'static) -> Self {
        Panel(Some(Arc::new(declares)))
    }

    /// The controls of `patch`, in the instrument's order.
    pub fn controls(&self, patch: &Patch) -> Vec<Control> {
        self.0.as_ref().map_or_else(Vec::new, |declares| declares.controls(patch))
    }

    /// Writes a control's value into `patch`, as the engine takes it from a
    /// [`crate::MidiMessage::Control`]; an unknown control leaves the patch as it is.
    pub fn set(&self, patch: &mut Patch, id: ControlId, value: f32) {
        if let Some(declares) = &self.0 {
            declares.set(patch, id, value);
        }
    }
}
