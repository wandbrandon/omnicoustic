//! An organ's console in the window: which keyboard the keys play, and
//! the controls the instrument declares (its stops, couplers, tremulants
//! and pedals). A change goes to the engine as a message, at once, and
//! into the preset the window holds, so that the preset saved or prepared
//! again has the console as it stands.
use crate::window::{Deck, Omni, Target, chip, knob_range, label};
use crate::{MUTED, TEXT, hex, model, stage};
use gpui_kit::*;
use omnicoustic::{Control, ControlId, ControlKind, Mapping, MidiMessage, Place};

/// The keyboards, the pedalboard first: the engine's order.
pub(crate) const KEYBOARDS: [&str; 4] = ["Pedal", "Manual I", "Manual II", "Manual III"];
/// The keyboard the keys play when an organ comes in: the one its MIDI
/// mapping starts on.
pub(crate) const MAIN_MANUAL: usize = omnicoustic::MAIN_KEYBOARD as usize;
/// The ways MIDI devices play an organ's keyboards, as the MIDI node names them.
pub(crate) const MAPPINGS: [&str; 3] = ["One keyboard", "Split", "Four keyboards"];

/// The size of the knobs of a control's own settings.
const SETTING_KNOB: f32 = 28.;
/// The size of the console's pedals.
const PEDAL_KNOB: f32 = 36.;

/// The box the self-check finds a declared control by.
pub(crate) fn control_tag(id: ControlId) -> String {
    format!("control:{}", id.index())
}

impl Omni {
    /// Sets a declared control (a switch 0 or 1): tells the engine, and
    /// writes it into the preset.
    pub(crate) fn set_control(&mut self, id: ControlId, value: f32) {
        self.sound.edit_control(id, value);
        self.sound.output().apply(MidiMessage::Control { id, value });
        self.redraw_speaking();
    }

    /// The pipes of the keys held speak, or fall silent, as the console
    /// now stands.
    fn redraw_speaking(&mut self) {
        let Some(speaks) = self.keyboard().map(|keyboard| self.speaks(keyboard)) else { return };
        for key in (0..128u8).filter(|k| self.rings.down[*k as usize]) {
            let note = self.model.sounding(key) as usize;
            self.rings.energy[note] = if speaks { self.rings.energy[note].max(0.8) } else { 0. };
        }
    }

    /// Plays `keyboard` from the window's keys, and from a MIDI keyboard
    /// on the first channel; the keys held on the last one are let go.
    pub(crate) fn select_keyboard(&mut self, keyboard: usize) {
        let Deck::Organ { keyboard: played, .. } = &mut self.deck else { return };
        if keyboard == *played {
            return;
        }
        *played = keyboard;
        let down = self.rings.down;
        for key in (0..128u8).filter(|k| down[*k as usize]) {
            self.note_off(key);
        }
        // A one-keyboard mapping plays the keyboard shown.
        let keyboards = self.sound.output().keyboards();
        keyboards.set(keyboards.mapping().on(keyboard as u8));
        self.model = model::organ(keyboard);
        self.views = stage::views(&self.model);
        self.fit = stage::fit(&self.model);
        // Another keyboard is another picture: the view goes to it at once.
        self.camera = None;
    }

    /// Which of [`MAPPINGS`] MIDI devices play by.
    pub(crate) fn mapping(&self) -> usize {
        match self.sound.output().keyboards().mapping() {
            Mapping::One { .. } => 0,
            Mapping::Split { .. } => 1,
            Mapping::Channels => 2,
        }
    }

    /// Plays MIDI devices by one of [`MAPPINGS`], the one-keyboard ones on
    /// the keyboard shown.
    pub(crate) fn set_mapping(&mut self, index: usize) {
        let keyboard = self.keyboard().unwrap_or(MAIN_MANUAL) as u8;
        self.sound.output().keyboards().set(match index {
            0 => Mapping::One { keyboard },
            1 => Mapping::Split { keyboard },
            _ => Mapping::Channels,
        });
    }

    /// How MIDI devices play the organ: the mapping, as chips, and what it does.
    pub(crate) fn mapping_chooser(&self, cx: &mut Context<Self>) -> Div {
        let chosen = self.mapping();
        let shown = KEYBOARDS.get(self.keyboard().unwrap_or(MAIN_MANUAL)).copied().unwrap_or("the keyboard");
        let does = match chosen {
            0 => format!("Every channel plays {shown}, the keyboard shown."),
            1 => format!("Keys below C3 play the pedalboard an octave up, the others {shown} an octave down."),
            _ => "Channel 1 plays the pedalboard, channels 2 to 4 the manuals.".to_owned(),
        };
        let chips = MAPPINGS.iter().enumerate().map(|(index, name)| {
            chip(div().id(SharedString::from(format!("mapping-{index}"))), index == chosen, 1.)
                .h(px(26.))
                .px(px(12.))
                .rounded(px(13.))
                .child(*name)
                .child(self.at(format!("midi:mapping:{index}")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_mapping(index);
                    cx.notify();
                }))
        });
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(label("Keyboards", 13., TEXT))
            .child(div().flex().gap(px(6.)).children(chips))
            .child(div().text_size(px(13.)).text_color(hex(MUTED, 1.)).child(does))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(hex(MUTED, 1.))
                    .child("The mod wheel is the crescendo pedal, the expression controller the first box's."),
            )
    }

    /// Whether a key of `keyboard` sounds a pipe as the console stands;
    /// until the preset is in, a key is taken to speak.
    pub(crate) fn speaks(&self, keyboard: usize) -> bool {
        self.sound.organ().is_none_or(|preset| omnicoustic::console::speaks(preset, keyboard))
    }

    /// A declared switch, as a chip.
    fn control_chip(&self, control: &Control, cx: &mut Context<Self>) -> Stateful<Div> {
        let (id, on) = (control.id, control.on());
        chip(div().id(SharedString::from(control_tag(id))), on, 1.)
            .h(px(26.))
            .px(px(9.))
            .flex_none()
            .whitespace_nowrap()
            .child(control.name.clone())
            .child(self.at(control_tag(id)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // Its own settings are shown once it is touched; the right
            // button shows them without switching it.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.voiced = Some(id);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.voiced = Some(id);
                this.set_control(id, if on { 0. } else { 1. });
                cx.notify();
            }))
    }

    /// A parameter as a small knob under `name`.
    fn setting_knob(&self, name: &str, identifier: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.param(identifier)?;
        let id = p.identifier;
        let (lo, hi) = knob_range(id, p.min, p.max);
        let dial = self.knob_dial(
            format!("knob-{id}"),
            format!("knob:{id}"),
            Target::Param(id),
            p.value.clamp(lo, hi),
            (lo, hi),
            p.default.clamp(lo, hi),
            SETTING_KNOB,
            1.,
            cx,
        );
        Some(self.knob_column(dial, name, p.text, Some(id), 2., SETTING_KNOB, 1.))
    }

    /// The settings of the control touched last among `controls` (a
    /// stop's voicing, a tremulant's motion), under its name; before one
    /// is touched, the first that has any.
    fn settings_of(&self, controls: &[Control], cx: &mut Context<Self>) -> Option<Div> {
        let with_settings = || controls.iter().filter(|c| !c.settings.is_empty());
        let shown = with_settings().find(|c| Some(c.id) == self.voiced).or_else(|| with_settings().next())?;
        let knobs = shown.settings.iter().filter_map(|s| self.setting_knob(s.label, s.parameter, cx));
        // A control of a group goes by the group's name: "Tremulant 1".
        let caption = match shown.place {
            Place::Group(group) => format!("{} {}", group.trim_end_matches('s'), shown.name),
            Place::Keyboard(_) | Place::Parameter(_) => shown.name.clone(),
        };
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .child(label(&caption, 10., TEXT).child(self.at("settings:of")))
                .child(div().flex().gap(px(4.)).children(knobs)),
        )
    }

    /// The controls of a keyboard (an organ's stops): each a switch.
    pub(crate) fn keyboard_deck(&self, keyboard: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = div().flex_1().min_h(px(0.)).w_full().flex().flex_wrap().items_center().justify_center().gap(px(5.));
        if self.sound.patch().is_none() {
            return row.into_any_element();
        }
        let stops: Vec<Stateful<Div>> = self
            .sound
            .controls()
            .iter()
            .filter(|c| c.place == Place::Keyboard(keyboard) && c.kind == ControlKind::Switch)
            .map(|c| self.control_chip(c, cx))
            .collect();
        if stops.is_empty() {
            return row.child(label("No stops on this keyboard", 11., MUTED)).into_any_element();
        }
        // Beside the stops: the voicing of the stop touched last, and the
        // keyboard's division, all its stops together.
        let of_keyboard: Vec<Control> =
            self.sound.controls().into_iter().filter(|c| c.place == Place::Keyboard(keyboard)).collect();
        let division = [("Division", "gain"), ("Presence", "presence")]
            .into_iter()
            .filter_map(|(name, part)| self.setting_knob(name, &format!("keyboard_{keyboard}_{part}"), cx))
            .collect::<Vec<_>>();
        div()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(10.))
            .child(row.children(stops))
            .children(self.settings_of(&of_keyboard, cx))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .child(label(KEYBOARDS.get(keyboard).copied().unwrap_or("Keyboard"), 10., TEXT))
                    .child(div().flex().gap(px(4.)).children(division)),
            )
            .into_any_element()
    }

    /// The panel's controls: the switches under their groups' names (an
    /// organ's couplers, tremulants and Tutti), the dials as knobs (its
    /// pedals).
    pub(crate) fn console_deck(&self, cx: &mut Context<Self>) -> AnyElement {
        let row = div().flex_1().min_h(px(0.)).w_full().flex().items_center().justify_center().gap(px(12.));
        let mut groups: Vec<(&'static str, Vec<Stateful<Div>>)> = Vec::new();
        let mut dials = Vec::new();
        for control in self.sound.controls() {
            let Place::Group(group) = control.place else { continue };
            match control.kind {
                ControlKind::Switch => {
                    let chip = self.control_chip(&control, cx);
                    match groups.iter_mut().find(|(name, _)| *name == group) {
                        Some((_, chips)) => chips.push(chip),
                        None => groups.push((group, vec![chip])),
                    }
                }
                ControlKind::Dial { min, max, rest } => {
                    let tag = control_tag(control.id);
                    let target = Target::Control(control.id);
                    let dial =
                        self.knob_dial(tag.clone(), tag, target, control.value, (min, max), rest, PEDAL_KNOB, 1., cx);
                    let shown = format!("{:.0} %", (control.value - min) / (max - min) * 100.);
                    dials.push(self.knob_column(dial, &control.name, shown, None, 2., PEDAL_KNOB, 1.));
                }
            }
        }
        let groups = groups.into_iter().map(|(name, chips)| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .child(label(name, 10., MUTED))
                .child(div().flex().gap(px(5.)).children(chips))
        });
        let grouped: Vec<Control> =
            self.sound.controls().into_iter().filter(|c| matches!(c.place, Place::Group(_))).collect();
        row.children(groups).children(self.settings_of(&grouped, cx)).children(dials).into_any_element()
    }
}
