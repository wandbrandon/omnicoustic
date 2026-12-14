//! The main window: the patch as a node graph, and nothing else. What the
//! signal passes through is a node; what only describes a node is a setting
//! on it. A node shows its
//! animation and a few main knobs; its Open button fills the window with it.
use crate::catalog::{Catalog, Lettering, Shape};
use crate::console::{KEYBOARDS, MAIN_MANUAL};
use crate::flow::Rect;
use crate::graph::{Carries, Graph, GraphHost, Node, Pin, PinId, Space, Wire};
use crate::mics::{self, Field, Technique, Toggle};
use crate::midi::Midi;
use crate::model::{self, Model, Pedal};
use crate::paint::{self, hex};
use crate::sound::{Chosen, Sound, Status};
use crate::stage::{self, Angle, Camera, Fit, Look, Mic, Orbit, Pedals, Prim, Rings, Shot, View};
use crate::{GROUND, MUTED, PANEL, TEXT, YELLOW as YELLOW_HEX, glass, loudness};
use gpui_kit::component::Selectable;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::popover::Popover as KitPopover;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{VirtualListScrollHandle, v_virtual_list};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use omnicoustic::parameters::Kind;
use omnicoustic::session::{self, Heard, Output, Session};
use omnicoustic::{EFFECT_SLOTS, EFFECT_TYPES, EffectControl, EffectType, MidiMessage, PedalInput, Place};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

pub(crate) const TITLE_BAR: f32 = 52.;
/// The row of main knobs under a node's 3D view.
const KNOB_ROW: f32 = 84.;
/// The open Instrument's panel of settings.
const OPEN_DECK: f32 = 170.;
/// The small Microphones' mixer.
const MIC_MIX: f32 = 160.;
/// The open Microphones' panel along the bottom, with the mixer in it.
const OPEN_TECH: f32 = 346.;
/// How far a drag turns the microphones' stage, in radians per point.
const ORBIT_PER_PIXEL: f32 = 0.008;
const STRIP: f32 = 84.;
const FADER: f32 = 112.;
const INSPECTOR: f32 = 240.;
/// An effect node's width, and one with five main knobs.
const EFFECT: f32 = 204.;
const WIDE_EFFECT: f32 = 236.;
/// The space between nodes along the chain.
const NODE_GAP: f32 = 28.;
const ADD_MENU_WIDTH: f32 = 300.;
/// The library's instruments: a card's size, the gap around them, a family's heading and the room above it.
const CARD_WIDTH: f32 = 190.;
const CARD_HEIGHT: f32 = 64.;
const CARD_GAP: f32 = 4.;
const HEADING: f32 = 22.;
const FAMILY_GAP: f32 = 16.;
/// The library's presets: the column's width, a row's height with the gap under it, and a heading's.
const PRESET_LIST: f32 = 240.;
const PRESET_ROW: f32 = 32.;
const PRESET_HEADING: f32 = 20.;
const PRESET_GAP: f32 = 12.;

/// A row of the library's instruments: a family's heading (the first has nothing above it), or cards.
enum Shelf {
    Heading(crate::catalog::Family, bool),
    Cards(Vec<usize>),
}

/// A row of the library's presets: a heading (with room above it if something is), or a preset and its label.
enum PresetRow {
    Heading(&'static str, bool),
    Preset(Chosen, String),
}
/// The instruments' case, new and worn.
const BODY: [f32; 3] = [62., 58., 54.];
const WORN: [f32; 3] = [74., 64., 54.];

// The nodes that can be in the graph, in signal order.
pub(crate) const MIDI_NODE: usize = 0;
pub(crate) const BOUNCE_NODE: usize = 1;
pub(crate) const NOTE_EFFECTS_NODE: usize = 2;
pub(crate) const INSTRUMENT_NODE: usize = 3;
pub(crate) const MICS_NODE: usize = 4;
/// The first of the effects, one node per slot of the rack.
pub(crate) const FX_NODE: usize = 5;
pub(crate) const REVERB_NODE: usize = FX_NODE + EFFECT_SLOTS;
pub(crate) const OUTPUT_NODE: usize = REVERB_NODE + 1;
const NODES: usize = OUTPUT_NODE + 1;

const fn pin(carries: Carries) -> Pin {
    Pin { carries }
}

const GESTURES_IN: &[Pin] = &[pin(Carries::Gestures)];
const GESTURES_OUT: &[Pin] = &[pin(Carries::Gestures)];
const FIELD_IN: &[Pin] = &[pin(Carries::SoundField)];
const FIELD_OUT: &[Pin] = &[pin(Carries::SoundField)];
const AUDIO_IN: &[Pin] = &[pin(Carries::Audio)];
const AUDIO_OUT: &[Pin] = &[pin(Carries::Audio)];

fn patch() -> Vec<Node> {
    // Centred on one line, so the chain reads straight across.
    let node = |title: &'static str,
                width: f32,
                height: f32,
                inputs: &'static [Pin],
                outputs: &'static [Pin],
                removable: bool| Node {
        title: title.into(),
        at: point(0., 160. - height / 2.),
        width,
        height,
        inputs,
        outputs,
        opens: true,
        resting: false,
        present: !removable,
        removable,
    };
    let mut nodes = vec![
        node("MIDI", 130., 170., &[], GESTURES_OUT, false),
        node("Bounce", 170., 130., GESTURES_IN, GESTURES_OUT, true),
        node("Note effects", 170., 130., GESTURES_IN, GESTURES_OUT, true),
        node("Instrument", 220., 280., GESTURES_IN, FIELD_OUT, false),
        node("Microphones", 270., 280. + MIC_MIX, FIELD_IN, AUDIO_OUT, false),
    ];
    nodes.extend((0..EFFECT_SLOTS).map(|_| node("Effect", EFFECT, 160., AUDIO_IN, AUDIO_OUT, true)));
    nodes.extend([
        node("Reverb", EFFECT, 160., AUDIO_IN, AUDIO_OUT, true),
        node("Output", 150., 170., AUDIO_IN, &[], false),
    ]);
    nodes
}

/// What can be added to the graph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Item {
    Effect(&'static EffectType),
    Reverb,
    Bounce,
    NoteEffects,
}

impl Item {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Item::Effect(effect) => effect.name,
            Item::Reverb => "Reverb",
            Item::Bounce => "Bounce",
            Item::NoteEffects => "Note effects",
        }
    }
}

/// What floats over the window: one at a time, and Escape or a press
/// elsewhere closes it.
#[derive(Debug, Default)]
pub(crate) enum Popover {
    #[default]
    None,
    Library,
    Help,
    AddMenu(AddMenu),
    /// The model menu of a mic's strip, in the open Microphones.
    MicModels(usize),
}

impl Popover {
    fn is_library(&self) -> bool {
        matches!(self, Popover::Library)
    }

    fn is_help(&self) -> bool {
        matches!(self, Popover::Help)
    }

    fn is_add_menu(&self) -> bool {
        matches!(self, Popover::AddMenu(_))
    }

    fn is_mic_models(&self) -> bool {
        matches!(self, Popover::MicModels(_))
    }
}

/// The list of what can be added, where it was asked for.
#[derive(Debug)]
pub(crate) struct AddMenu {
    at: Point<Pixels>,
    /// The node to insert after, if it was asked for on a wire.
    pub(crate) after: Option<usize>,
    /// What has been typed to narrow it.
    pub(crate) query: String,
    /// What is being dragged out of it.
    placing: Option<Placing>,
}

impl AddMenu {
    fn new(at: Point<Pixels>, after: Option<usize>) -> Self {
        AddMenu { at, after, query: String::new(), placing: None }
    }
}

/// An item dragged out of the add menu: where the drag began and is now.
#[derive(Clone, Copy, Debug)]
struct Placing {
    item: Item,
    from: Point<Pixels>,
    to: Point<Pixels>,
}

/// Whether an optional node is in the graph: as the preset's settings say,
/// or as the hand left it where they can't say it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Presence {
    #[default]
    FromPreset,
    /// Put in with its settings at rest (note effects).
    Added,
    /// Taken out although its settings keep it (the reverb: its switch off
    /// alone only bypasses it).
    Removed,
}

impl Presence {
    /// Whether the node is in, `by_settings` being what the preset's settings say.
    fn present(self, by_settings: bool) -> bool {
        match self {
            Presence::FromPreset => by_settings,
            Presence::Added => true,
            Presence::Removed => false,
        }
    }
}

/// What the window keeps beside the preset it shows: every preset that
/// comes in, or is on its way, starts it afresh ([`Omni::reset_preset_view`]).
#[derive(Default)]
pub(crate) struct Shown {
    /// The preset's generation ([`Sound::loaded`]).
    generation: Option<u64>,
    pub(crate) reverb: Presence,
    pub(crate) note_effects: Presence,
    pub(crate) technique: Technique,
    /// The selected mic's mixer strip.
    pub(crate) mic_sel: usize,
}

/// A keyed instrument's sections: its own settings and those any model may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tab {
    Voicing,
    Body,
    Tuning,
    Action,
    Dynamics,
    Condition,
    Tone,
}

impl Tab {
    #[cfg(feature = "check")]
    pub(crate) const ALL: [Tab; 7] =
        [Tab::Voicing, Tab::Body, Tab::Tuning, Tab::Action, Tab::Dynamics, Tab::Condition, Tab::Tone];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Tab::Voicing => "Voicing",
            Tab::Body => "Body",
            Tab::Tuning => "Tuning",
            Tab::Action => "Action",
            Tab::Dynamics => "Dynamics",
            Tab::Condition => "Condition",
            Tab::Tone => "Tone",
        }
    }

    pub(crate) fn controls(self) -> &'static [Ctl] {
        match self {
            Tab::Voicing => VOICING,
            Tab::Body => BODY_CONTROLS,
            Tab::Tuning => TUNING,
            Tab::Action => ACTION,
            Tab::Dynamics => DYNAMICS,
            Tab::Condition => CONDITION,
            Tab::Tone => TONE,
        }
    }
}

/// An organ's sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OrganTab {
    /// A keyboard and its stops: 0 the pedalboard, then the manuals.
    Keyboard(usize),
    /// The couplers, tremulants and pedals.
    Console,
    Tuning,
    Action,
}

/// A violin's sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViolinTab {
    /// What the hands hold between the notes, and the body.
    Player,
    Bow,
    Playing,
    Hand,
    Strings,
    Tuning,
    Tone,
}

impl ViolinTab {
    fn title(self) -> &'static str {
        match self {
            ViolinTab::Player => "Player",
            ViolinTab::Bow => "Bow",
            ViolinTab::Playing => "Playing",
            ViolinTab::Hand => "Left hand",
            ViolinTab::Strings => "Strings",
            ViolinTab::Tuning => Tab::Tuning.title(),
            ViolinTab::Tone => Tab::Tone.title(),
        }
    }

    /// The section's knobs and switches; the player's bodies are the
    /// switches the violin declares, drawn beside them.
    fn controls(self) -> &'static [Ctl] {
        match self {
            ViolinTab::Player => VIOLIN_PLAYER,
            ViolinTab::Bow => VIOLIN_BOW,
            ViolinTab::Playing => VIOLIN_PLAYING,
            ViolinTab::Hand => VIOLIN_HAND,
            ViolinTab::Strings => VIOLIN_STRINGS,
            ViolinTab::Tuning => VIOLIN_TUNING,
            ViolinTab::Tone => VIOLIN_TONE,
        }
    }
}

/// A section of the Instrument, of a keyed instrument, of an organ or of
/// a violin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Section {
    Keyed(Tab),
    Organ(OrganTab),
    Violin(ViolinTab),
}

impl Section {
    const KEYED: [Section; 7] = [
        Section::Keyed(Tab::Voicing),
        Section::Keyed(Tab::Body),
        Section::Keyed(Tab::Tuning),
        Section::Keyed(Tab::Action),
        Section::Keyed(Tab::Dynamics),
        Section::Keyed(Tab::Condition),
        Section::Keyed(Tab::Tone),
    ];
    const ORGAN: [Section; 7] = [
        Section::Organ(OrganTab::Keyboard(0)),
        Section::Organ(OrganTab::Keyboard(1)),
        Section::Organ(OrganTab::Keyboard(2)),
        Section::Organ(OrganTab::Keyboard(3)),
        Section::Organ(OrganTab::Console),
        Section::Organ(OrganTab::Tuning),
        Section::Organ(OrganTab::Action),
    ];
    const VIOLIN: [Section; 7] = [
        Section::Violin(ViolinTab::Player),
        Section::Violin(ViolinTab::Bow),
        Section::Violin(ViolinTab::Playing),
        Section::Violin(ViolinTab::Hand),
        Section::Violin(ViolinTab::Strings),
        Section::Violin(ViolinTab::Tuning),
        Section::Violin(ViolinTab::Tone),
    ];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Section::Keyed(tab) => tab.title(),
            Section::Organ(OrganTab::Keyboard(k)) => KEYBOARDS.get(k).copied().unwrap_or("Keyboard"),
            Section::Organ(OrganTab::Console) => "Console",
            Section::Organ(OrganTab::Tuning) => Tab::Tuning.title(),
            Section::Organ(OrganTab::Action) => Tab::Action.title(),
            Section::Violin(tab) => tab.title(),
        }
    }

    /// The section's knobs and switches; an organ's keyboards and console
    /// are laid out by hand.
    pub(crate) fn controls(self) -> &'static [Ctl] {
        match self {
            Section::Keyed(tab) => tab.controls(),
            Section::Organ(OrganTab::Tuning) => TUNING,
            Section::Organ(OrganTab::Action) => ACTION,
            Section::Organ(OrganTab::Keyboard(_) | OrganTab::Console) => &[],
            Section::Violin(tab) => tab.controls(),
        }
    }
}

/// What the Instrument's deck shows: which kind of instrument it is, the
/// section open, and for an organ the keyboard the keys play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Deck {
    Keyed(Tab),
    Organ { tab: OrganTab, keyboard: usize },
    Violin(ViolinTab),
}

impl Deck {
    /// The deck an instrument of `shape` comes in on.
    fn first(shape: Shape) -> Self {
        match shape {
            Shape::PipeOrgan => Deck::Organ { tab: OrganTab::Keyboard(MAIN_MANUAL), keyboard: MAIN_MANUAL },
            Shape::Violin => Deck::Violin(ViolinTab::Player),
            _ => Deck::Keyed(Tab::Voicing),
        }
    }

    /// Whether the two decks are of the same kind of instrument.
    fn same_kind(self, other: Deck) -> bool {
        std::mem::discriminant(&self) == std::mem::discriminant(&other)
    }

    fn is_organ(self) -> bool {
        matches!(self, Deck::Organ { .. })
    }

    /// The section open.
    fn section(self) -> Section {
        match self {
            Deck::Keyed(tab) => Section::Keyed(tab),
            Deck::Organ { tab, .. } => Section::Organ(tab),
            Deck::Violin(tab) => Section::Violin(tab),
        }
    }
}

/// What a parameter is shown as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Form {
    /// A value in a range, turned.
    Knob,
    /// On or off.
    Switch,
    /// One of a few named values: a click goes to the next, the right
    /// button to the one before.
    Choice,
}

/// A parameter shown as a knob, an on/off switch or a choice.
#[derive(Clone, Copy)]
pub(crate) struct Ctl {
    pub(crate) id: &'static str,
    pub(crate) label: &'static str,
    pub(crate) form: Form,
}

const fn knob(id: &'static str, label: &'static str) -> Ctl {
    Ctl { id, label, form: Form::Knob }
}

const fn switch(id: &'static str, label: &'static str) -> Ctl {
    Ctl { id, label, form: Form::Switch }
}

const fn choice(id: &'static str, label: &'static str) -> Ctl {
    Ctl { id, label, form: Form::Choice }
}

/// The value `steps` on from `value` among a choice's whole values
/// `min..=max`, around its ends.
pub(crate) fn stepped(value: f32, (min, max): (f32, f32), steps: f32) -> f32 {
    min + (value - min + steps).rem_euclid(max - min + 1.)
}

const VOICING: &[Ctl] = &[
    knob("hammer_hardness", "Hardness"),
    knob("hammer_noise", "Hammer noise"),
    knob("hammer_tone", "Hammer tone"),
    knob("strike_point", "Strike point"),
    knob("soft_level", "Soft level"),
    knob("hammer_hardness_piano", "Piano"),
    knob("hammer_hardness_mezzo", "Mezzo"),
    knob("hammer_hardness_forte", "Forte"),
];
const BODY_CONTROLS: &[Ctl] = &[
    knob("string_length", "String length"),
    knob("impedance", "Impedance"),
    knob("sympathetic_resonance", "Sympathetic"),
    knob("duplex_scale_resonance", "Duplex"),
    knob("lid_position", "Lid"),
    knob("impedance_cutoff", "Cutoff"),
    knob("q_factor", "Slope"),
    knob("quadratic_effect", "Quadratic"),
];
const TUNING: &[Ctl] = &[
    knob("diapason", "Diapason"),
    knob("temperament", "Temperament"),
    knob("unison", "Unison"),
    knob("octave_stretching", "Stretch"),
    knob("unison_balance", "Balance"),
    knob("stretch_tuning_roughness", "Roughness"),
    knob("direct_sound", "Direct sound"),
    knob("smear", "Smear"),
];
const ACTION: &[Ctl] = &[
    knob("damper_noise", "Dampers"),
    knob("key_release_noise", "Release"),
    knob("damping_duration", "Damping"),
    switch("action_noises_switch", "Noises"),
    knob("damper_position", "Position"),
    knob("last_damper", "Last damper"),
    knob("noise_volume", "Key and stop noises"),
];
const DYNAMICS: &[Ctl] = &[knob("dynamics", "Amount")];
/// What the Instrument node shows without opening.
const INSTRUMENT_MAIN: &[Ctl] =
    &[knob("hammer_hardness", "Hardness"), knob("dynamics", "Dynamics"), knob("condition", "Mint–Worn")];
/// The same of an organ.
const ORGAN_MAIN: &[Ctl] = &[knob("diapason", "Diapason"), knob("noise_volume", "Noises")];
/// The same of a violin.
const VIOLIN_MAIN: &[Ctl] =
    &[knob("expression", "Expression"), knob("bow_pressure", "Pressure"), knob("vibrato_depth", "Vibrato")];
const VIOLIN_PLAYER: &[Ctl] = &[knob("expression", "Expression"), knob("vibrato_depth", "Vibrato")];
const VIOLIN_BOW: &[Ctl] = &[
    knob("bow_pressure", "Pressure"),
    knob("bow_position", "Position"),
    knob("bow_accent", "Accent"),
    knob("attack_speed", "Attack"),
    knob("rosin", "Rosin"),
    knob("bow_noise", "Noise"),
    knob("bow_wander", "Wander"),
    knob("dynamic_transitions", "Transitions"),
];
const VIOLIN_PLAYING: &[Ctl] = &[
    choice("play_mode", "Play"),
    choice("lines", "Lines"),
    choice("harmonics", "Harmonics"),
    choice("tremolo", "Tremolo"),
    switch("sordino", "Sordino"),
    choice("strings_model", "Strings"),
    choice("position", "Fingering"),
    choice("gesture", "Gesture"),
];
const VIOLIN_HAND: &[Ctl] = &[
    knob("vibrato_rate", "Vibrato rate"),
    knob("vibrato_random", "Wander"),
    knob("vibrato_fade", "Fade in"),
    knob("random_finger", "Finger"),
    choice("legato", "Wide slurs"),
    knob("portamento", "Portamento"),
    knob("glide_split", "Glide split"),
];
const VIOLIN_STRINGS: &[Ctl] = &[
    knob("string_resonance", "Resonance"),
    knob("open_strings", "Open strings"),
    choice("muting", "Muting"),
    knob("pluck_tone", "Pluck tone"),
    knob("pluck_interference", "Fingerboard"),
    knob("ambience_reflections", "Reflections"),
    knob("ambience_mix", "Ambience"),
];
const VIOLIN_TUNING: &[Ctl] = &[
    knob("diapason", "Diapason"),
    knob("transpose", "Transpose"),
    knob("stretch", "Stretch"),
    knob("bend_down", "Bend down"),
    knob("bend_up", "Bend up"),
    knob("lowest_string", "Lowest string"),
];
const VIOLIN_TONE: &[Ctl] = &[
    switch("tone_switch", "On"),
    knob("tone_low", "Low"),
    knob("tone_mid", "Mid"),
    knob("tone_mid_frequency", "Mid frequency"),
    knob("tone_high", "High"),
    switch("timbre_switch", "Harmonics"),
    knob("timbre_a_gain", "Harmonic A"),
    knob("timbre_b_gain", "Harmonic B"),
];
const CONDITION: &[Ctl] = &[knob("condition", "Mint–Worn"), knob("condition_seed", "Variation")];
const TONE: &[Ctl] = &[switch("equalizer_switch", "On"), knob("resonance_duration", "Resonance")];
const BOUNCE: &[Ctl] = &[
    knob("bounce_delay", "Delay"),
    knob("bounce_velocity_sensitivity", "Velocity"),
    knob("bounce_delay_loss", "Delay loss"),
    knob("bounce_velocity_loss", "Velocity loss"),
    knob("bounce_humanization", "Humanize"),
];
const NOTE_EFFECTS: &[Ctl] = &[
    knob("attack_envelope", "Attack"),
    knob("nfx_vibrato", "Vibrato"),
    knob("nfx_tremolo_depth", "Tremolo"),
    knob("nfx_lfo_rate", "Rate"),
    knob("nfx_onset_duration", "Onset"),
];
const MIDI_CONTROLS: &[Ctl] = &[knob("velocity_offset", "Velocity"), knob("damper_velocity_threshold", "Damper")];
const MIC_CONTROLS: &[Ctl] = &[knob("stereo_width", "Width"), knob("sound_speed", "Speed")];
/// The Output node's first two are what it shows without opening.
const OUTPUT_CONTROLS: &[Ctl] = &[
    knob("volume", "Volume"),
    switch("limiter_switch", "Limiter"),
    knob("limiter_sharpness", "Sharpness"),
    knob("limiter_threshold", "Threshold"),
    knob("limiter_gain", "Gain"),
];

/// The room after the rack: its switch, then its settings, the main ones first.
const REVERB_SWITCH: &str = "reverb_switch";
const REVERB_CONTROLS: &[Ctl] = &[
    knob("reverb_mix", "Mix"),
    knob("reverb_duration", "Duration"),
    knob("room_dimensions", "Room"),
    knob("reverb_pre_delay", "Pre-delay"),
    knob("reverb_early_reflections", "Reflections"),
    knob("reverb_tone", "Tone"),
    knob("reverb_highpass_cutoff", "Low cut"),
];

/// Every knob and switch on a node.
#[cfg(feature = "check")]
pub(crate) fn all_controls() -> Vec<Ctl> {
    let mut all: Vec<Ctl> = Tab::ALL.iter().flat_map(|t| t.controls().iter().copied()).collect();
    all.extend(Section::VIOLIN.iter().flat_map(|section| section.controls().iter().copied()));
    all.extend(
        MIDI_CONTROLS
            .iter()
            .chain(MIC_CONTROLS)
            .chain(OUTPUT_CONTROLS)
            .chain(BOUNCE)
            .chain(NOTE_EFFECTS)
            .chain(REVERB_CONTROLS)
            .copied(),
    );
    all.push(switch(REVERB_SWITCH, "Reverb"));
    all
}

/// A knob covers the useful part of a few wide parameter ranges.
pub(crate) fn knob_range(id: &str, min: f32, max: f32) -> (f32, f32) {
    match id {
        // A stop's volume goes down to silence; its knob stays where voicing happens.
        _ if id.starts_with("stop_") && id.ends_with("_volume") => (-24., max),
        "diapason" => (415., 466.),
        "volume" => (-60., 12.),
        "unison" => (0., 5.),
        "octave_stretching" => (0.95, 1.2),
        "string_length" => (0.8, 4.),
        "stereo_width" => (min, 2.),
        "sound_speed" => (250., 450.),
        "condition_seed" => (0., 10000.),
        _ => (min, max),
    }
}

/// A computer keyboard's home rows as a piano: A is C, W is C♯, and so on up to ; (E).
const TYPING: &str = "awsedftgyhujkolp;";

/// The demo: four arpeggiated chords with the sustain pedal changing between them.
fn demo_events() -> Vec<(f32, DemoEv)> {
    let mut ev = Vec::new();
    for (c, chord) in
        [[45u8, 57, 60, 64, 69, 72], [41, 53, 57, 60, 65, 69], [48, 55, 60, 64, 67, 72], [43, 55, 59, 62, 67, 71]]
            .iter()
            .enumerate()
    {
        let t0 = c as f32 * 2.;
        ev.push((t0, DemoEv::Pedal(false)));
        ev.push((t0 + 0.12, DemoEv::Pedal(true)));
        for (i, n) in chord.iter().enumerate() {
            let t = if i == 0 { t0 } else { t0 + 0.15 + i as f32 * 0.22 };
            ev.push((t, DemoEv::On(*n, if i == 0 { 0.95 } else { 0.7 + 0.05 * (i % 3) as f32 })));
            ev.push((t + 0.3, DemoEv::Off(*n)));
        }
    }
    ev.sort_by(|a, b| a.0.total_cmp(&b.0));
    ev
}

#[derive(Clone, Copy)]
enum DemoEv {
    On(u8, f32),
    Off(u8),
    Pedal(bool),
}

const DEMO_LENGTH: f32 = 8.;

/// The demo player: where in the phrase it is (kept while it is paused)
/// and, while it plays, the notes and the pedal it holds down.
pub(crate) struct Demo {
    t: f32,
    playing: Option<Held>,
    events: Vec<(f32, DemoEv)>,
}

/// What a playing demo holds down.
#[derive(Default)]
pub(crate) struct Held {
    pub(crate) pedal: bool,
    pub(crate) down: Vec<u8>,
}

impl Demo {
    fn new() -> Self {
        Demo { t: 0., playing: None, events: demo_events() }
    }

    pub(crate) fn playing(&self) -> bool {
        self.playing.is_some()
    }

    /// Whether the demo holds the sustain pedal down.
    pub(crate) fn pedal(&self) -> bool {
        self.playing.as_ref().is_some_and(|h| h.pedal)
    }

    fn play(&mut self) {
        self.playing.get_or_insert_default();
    }

    /// Pauses it, returning what it held down.
    pub(crate) fn stop(&mut self) -> Option<Held> {
        self.playing.take()
    }

    /// The events of the next `dt` seconds, the phrase looping.
    fn advance(&mut self, dt: f32) -> Vec<DemoEv> {
        let Some(held) = self.playing.as_mut() else { return Vec::new() };
        let (t0, t1) = (self.t, self.t + dt);
        let events: Vec<DemoEv> = self
            .events
            .iter()
            .filter(|(t, _)| (*t > t0 && *t <= t1) || (t1 > DEMO_LENGTH && *t <= t1 - DEMO_LENGTH))
            .map(|e| e.1)
            .collect();
        for e in &events {
            match *e {
                DemoEv::On(n, _) => held.down.push(n),
                DemoEv::Off(n) => held.down.retain(|d| *d != n),
                DemoEv::Pedal(on) => held.pedal = on,
            }
        }
        self.t = if t1 >= DEMO_LENGTH { t1 - DEMO_LENGTH } else { t1 };
        events
    }
}

/// What the left button holds, from its press to its release (the graph's
/// own gestures, and drags out of the add menu, aside).
#[derive(Clone, Copy, Default)]
enum Pointer {
    #[default]
    Free,
    /// A note played on the Instrument's stage.
    Note(u8),
    Drag(Drag),
}

/// What a drag changes.
#[derive(Clone, Copy)]
pub(crate) enum Target {
    Param(&'static str),
    Mic(Field),
    Effect(usize, &'static EffectControl),
    Control(omnicoustic::ControlId),
}

#[derive(Clone, Copy)]
enum Drag {
    /// A value following the pointer along one axis (up or right increases it).
    Value {
        target: Target,
        start: f32,
        vertical: bool,
        v0: f32,
        per_px: f32,
        lo: f32,
        hi: f32,
    },
    /// A mic following the pointer across the floor at its height, or up and
    /// down from `raise`: the pointer's y and the mic's height at the press.
    MicMove {
        slot: usize,
        raise: Option<(f32, f32)>,
    },
    MicAim {
        slot: usize,
    },
    /// The microphones' camera turned from where the press was.
    Orbit {
        x: f32,
        y: f32,
        from: Orbit,
    },
}

/// Tagged elements and their boxes in window pixels, filled while a frame is laid out.
pub(crate) type Layout = Rc<RefCell<Vec<(SharedString, Bounds<Pixels>)>>>;

pub struct Omni {
    pub(crate) catalog: Catalog,
    pub(crate) sel: usize,
    pub(crate) model: Model,
    pub(crate) views: [View; 3],
    pub(crate) fit: Fit,
    /// How the Instrument looks at the model: the keys, or inside it.
    pub(crate) angle: Angle,
    /// Scroll zoom over the keys and its sideways pan in pixels.
    pub(crate) zoom: f32,
    pub(crate) pan: f32,
    pub(crate) camera: Option<Camera>,
    pub(crate) mic_camera: Option<Camera>,
    /// How the hand has turned that camera.
    pub(crate) mic_orbit: Orbit,
    pub(crate) graph: Graph,
    /// Where the Instrument draws the model, in the window.
    pub(crate) play_viewport: [f32; 4],
    pub(crate) rings: Rings,
    pub(crate) ped: Pedals,
    pub(crate) deck: Deck,
    /// The microphones as drawn, gliding to the preset's positions.
    pub(crate) mics_now: Vec<Mic>,
    pub(crate) registers: Vec<bool>,
    pub(crate) octave: i32,
    pub(crate) popover: Popover,
    /// The add menu's search field, made when it is first opened, and what it tells the menu.
    add_input: Option<(Entity<InputState>, Subscription)>,
    /// How far the library's instruments and presets are scrolled.
    library_scroll: VirtualListScrollHandle,
    preset_scroll: VirtualListScrollHandle,
    pub(crate) shown: Shown,
    /// Where the chain last put each node, so moving it along keeps the hand's moves.
    chain_x: [f32; NODES],
    /// The window's size at the last frame.
    pub(crate) width: f32,
    height: f32,
    /// A short message in the status line (saved presets), and when it was posted.
    pub(crate) notice: Option<(String, Instant)>,
    pub(crate) recording: bool,
    pub(crate) demo: Demo,
    pub(crate) last: Instant,
    /// Seconds since the window opened: what moves the pulses on the wires.
    clock: f32,
    /// The output's level on each side, and the slower level of the room's tail.
    pub(crate) level: [f32; 2],
    tail: f32,
    pub(crate) shot: Option<Shot>,
    pub(crate) mic_shot: Option<Shot>,
    play_prims: Rc<Vec<Prim>>,
    mic_prims: Rc<Vec<Prim>>,
    pointer: Pointer,
    pub(crate) typed: HashMap<String, u8>,
    pub(crate) sound: Sound,
    /// The declared control touched last: its own settings are the ones shown.
    pub(crate) voiced: Option<omnicoustic::ControlId>,
    pub(crate) midi: Midi,
    pub(crate) focus: FocusHandle,
    /// Every tagged element's box in the last frame, for the self-check (`check`).
    pub(crate) layout: Layout,
}

impl std::fmt::Debug for Omni {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Omni").finish_non_exhaustive()
    }
}

impl Omni {
    /// Standalone: on the output `output` makes (the app's audio device),
    /// with the MIDI devices plugged in sending to the [`session::Target`] it is given.
    pub fn new(first: &str, output: impl FnOnce(session::Target) -> Arc<dyn Output>, cx: &mut Context<Self>) -> Self {
        let catalog = Catalog::load();
        let id = catalog.entries()[catalog.index(first).unwrap_or(0)].id.clone();
        let midi = Midi::new();
        let sound = Sound::attach(Session::start(&id, output(midi.target())));
        Self::with(catalog, sound, midi, cx)
    }

    /// Inside a plugin: on the host's output, showing what it plays.
    pub fn hosted(session: Session, heard: Heard, cx: &mut Context<Self>) -> Self {
        Self::with(Catalog::load(), Sound::attach(session), Midi::from_host(heard), cx)
    }

    fn with(catalog: Catalog, sound: Sound, midi: Midi, cx: &mut Context<Self>) -> Self {
        let sel = catalog.index(sound.wanted()).unwrap_or(0);
        let shape = catalog.entries()[sel].shape;
        if shape == Shape::PipeOrgan {
            // A window opened on an organ already playing shows its main
            // keyboard, and a one-keyboard mapping plays the one shown.
            let keyboards = sound.output().keyboards();
            keyboards.set(keyboards.mapping().on(MAIN_MANUAL as u8));
        }
        let model = model::build(&catalog.entries()[sel]);
        let views = stage::views(&model);
        let fit = stage::fit(&model);
        // Players are prepared on another thread, and MIDI devices play from theirs:
        // check on them even while nothing on screen moves.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(16)).await;
                let checked = this.update(cx, |v, cx| {
                    let prepared = v.poll_sound();
                    let plugged = v.midi.scan();
                    if v.take_midi() || prepared || plugged {
                        cx.notify();
                    }
                });
                if checked.is_err() {
                    break;
                }
            }
        })
        .detach();
        let layout = Layout::default();
        let mut graph = Graph::new(patch(), Rect { x: 0., y: TITLE_BAR, width: 1440., height: 1040. - TITLE_BAR });
        graph.rule = Some(Box::new(rewires));
        let marks = layout.clone();
        graph.mark = Some(Box::new(move |name| tag(&marks, name.into()).into_any_element()));
        Omni {
            sel,
            views,
            fit,
            model,
            angle: Angle::Keys,
            zoom: 1.,
            pan: 0.,
            camera: None,
            mic_camera: None,
            mic_orbit: Orbit::default(),
            graph,
            play_viewport: [0., 0., 1., 1.],
            rings: Rings::default(),
            ped: Pedals::default(),
            deck: Deck::first(shape),
            voiced: None,
            mics_now: Vec::new(),
            registers: vec![true, true, false],
            octave: 0,
            popover: Popover::None,
            add_input: None,
            library_scroll: VirtualListScrollHandle::new(),
            preset_scroll: VirtualListScrollHandle::new(),
            shown: Shown { generation: sound.loaded(), ..Shown::default() },
            chain_x: [0.; NODES],
            width: 1440.,
            height: 1040.,
            notice: None,
            recording: false,
            demo: Demo::new(),
            last: Instant::now(),
            clock: 0.,
            level: [0.; 2],
            tail: 0.,
            shot: None,
            mic_shot: None,
            play_prims: Rc::default(),
            mic_prims: Rc::default(),
            pointer: Pointer::Free,
            typed: HashMap::new(),
            sound,
            midi,
            catalog,
            focus: cx.focus_handle(),
            layout,
        }
    }

    /// Whether the engine has finished starting (playing, or silent with a reason).
    #[cfg(feature = "check")]
    pub fn ready(&self) -> bool {
        matches!(self.sound.status, Status::Playing { .. } | Status::Silent(_))
    }

    /// Where each tagged control is, by the middle of its box.
    pub fn places(&self) -> Vec<(String, (i32, i32))> {
        self.layout
            .borrow()
            .iter()
            .map(|(name, b)| (name.to_string(), (f32::from(b.center().x) as i32, f32::from(b.center().y) as i32)))
            .collect()
    }

    pub fn focus(&self) -> &FocusHandle {
        &self.focus
    }

    /// The starting angle and tab from the command line, and optionally a
    /// held chord (for snapshots).
    pub fn set_start(&mut self, angle: Option<&str>, tab: Option<&str>, chord: bool) {
        match angle {
            Some("mics") => self.graph.show_open(Some(MICS_NODE)),
            Some("inside") => {
                self.angle = Angle::Inside;
                self.graph.show_open(Some(INSTRUMENT_NODE));
            }
            Some("keys") => self.graph.show_open(Some(INSTRUMENT_NODE)),
            _ => {}
        }
        if let Some(t) = tab {
            let t = t.to_lowercase();
            let section = self.sections().iter().find(|x| x.title().to_lowercase().get(..3) == t.get(..3));
            if let Some(section) = section {
                self.show_section(*section);
            }
        }
        if chord {
            for n in [48, 55, 60, 64, 67] {
                self.note_on(n, 0.9);
            }
        }
    }

    /// Whether the instrument shown is a pipe organ.
    pub(crate) fn organ(&self) -> bool {
        self.deck.is_organ()
    }

    /// The keyboard of an organ the keys play (0 the pedalboard).
    pub(crate) fn keyboard(&self) -> Option<usize> {
        match self.deck {
            Deck::Organ { keyboard, .. } => Some(keyboard),
            Deck::Keyed(_) | Deck::Violin(_) => None,
        }
    }

    /// The Instrument's sections for the instrument shown.
    pub(crate) fn sections(&self) -> &'static [Section] {
        match self.deck {
            Deck::Keyed(_) => &Section::KEYED,
            Deck::Organ { .. } => &Section::ORGAN,
            Deck::Violin(_) => &Section::VIOLIN,
        }
    }

    /// The section open.
    pub(crate) fn section(&self) -> Section {
        self.deck.section()
    }

    /// The section an instrument comes in on.
    #[cfg(feature = "check")]
    pub(crate) fn first_section(&self) -> Section {
        Deck::first(self.catalog.entries()[self.sel].shape).section()
    }

    /// Shows a section of the Instrument; one of the other kind of
    /// instrument is not shown. An organ's keyboard whose stops are shown
    /// is also the one the keys play.
    pub(crate) fn show_section(&mut self, section: Section) {
        match (section, &mut self.deck) {
            (Section::Keyed(tab), Deck::Keyed(shown)) => *shown = tab,
            (Section::Organ(tab), Deck::Organ { tab: shown, .. }) => {
                *shown = tab;
                if let OrganTab::Keyboard(keyboard) = tab {
                    self.select_keyboard(keyboard);
                }
            }
            (Section::Violin(tab), Deck::Violin(shown)) => *shown = tab,
            // A section of another kind of instrument.
            (Section::Keyed(_) | Section::Organ(_) | Section::Violin(_), _) => {}
        }
    }

    pub(crate) fn pick(&mut self, index: usize) {
        self.show_instrument(index);
        self.sound.select(&self.catalog.entries()[index].id);
    }

    /// Takes what the engine has finished; a host can change the instrument too.
    fn poll_sound(&mut self) -> bool {
        let changed = self.sound.poll();
        if self.sound.wanted() != self.catalog.entries()[self.sel].id
            && let Some(index) = self.catalog.index(self.sound.wanted())
        {
            self.show_instrument(index);
        }
        if self.sound.loaded() != self.shown.generation {
            self.reset_preset_view();
        }
        changed
    }

    /// Another preset came in or is on its way, picked here or by the host
    /// (a project restored), or the self-check starts over: nothing the
    /// window kept of the last one carries over.
    pub(crate) fn reset_preset_view(&mut self) {
        self.shown = Shown { generation: self.sound.loaded(), ..Shown::default() };
        if let Pointer::Drag(_) = self.pointer {
            self.pointer = Pointer::Free;
        }
        // The add menu and the model menu offer what the last preset had.
        if matches!(self.popover, Popover::AddMenu(_) | Popover::MicModels(_)) {
            self.popover = Popover::None;
        }
        self.mic_camera = None;
        self.mics_now.clear();
    }

    /// The add menu, if it is open.
    pub(crate) fn add_menu(&self) -> Option<&AddMenu> {
        match &self.popover {
            Popover::AddMenu(menu) => Some(menu),
            _ => None,
        }
    }

    /// The add menu's search field, made when the menu is first open, and set to
    /// what the menu says is typed: what it says follows what is typed.
    fn make_add_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(typed) = self.add_menu().map(|menu| menu.query.clone()) else { return };
        let (input, _) = self.add_input.get_or_insert_with(|| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Type to search"));
            let follow = cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
                if let (InputEvent::Change, Popover::AddMenu(menu)) = (event, &mut this.popover) {
                    menu.query = input.read(cx).value().to_string();
                    cx.notify();
                }
            });
            (input, follow)
        });
        if input.read(cx).value() != typed {
            input.update(cx, |input, cx| input.set_value(typed, window, cx));
        }
    }

    /// What the window draws of an instrument: its model, angles and
    /// camera. Its preset comes after it ([`Omni::reset_preset_view`]).
    fn show_instrument(&mut self, index: usize) {
        self.stop_demo();
        self.panic_notes();
        self.sel = index;
        // An organ comes in on its main manual; another instrument of the
        // same kind keeps the section open.
        let first = Deck::first(self.catalog.entries()[index].shape);
        if first.is_organ() || !first.same_kind(self.deck) {
            self.deck = first;
        }
        self.model = model::build(&self.catalog.entries()[index]);
        self.views = stage::views(&self.model);
        self.fit = stage::fit(&self.model);
        self.camera = None;
        self.mic_orbit = Orbit::default();
        self.rings = Rings::default();
        self.zoom = 1.;
        self.pan = 0.;
    }

    /// Another preset of the instrument: its mics and effects change, the instrument doesn't.
    pub(crate) fn pick_preset(&mut self, chosen: Chosen) {
        self.stop_demo();
        self.panic_notes();
        self.sound.select_preset(chosen);
    }

    /// A preset's name without the instrument's, which is shown beside it.
    pub(crate) fn preset_label(&self, name: &str) -> String {
        let short = name.replace(&self.catalog.entries()[self.sel].name, "");
        let short = short.trim_matches(|c: char| c.is_whitespace() || c == '-' || c == '·');
        if short.is_empty() { name.to_string() } else { short.to_string() }
    }

    pub(crate) fn pedals(&self) -> Pedals {
        Pedals { sustain: self.ped.sustain || self.demo.pedal(), ..self.ped }
    }

    pub(crate) fn note_on(&mut self, key: u8, velocity: f32) {
        if !self.model.plays(key) {
            return;
        }
        self.strike(key, velocity);
        let velocity = (velocity * 127.).round().clamp(1., 127.) as u8;
        self.sound.output().apply(MidiMessage::NoteOn { channel: self.channel(), key, velocity });
    }

    pub(crate) fn note_off(&mut self, key: u8) {
        self.rings.release(key);
        self.sound.output().apply(MidiMessage::NoteOff { channel: self.channel(), key, velocity: 0 });
    }

    /// The channel the window's keys play on: an organ's keyboard.
    fn channel(&self) -> u8 {
        self.keyboard().unwrap_or(0) as u8
    }

    /// Draws a key going down and what it sounds: on an organ a pipe
    /// speaks only if the keyboard has a stop to play.
    fn strike(&mut self, key: u8, velocity: f32) {
        if self.keyboard().is_some_and(|keyboard| !self.speaks(keyboard)) {
            self.rings.down[key as usize] = true;
        } else {
            self.rings.strike(&self.model, key, velocity);
        }
    }

    pub(crate) fn send_pedal(&self, p: Pedal, on: bool) {
        let v = if on { 1. } else { 0. };
        // The drawn piano pedals are the inputs a piano preset assigns them to.
        let input = match p {
            Pedal::Sustain => PedalInput::Cc64,
            Pedal::Soft => PedalInput::Cc67,
            Pedal::Sostenuto => PedalInput::Cc66,
            Pedal::Harp(_) => return,
        };
        self.sound.output().apply(MidiMessage::Pedal(input, v));
    }

    fn toggle_pedal(&mut self, p: Pedal) {
        let on = match p {
            // The demo's pedal holds it down too, as drawn.
            Pedal::Sustain => {
                self.ped.sustain = !self.ped.sustain;
                self.ped.sustain || self.demo.pedal()
            }
            Pedal::Soft => {
                self.ped.soft = !self.ped.soft;
                self.ped.soft
            }
            Pedal::Sostenuto => {
                self.show_sostenuto(self.ped.sostenuto.is_none());
                self.ped.sostenuto.is_some()
            }
            Pedal::Harp(_) => return,
        };
        self.send_pedal(p, on);
    }

    fn show_sostenuto(&mut self, on: bool) {
        // The sostenuto catches the strings of the keys held when it goes down.
        self.ped.sostenuto = on.then(|| {
            let mut held = [false; 128];
            for k in (0..128u8).filter(|k| self.rings.down[*k as usize]) {
                held[self.model.sounding(k) as usize] = true;
            }
            held
        });
    }

    /// Draws what MIDI devices played (the engine already has it); true if anything came.
    pub(crate) fn take_midi(&mut self) -> bool {
        let messages: Vec<MidiMessage> = self.midi.messages().collect();
        for message in &messages {
            match *message {
                MidiMessage::NoteOn { key, velocity, .. } if self.model.plays(key) => {
                    self.strike(key, velocity as f32 / 127.);
                }
                MidiMessage::NoteOn { .. }
                | MidiMessage::Pedal(PedalInput::Cc69, _)
                | MidiMessage::PitchBend { .. }
                | MidiMessage::Program { .. }
                | MidiMessage::Pressure { .. }
                | MidiMessage::Tuning { .. }
                | MidiMessage::Unplayed
                | MidiMessage::Control { .. } => {}
                // The engine has moved the control that has this
                // controller; the preset shown follows it.
                MidiMessage::Controller { number, value, .. } => {
                    let played = self.sound.controls().into_iter().find(|c| c.controller == Some(number));
                    if let Some(control) = played {
                        self.sound.edit_control(control.id, control.at_controller(value));
                    }
                }
                MidiMessage::NoteOff { key, .. } => self.rings.release(key),
                MidiMessage::Pedal(PedalInput::Cc64, v) => self.ped.sustain = v >= 0.5,
                MidiMessage::Pedal(PedalInput::Cc67, v) => self.ped.soft = v >= 0.5,
                MidiMessage::Pedal(PedalInput::Cc66, v) => {
                    if self.ped.sostenuto.is_some() != (v >= 0.5) {
                        self.show_sostenuto(v >= 0.5);
                    }
                }
                MidiMessage::AllOff => {
                    self.rings.down = [false; 128];
                    self.rings.energy = [0.; 128];
                    self.ped = Pedals::default();
                }
            }
        }
        !messages.is_empty()
    }

    pub(crate) fn panic_notes(&mut self) {
        for k in 0..128u8 {
            self.rings.down[k as usize] = false;
        }
        self.rings.energy = [0.; 128];
        self.ped = Pedals::default();
        self.sound.output().apply(MidiMessage::AllOff);
    }

    /// Pauses the demo and lets go of what it held.
    pub(crate) fn stop_demo(&mut self) {
        let Some(held) = self.demo.stop() else { return };
        for n in held.down {
            self.note_off(n);
        }
        if held.pedal {
            self.send_pedal(Pedal::Sustain, self.ped.sustain);
        }
    }

    fn run_demo(&mut self, dt: f32) {
        for e in self.demo.advance(dt) {
            match e {
                DemoEv::On(n, v) => self.note_on(n, v),
                DemoEv::Off(n) => self.note_off(n),
                DemoEv::Pedal(on) => self.send_pedal(Pedal::Sustain, on || self.ped.sustain),
            }
        }
    }

    fn mic_targets(&self) -> Vec<Mic> {
        self.sound.preset().map_or_else(Vec::new, |p| stage::mics_of(&self.model, &p.microphones))
    }

    /// Advances the camera, mics, colour, rings and demo; true while anything still moves.
    fn advance(&mut self) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f32().min(0.05);
        self.last = now;
        let mut moving = self.poll_sound();
        if self.demo.playing() {
            self.run_demo(dt);
            moving = true;
        }
        let target = self.mic_targets();
        if self.mics_now.len() != target.len()
            || matches!(self.pointer, Pointer::Drag(Drag::MicMove { .. } | Drag::MicAim { .. }))
        {
            self.mics_now = target;
        } else {
            let k = 1. - (-dt * 8.).exp();
            for (m, t) in self.mics_now.iter_mut().zip(target) {
                for j in 0..3 {
                    let (d, a) = (t.p[j] - m.p[j], t.aim[j] - m.aim[j]);
                    m.p[j] += d * k;
                    m.aim[j] += a * k;
                    moving |= d.abs().max(a.abs()) > 1e-4;
                }
                (m.slot, m.ear, m.muted) = (t.slot, t.ear, t.muted);
            }
        }
        let goal = stage::frame(&self.model, self.view(), &[]);
        match self.camera.as_mut() {
            None => self.camera = Some(Camera::at(goal)),
            Some(c) => {
                c.follow(goal, dt);
                moving |= !c.settled(goal);
            }
        }
        let goal = self.mic_orbit.apply(stage::frame(&self.model, &self.views[2], &self.mics_now), &self.mics_now);
        match self.mic_camera.as_mut() {
            None => self.mic_camera = Some(Camera::at(goal)),
            Some(c) => {
                c.follow(goal, dt);
                moving |= !c.settled(goal);
            }
        }
        self.clock += dt;
        moving |= self.graph.step(dt);
        // The output's level: quick to fall on the meters, slow in the room's tail.
        let activity = self.sound.output().activity();
        let peaks = [activity.take_peak(0), activity.take_peak(1)];
        let at_rest = |level: f32| if level < 1e-3 { 0. } else { level };
        for (side, peak) in peaks.into_iter().enumerate() {
            self.level[side] = at_rest((self.level[side] * (-dt / 0.15).exp()).max(peak));
            self.tail = at_rest((self.tail * (-dt / 1.2).exp()).max(peak));
        }
        moving |= self.level.iter().any(|l| *l > 0.) || self.tail > 0.;
        let ped = self.pedals();
        self.rings.step(&self.model, dt, &ped);
        moving | self.rings.energy.iter().any(|e| *e > 0.)
    }

    /// How the Instrument looks at the model.
    pub(crate) fn view(&self) -> &View {
        self.views.iter().find(|v| v.angle == self.angle).unwrap_or(&self.views[0])
    }

    pub(crate) fn param(&self, id: &str) -> Option<omnicoustic::Parameter> {
        self.sound.patch().and_then(|p| p.parameter(id).ok())
    }

    /// Saves the current preset as RON under the user's presets folder, named after the
    /// preset and numbered so nothing is overwritten.
    pub(crate) fn save(&mut self) {
        let Some(preset) = self.sound.patch() else { return };
        let dir = omnicoustic::library::user_presets_dir().join(&self.catalog.entries()[self.sel].id);
        let result = std::fs::create_dir_all(&dir).map_err(|e| e.to_string()).and_then(|_| {
            let base = preset.name().replace(['/', '\\', ':'], " ");
            let path = (1..)
                .map(|i| dir.join(if i == 1 { format!("{base}.ron") } else { format!("{base} {i}.ron") }))
                .find(|p| !p.exists())
                .expect("a free name");
            let text = preset.to_ron().map_err(|e| e.to_string())?;
            std::fs::write(&path, text).map_err(|e| e.to_string())?;
            Ok(path)
        });
        self.sound.refresh_saved();
        self.notice = Some((
            match result {
                Ok(p) => {
                    format!("Saved {}", p.file_name().map_or_else(String::new, |f| f.to_string_lossy().into_owned()))
                }
                Err(e) => format!("Not saved: {e}"),
            },
            Instant::now(),
        ));
    }

    /// Sets a parameter; it is heard after [`Omni::commit`].
    pub(crate) fn edit(&mut self, id: &str, v: f32) {
        // A parameter the instrument declares as a control (an organ's
        // volume) plays at once: it glides while notes sound.
        let played = self.sound.controls().into_iter().find(|c| matches!(c.place, Place::Parameter(p) if p == id));
        if let Some(control) = played {
            if self.param(id).is_some_and(|p| (p.min..=p.max).contains(&v)) {
                self.set_control(control.id, v);
            }
            return;
        }
        // A choice (an organ's temperament) is a whole number under its knob.
        let whole = self.param(id).is_some_and(|p| p.kind == Kind::Integer);
        self.sound.edit(id, if whole { v.round() } else { v });
    }

    pub(crate) fn commit(&mut self) {
        self.sound.commit();
    }

    // ---- the graph ----

    /// The rack's slots that hold an effect, in order.
    pub(crate) fn rack(&self) -> Vec<usize> {
        (0..EFFECT_SLOTS).filter(|slot| self.sound.preset().is_some_and(|p| p.effect(*slot).is_some())).collect()
    }

    /// Puts the rack in this order of today's slots, the others after them.
    fn order_rack(&mut self, order: Vec<usize>) {
        let mut holding: Vec<usize> = (0..EFFECT_SLOTS).collect();
        self.sound.edit_effects(|p| {
            for (target, wanted) in order.into_iter().enumerate() {
                let from = holding.iter().position(|slot| *slot == wanted).unwrap_or(target);
                if from != target {
                    p.swap_effects(from, target);
                    holding.swap(from, target);
                }
            }
        });
    }

    fn reverb_present(&self) -> bool {
        self.shown.reverb.present(self.param(REVERB_SWITCH).is_some())
    }

    fn bounce_present(&self) -> bool {
        self.param("bounce_switch").is_some_and(|p| p.value >= 0.5)
    }

    fn note_effects_present(&self) -> bool {
        self.shown.note_effects.present(
            ["nfx_vibrato", "nfx_tremolo_depth"].iter().any(|id| self.param(id).is_some_and(|p| p.value != 0.)),
        )
    }

    fn present(&self, node: usize) -> bool {
        match node {
            BOUNCE_NODE => self.bounce_present(),
            NOTE_EFFECTS_NODE => self.note_effects_present(),
            REVERB_NODE => self.reverb_present(),
            n if (FX_NODE..REVERB_NODE).contains(&n) => {
                self.sound.preset().is_some_and(|p| p.effect(n - FX_NODE).is_some())
            }
            // An organ's stage gives audio: its pipes are placed and heard
            // in its own model. A violin gives its own stereo output.
            MICS_NODE => matches!(self.deck, Deck::Keyed(_)),
            _ => true,
        }
    }

    /// The nodes in the graph, in signal order.
    pub(crate) fn chain(&self) -> Vec<usize> {
        (0..NODES).filter(|n| self.present(*n)).collect()
    }

    /// Brings the nodes in line with the patch: which are present, their
    /// names, and room along the chain. Nodes moved by hand stay moved by as much.
    fn sync_nodes(&mut self) {
        let name = self.catalog.entries()[self.sel].name.clone();
        self.graph.nodes[INSTRUMENT_NODE].title = name.into();
        for slot in 0..EFFECT_SLOTS {
            let preset = self.sound.preset();
            let node = &mut self.graph.nodes[FX_NODE + slot];
            if let Some(effect) = preset.and_then(|p| p.effect(slot)) {
                node.title = effect.name.into();
                node.width = if effect.controls.len() > 12 { WIDE_EFFECT } else { EFFECT };
            }
            node.resting = !preset.is_some_and(|p| p.effect_on(slot));
        }
        let reverb_on = self.param(REVERB_SWITCH).is_some_and(|p| p.value >= 0.5);
        self.graph.nodes[REVERB_NODE].resting = !reverb_on;
        // A reverb taken out and turned on again (by the host) is back in.
        if self.shown.reverb == Presence::Removed && reverb_on {
            self.shown.reverb = Presence::FromPreset;
        }
        for node in 0..NODES {
            self.graph.nodes[node].present = self.present(node);
        }
        let mut x = 0.;
        let mut changed = false;
        for node in self.chain() {
            let shift = x - self.chain_x[node];
            changed |= shift != 0.;
            self.graph.nodes[node].at.x += shift;
            self.chain_x[node] = x;
            x += self.graph.nodes[node].width + NODE_GAP;
        }
        // The view follows the chain until the hand moves it.
        if changed && self.graph.fitted {
            self.graph.fit();
        }
    }

    /// What can be added now, after `after` if asked for there.
    pub(crate) fn addable(&self, after: Option<usize>) -> Vec<Item> {
        // The rack and the note effects are a keyed instrument's.
        let keyed = self.sound.preset().is_some();
        let room = keyed && self.rack().len() < EFFECT_SLOTS;
        let effects = || EFFECT_TYPES.iter().map(Item::Effect).filter(|_| room);
        let audio =
            || effects().chain((!self.reverb_present() && self.param(REVERB_SWITCH).is_some()).then_some(Item::Reverb));
        let notes = || {
            [
                (Item::Bounce, !self.bounce_present() && self.param("bounce_switch").is_some()),
                (Item::NoteEffects, keyed && !self.note_effects_present()),
            ]
            .into_iter()
            .filter(|(_, can)| *can)
            .map(|(item, _)| item)
        };
        match after {
            None => notes().chain(audio()).collect(),
            Some(MIDI_NODE | BOUNCE_NODE | NOTE_EFFECTS_NODE) => notes().collect(),
            Some(MICS_NODE) => audio().collect(),
            Some(n) if (FX_NODE..REVERB_NODE).contains(&n) => audio().collect(),
            Some(_) => Vec::new(),
        }
    }

    pub(crate) fn open_add_menu(&mut self, at: Point<Pixels>, after: Option<usize>) {
        self.popover = Popover::AddMenu(AddMenu::new(at, after));
    }

    /// Adds a node, into the chain after `after` if that is where it fits.
    pub(crate) fn add_item(&mut self, item: Item, after: Option<usize>) {
        match item {
            Item::Effect(effect) => {
                let mut order = self.rack();
                let Some(free) = (0..EFFECT_SLOTS).find(|slot| !order.contains(slot)) else { return };
                let place = match after {
                    Some(MICS_NODE) => 0,
                    Some(n) if (FX_NODE..REVERB_NODE).contains(&n) => {
                        order.iter().position(|slot| *slot == n - FX_NODE).map_or(order.len(), |at| at + 1)
                    }
                    _ => order.len(),
                };
                self.sound.edit_effects(|p| p.set_effect(free, Some(effect)));
                order.insert(place, free);
                self.order_rack(order);
            }
            Item::Reverb => {
                self.shown.reverb = Presence::FromPreset;
                self.edit(REVERB_SWITCH, 1.);
            }
            Item::Bounce => self.edit("bounce_switch", 1.),
            Item::NoteEffects => self.shown.note_effects = Presence::Added,
        }
        self.commit();
    }

    /// Ends a drag out of the add menu: a click adds it where the menu was
    /// asked for, a drop on a wire inserts it there.
    fn finish_placing(&mut self) {
        let Popover::AddMenu(AddMenu { placing: Some(Placing { item, from, to }), after: asked, .. }) = self.popover
        else {
            return;
        };
        self.popover = Popover::None;
        let moved = (f32::from(to.x) - f32::from(from.x)).hypot(f32::from(to.y) - f32::from(from.y)) > 4.;
        let on_wire = self
            .graph
            .wire_at(to)
            .map(|wire| wire.from.node)
            .filter(|node| moved && self.addable(Some(*node)).contains(&item));
        self.add_item(item, on_wire.or(if moved { None } else { asked }));
    }

    // ---- input ----

    /// A press on the Instrument's stage plays what is under it, or else moves the node.
    fn press_play(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (x, y) = (f32::from(e.position.x), f32::from(e.position.y));
        let inside = self.play_viewport[0] <= x
            && x <= self.play_viewport[0] + self.play_viewport[2]
            && self.play_viewport[1] <= y;
        if let Some(n) = self.shot.as_ref().filter(|_| inside).and_then(|shot| shot.note_at(x, y)) {
            self.pointer = Pointer::Note(n);
            self.note_on(n, 0.8);
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// A press on the Microphones' stage takes a mic or its aim. Elsewhere on
    /// it, open, it turns the camera (twice resets it); closed, it moves the node.
    fn press_mics(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (x, y) = (f32::from(e.position.x), f32::from(e.position.y));
        let Some(shot) = &self.mic_shot else { return };
        if let Some(i) =
            shot.aim_at(x, y).filter(|i| self.mics_now.get(*i).is_some_and(|m| m.slot == self.shown.mic_sel))
        {
            self.pointer = Pointer::Drag(Drag::MicAim { slot: self.mics_now[i].slot });
        } else if let Some(m) = shot.mic_at(x, y).and_then(|i| self.mics_now.get(i)) {
            self.shown.mic_sel = m.slot;
            self.pointer = Pointer::Drag(Drag::MicMove { slot: m.slot, raise: e.modifiers.alt.then_some((y, m.p[1])) });
        } else if self.graph.open_node() != Some(MICS_NODE) {
            return;
        } else if e.click_count == 2 {
            self.mic_orbit = Orbit::default();
        } else {
            self.pointer = Pointer::Drag(Drag::Orbit { x, y, from: self.mic_orbit });
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Scrolling over the open Microphones brings the camera nearer.
    fn scroll_mics(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.graph.open_node() == Some(MICS_NODE) {
            self.mic_orbit.zoom_by(f32::from(e.delta.pixel_delta(px(16.)).y));
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Scrolling over the open Instrument zooms into the keys.
    fn scroll_play(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.graph.open_node() != Some(INSTRUMENT_NODE) {
            return;
        }
        let delta = e.delta.pixel_delta(px(16.));
        let (x, dx, dy) = (f32::from(e.position.x), f32::from(delta.x), f32::from(delta.y));
        let centre = self.play_viewport[0] + self.play_viewport[2] / 2.;
        let zoom = (self.zoom * (dy * 0.003).exp()).clamp(1., 4.);
        // The key under the pointer stays under it.
        let pan = x - centre - (x - centre - self.pan) * zoom / self.zoom + dx;
        let reach = (zoom - 1.) * self.play_viewport[2] / 2.;
        self.zoom = zoom;
        self.pan = pan.clamp(-reach, reach);
        cx.notify();
    }

    fn mouse_move(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Popover::AddMenu(AddMenu { placing: Some(placing), .. }) = &mut self.popover {
            placing.to = e.position;
            cx.notify();
            return;
        }
        let drag = match self.pointer {
            Pointer::Drag(drag) => drag,
            Pointer::Note(_) => return,
            Pointer::Free => {
                if self.graph.moved(e.position) {
                    cx.notify();
                }
                return;
            }
        };
        // The button went up outside the window: the drag is over.
        if e.pressed_button != Some(MouseButton::Left) {
            self.pointer = Pointer::Free;
            self.commit();
            cx.notify();
            return;
        }
        let (x, y) = (f32::from(e.position.x), f32::from(e.position.y));
        match drag {
            Drag::Value { target, start, vertical, v0, per_px, lo, hi } => {
                let moved = if vertical { start - y } else { x - start };
                self.set_target(target, (v0 + moved * per_px).clamp(lo, hi));
            }
            Drag::MicMove { slot, raise } => self.drag_mic(slot, raise, x, y),
            Drag::MicAim { slot } => self.aim_mic(slot, x, y),
            Drag::Orbit { x: x0, y: y0, from } => {
                self.mic_orbit = from.turned((x - x0) * ORBIT_PER_PIXEL, (y - y0) * ORBIT_PER_PIXEL);
            }
        }
        // Heard while turning: the worker prepares the newest value whenever it is free.
        self.commit();
        cx.notify();
    }

    fn set_target(&mut self, target: Target, v: f32) {
        match target {
            Target::Param(id) => self.edit(id, v),
            Target::Mic(field) => self.sound.edit_mics(|s| field.set(s, v)),
            Target::Effect(slot, control) => {
                let v = if control.kind == Kind::Integer { v.round() } else { v };
                self.sound.edit_effects(|p| p.set_effect_value(slot, control, v));
            }
            Target::Control(id) => self.set_control(id, v),
        }
    }

    fn drag_mic(&mut self, slot: usize, raise: Option<(f32, f32)>, x: f32, y: f32) {
        let Some(shot) = &self.mic_shot else { return };
        let Some(now) = self.mics_now.iter().find(|m| m.slot == slot) else { return };
        let to = match raise {
            Some((y0, height)) => {
                [now.p[0], (height + (y0 - y) * shot.projection.metres_per_pixel(now.p)).clamp(0.02, 5.), now.p[2]]
            }
            None => {
                let Some(p) = shot.projection.at_height(x, y, now.p[1]) else { return };
                p
            }
        };
        let p = mics::from_model(&self.model, to);
        self.sound.edit_mics(|s| mics::move_mic(s, slot, p));
    }

    fn aim_mic(&mut self, slot: usize, x: f32, y: f32) {
        let Some(shot) = &self.mic_shot else { return };
        let Some(now) = self.mics_now.iter().find(|m| m.slot == slot) else { return };
        let Some(p) = shot.projection.at_height(x, y, now.p[1]) else { return };
        let azimuth = mics::azimuth_of([p[0] - now.p[0], 0., p[2] - now.p[2]]);
        self.sound.edit_mics(|s| mics::turn_mic(s, slot, azimuth));
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        match std::mem::take(&mut self.pointer) {
            Pointer::Note(n) => self.note_off(n),
            Pointer::Drag(_) => self.commit(),
            Pointer::Free => {}
        }
        self.finish_placing();
        Graph::released(self);
        cx.notify();
    }

    fn key_down(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let ks = &e.keystroke;
        if e.is_held || ks.modifiers.platform || ks.modifiers.control {
            return;
        }
        let key = ks.key.as_str();
        // The add menu's search field takes what is typed.
        if self.add_menu().is_some() {
            return;
        }
        match key {
            "delete" | "backspace" => {
                if let Some(node) =
                    self.graph.selected.filter(|n| self.graph.nodes[*n].present && self.graph.nodes[*n].removable)
                {
                    self.remove_node(node);
                }
            }
            "z" => self.octave = (self.octave - 1).max(-3),
            "x" => self.octave = (self.octave + 1).min(3),
            "space" => {
                self.ped.sustain = true;
                self.send_pedal(Pedal::Sustain, true);
            }
            _ => {
                if let Some(i) = TYPING.find(key).filter(|_| key.len() == 1) {
                    if !self.typed.contains_key(key) {
                        let n = (60 + 12 * self.octave + i as i32).clamp(0, 127) as u8;
                        self.typed.insert(key.to_string(), n);
                        self.note_on(n, 0.75);
                    }
                } else {
                    return;
                }
            }
        }
        cx.notify();
    }

    fn key_up(&mut self, e: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        if key == "space" {
            self.ped.sustain = false;
            self.send_pedal(Pedal::Sustain, self.demo.pedal());
        } else if let Some(n) = self.typed.remove(key) {
            self.note_off(n);
        }
        cx.notify();
    }
}

// ---- small building blocks ----

/// Spaced capitals, for a maker's lettering.
fn caps(s: &str) -> String {
    let mut out = String::new();
    for (i, ch) in s.to_uppercase().chars().enumerate() {
        if i > 0 {
            out.push('\u{2009}');
        }
        out.push(ch);
    }
    out
}

pub(crate) fn label(s: &str, size: f32, c: u32) -> Div {
    div().relative().text_size(px(size)).text_color(hex(c, 1.)).whitespace_nowrap().child(s.to_string())
}

fn popover_panel(d: Div) -> Div {
    glass(d, 16.).bg(hex(PANEL, 0.97))
}

/// A point of the window a Kit popover hangs from: it takes no room.
#[derive(IntoElement)]
struct Spot;

impl Selectable for Spot {
    fn selected(self, _: bool) -> Self {
        self
    }

    fn is_selected(&self) -> bool {
        false
    }
}

impl RenderOnce for Spot {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
    }
}

/// A handler that changes the window, for what the Kit draws outside of it.
fn act<E: 'static>(
    me: &Entity<Omni>,
    change: impl Fn(&mut Omni, &mut Context<Omni>) + 'static,
) -> impl Fn(&E, &mut Window, &mut App) + 'static {
    let me = me.clone();
    move |_, _, cx| me.update(cx, |this, cx| change(this, cx))
}

/// A soft button that is on or off.
pub(crate) fn chip<T: Styled + ParentElement>(d: T, on: bool, s: f32) -> T {
    let d = d
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(9. * s))
        .border_1()
        .cursor_pointer()
        .text_size(px(11. * s));
    if on {
        d.bg(hex(YELLOW_HEX, 0.2)).border_color(hex(YELLOW_HEX, 0.75)).text_color(hex(0xF6E7B4, 1.))
    } else {
        d.bg(hex(0xFFFFFF, 0.05)).border_color(hex(0xFFFFFF, 0.08)).text_color(hex(TEXT, 1.))
    }
}

/// A borderless icon button.
fn icon_button(id: &'static str, path: &'static str, pressed: bool) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .size(px(32.))
        .rounded(px(9.))
        .when(pressed, |d| d.bg(hex(0xFFFFFF, 0.12)))
        .hover(|d| d.bg(hex(0xFFFFFF, 0.09)))
        .cursor_pointer()
        .child(
            canvas(
                |_, _, _| (),
                move |b, _, window, _| {
                    let inner = Bounds::new(point(b.origin.x + px(8.), b.origin.y + px(8.)), size(px(16.), px(16.)));
                    paint::icon(path, 18., inner, hex(TEXT, 1.), 1.5, false, window);
                },
            )
            .size_full(),
        )
}

const ICON_ADD: &str = "M9 3.5 V14.5 M3.5 9 H14.5";
const ICON_SAVE: &str = "M3 3 H12 L15 6 V15 H3 Z M6 3 V7 H11 V3 M6 15 V11 H12 V15";
const ICON_STOP: &str = "M4 4 H14 V14 H4 Z";
const ICON_HELP: &str = "M5 2.5 H13 Q15.5 2.5 15.5 5 V13 Q15.5 15.5 13 15.5 H5 Q2.5 15.5 2.5 13 V5 Q2.5 2.5 5 2.5 Z M7 7 Q7 5 9 5 Q11 5 11 7 Q11 8.5 9 9 V10.5 M9 12.8 V13";
const ICON_PREV: &str = "M11 4 L6 9 L11 14";
const ICON_NEXT: &str = "M7 4 L12 9 L7 14";
const ICON_PAUSE: &str = "M6 4 V14 M12 4 V14";
const ICON_DEMO: &str = "M6 3.5 L14 9 L6 14.5 Z";

impl Omni {
    /// What a node's body holds.
    fn body(&self, index: usize, space: Space, cx: &mut Context<Self>) -> AnyElement {
        match index {
            MIDI_NODE => self.midi_body(space, cx),
            BOUNCE_NODE => self.list_body(BOUNCE, space, cx),
            NOTE_EFFECTS_NODE => self.list_body(NOTE_EFFECTS, space, cx),
            INSTRUMENT_NODE => self.instrument_body(space, cx),
            MICS_NODE => self.mics_body(space, cx),
            REVERB_NODE => self.reverb_body(space, cx),
            OUTPUT_NODE => self.output_body(space, cx),
            n => self.effect_body(n - FX_NODE, space, cx),
        }
    }
}

impl Omni {
    /// Tags the parent element: its box is recorded in `layout` every frame.
    pub(crate) fn at(&self, name: impl Into<SharedString>) -> impl IntoElement {
        tag(&self.layout, name.into())
    }

    /// A Kit popover over the window, hanging from `at` by its `anchor` corner,
    /// open while `is` says the window's popover is this kind. A press outside it
    /// or Escape closes it, and the window's popover with it.
    fn popover_at(
        &self,
        id: &'static str,
        at: Point<Pixels>,
        anchor: Anchor,
        is: fn(&Popover) -> bool,
        cx: &mut Context<Self>,
    ) -> KitPopover {
        let me = cx.entity();
        KitPopover::new(id)
            .anchor(anchor)
            .offset(px(0.))
            .appearance(false)
            .open(is(&self.popover))
            .trigger(Spot)
            .trigger_style(StyleRefinement::default().absolute().left(at.x).top(at.y))
            .on_open_change(move |open, _, cx| {
                if !open {
                    me.update(cx, |this, cx| {
                        if is(&this.popover) {
                            this.popover = Popover::None;
                            cx.notify();
                        }
                    });
                }
            })
    }

    /// A press on the button of a popover: opens it. When it was open the press
    /// has already closed it, as one outside it, and stays that.
    fn opens(
        &self,
        is: impl Fn(&Popover) -> bool,
        cx: &mut Context<Self>,
        make: impl Fn(&MouseDownEvent) -> Popover + 'static,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        let was_open = is(&self.popover);
        let me = cx.entity();
        move |e, _, cx| {
            if !was_open {
                me.update(cx, |this, cx| {
                    this.popover = make(e);
                    cx.notify();
                });
            }
            cx.stop_propagation();
        }
    }

    fn accent_hsla(&self, a: f32) -> Hsla {
        hex(YELLOW_HEX, a)
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let e = &self.catalog.entries()[self.sel];
        let preset = self.sound.patch().map(|p| self.preset_label(p.name())).unwrap_or_else(|| "Factory".into());
        div()
            .absolute()
            .left_0()
            .top_0()
            .w_full()
            .h(px(TITLE_BAR))
            // Room for the traffic lights, in a window of its own.
            .pl(px(if self.midi.hosted() { 12. } else { 88. }))
            .pr(px(12.))
            .flex()
            .items_center()
            .gap(px(4.))
            .bg(hex(0x242220, 0.92))
            .border_b_1()
            .border_color(hex(0xFFFFFF, 0.07))
            .occlude()
            .child(icon_button("prev", ICON_PREV, false).child(self.at("icon:prev")).on_click(cx.listener(
                |this, _, _, cx| {
                    let n = this.catalog.entries().len();
                    this.pick((this.sel + n - 1) % n);
                    cx.notify();
                },
            )))
            .child(icon_button("next", ICON_NEXT, false).child(self.at("icon:next")).on_click(cx.listener(
                |this, _, _, cx| {
                    let n = this.catalog.entries().len();
                    this.pick((this.sel + 1) % n);
                    cx.notify();
                },
            )))
            .child(
                div()
                    .id("instrument")
                    .h(px(32.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .rounded(px(9.))
                    .cursor_pointer()
                    .hover(|d| d.bg(hex(0xFFFFFF, 0.09)))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hex(TEXT, 1.))
                            .whitespace_nowrap()
                            .child(e.name.clone()),
                    )
                    .child(div().text_size(px(13.)).text_color(hex(MUTED, 1.)).whitespace_nowrap().child(preset))
                    .child(self.at("capsule:name"))
                    .on_mouse_down(MouseButton::Left, self.opens(Popover::is_library, cx, |_| Popover::Library)),
            )
            .child(div().w(px(1.)).h(px(16.)).mx(px(6.)).bg(hex(0xFFFFFF, 0.12)))
            .child(icon_button("add", ICON_ADD, self.add_menu().is_some()).child(self.at("icon:add")).on_mouse_down(
                MouseButton::Left,
                self.opens(Popover::is_add_menu, cx, |e| {
                    Popover::AddMenu(AddMenu::new(point(e.position.x, px(TITLE_BAR + 6.)), None))
                }),
            ))
            .child(icon_button("save", ICON_SAVE, false).child(self.at("icon:save")).on_click(cx.listener(
                |this, _, _, cx| {
                    this.save();
                    cx.notify();
                },
            )))
            .child(
                icon_button("demo", if self.demo.playing() { ICON_PAUSE } else { ICON_DEMO }, self.demo.playing())
                    .child(self.at("icon:demo"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.demo.playing() {
                            this.stop_demo();
                        } else {
                            this.demo.play();
                        }
                        cx.notify();
                    })),
            )
            .child(icon_button("panic", ICON_STOP, false).child(self.at("icon:panic")).on_click(cx.listener(
                |this, _, _, cx| {
                    this.stop_demo();
                    this.panic_notes();
                    cx.notify();
                },
            )))
            .child(
                icon_button("help", ICON_HELP, matches!(self.popover, Popover::Help))
                    .child(self.at("icon:help"))
                    .on_mouse_down(MouseButton::Left, self.opens(Popover::is_help, cx, |_| Popover::Help)),
            )
            .child(div().flex_1())
            .child(self.status())
            .child(
                div()
                    .id("fit")
                    .h(px(32.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .rounded(px(9.))
                    .cursor_pointer()
                    .hover(|d| d.bg(hex(0xFFFFFF, 0.09)))
                    .text_size(px(13.))
                    .text_color(hex(TEXT, 1.))
                    .child("Fit")
                    .child(self.at("icon:fit"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.graph.show_open(None);
                        this.graph.fit();
                        cx.notify();
                    })),
            )
    }

    fn status(&self) -> impl IntoElement + use<> {
        let notice = self.notice.as_ref().filter(|(_, at)| at.elapsed().as_secs_f32() < 4.).map(|(n, _)| n.clone());
        let text = match &self.sound.status {
            Status::Starting => "Opening the instrument library…".to_string(),
            Status::Preparing(_) => "Preparing…".to_string(),
            Status::Playing { rate } => format!("{} kHz · {} voices", rate / 1000, self.rings.ringing(0.04).len()),
            Status::Silent(why) => format!("Silent: {why}"),
        };
        div()
            .max_w(px(420.))
            .mr(px(6.))
            .text_size(px(12.))
            .text_color(hex(MUTED, 1.))
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .child(notice.unwrap_or(text))
            .child(self.at("status"))
    }

    /// A parameter as a knob or an on/off switch, with its name and value.
    fn control(&self, ctl: Ctl, knob_size: f32, s: f32, cx: &mut Context<Self>) -> AnyElement {
        let Some(p) = self.param(ctl.id).filter(|p| p.min.is_finite() && p.max.is_finite()) else {
            return div().into_any_element();
        };
        let id = ctl.id;
        let top = if ctl.form == Form::Switch {
            let on = p.value >= 0.5;
            chip(div().id(SharedString::from(format!("switch-{id}"))), on, s)
                .w(px(knob_size.max(46.) * s))
                .h(px(26. * s))
                .my(px((knob_size - 26.).max(0.) / 2. * s))
                .child(if on { "On" } else { "Off" })
                .child(self.at(format!("switch:{id}")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.edit(id, if on { 0. } else { 1. });
                    this.commit();
                    cx.notify();
                }))
        } else if ctl.form == Form::Choice {
            // The value's own name on the chip, lit while it is not the default's.
            let (value, range) = (p.value, (p.min, p.max));
            let step = move |this: &mut Self, steps: f32, cx: &mut Context<Self>| {
                this.edit(id, stepped(value, range, steps));
                this.commit();
                cx.notify();
            };
            chip(div().id(SharedString::from(format!("choice-{id}"))), p.value != p.default, s)
                .min_w(px(knob_size.max(46.) * s))
                .h(px(26. * s))
                .px(px(8. * s))
                .my(px((knob_size - 26.).max(0.) / 2. * s))
                .whitespace_nowrap()
                .child(p.text.clone())
                .child(self.at(format!("choice:{id}")))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, _, cx| {
                        step(this, -1., cx);
                        cx.stop_propagation();
                    }),
                )
                .on_click(cx.listener(move |this, _, _, cx| step(this, 1., cx)))
        } else {
            let (lo, hi) = knob_range(id, p.min, p.max);
            self.knob_dial(
                format!("knob-{id}"),
                format!("knob:{id}"),
                Target::Param(id),
                p.value,
                (lo, hi),
                p.default.clamp(lo, hi),
                knob_size,
                s,
                cx,
            )
        };
        let shown = if ctl.form == Form::Knob { p.text } else { String::new() };
        self.knob_column(top, ctl.label, shown, Some(id), 3., knob_size, s)
    }

    /// A value of the microphones as a knob.
    fn mic_knob(
        &self,
        id: String,
        name: &'static str,
        field: Field,
        v: f32,
        default: f32,
        knob_size: f32,
        s: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dial = self.knob_dial(id.clone(), id, Target::Mic(field), v, field.range(), default, knob_size, s, cx);
        self.knob_column(dial, name, field.text(v), None, 2., knob_size, s)
    }

    /// A knob turning `target` over `lo..=hi` (`v` now) with a vertical drag; a
    /// double-click sets `default`. `id` is the element's, `tag` the box the self-check finds.
    pub(crate) fn knob_dial(
        &self,
        id: String,
        tag: String,
        target: Target,
        v: f32,
        (lo, hi): (f32, f32),
        default: f32,
        knob_size: f32,
        s: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let accent = self.accent_hsla(1.);
        let u = ((v - lo) / (hi - lo)).clamp(0., 1.);
        let from = if lo < 0. && hi > 0. { -lo / (hi - lo) } else { 0. };
        div()
            .id(SharedString::from(id))
            .relative()
            .size(px(knob_size * s))
            .cursor_pointer()
            .child(canvas(|_, _, _| (), move |b, _, window, _| paint::knob(b, from, u, accent, window)).size_full())
            .child(self.at(tag))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(Self::value_press(target, v, (lo, hi), default, true, (hi - lo) / 200.)),
            )
    }

    /// A press on a value's knob or slider (for `cx.listener`): it drags
    /// `target` from `v`, clamped to `lo..=hi`, by `per_px` a pixel (up, or
    /// right when not `vertical`); a double-click sets `default`.
    fn value_press(
        target: Target,
        v: f32,
        (lo, hi): (f32, f32),
        default: f32,
        vertical: bool,
        per_px: f32,
    ) -> impl Fn(&mut Self, &MouseDownEvent, &mut Window, &mut Context<Self>) + 'static {
        move |this, e, _, cx| {
            if e.click_count >= 2 {
                this.set_target(target, default);
                this.commit();
            } else {
                let start = if vertical { f32::from(e.position.y) } else { f32::from(e.position.x) };
                this.pointer = Pointer::Drag(Drag::Value { target, start, vertical, v0: v, per_px, lo, hi });
            }
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// A control's column: its knob or switch on top, its name, and its
    /// value. `tag` tags the name and the value for the self-check
    /// (`label:TAG`, `value:TAG`).
    pub(crate) fn knob_column(
        &self,
        top: impl IntoElement,
        name: &str,
        value: String,
        tag: Option<&str>,
        gap: f32,
        knob_size: f32,
        s: f32,
    ) -> AnyElement {
        let mut name_box = label(name, 10. * s, MUTED);
        let mut value_box = div().text_size(px(10. * s)).text_color(hex(TEXT, 1.)).whitespace_nowrap().child(value);
        if let Some(tag) = tag {
            name_box = name_box.child(self.at(format!("label:{tag}")));
            value_box = value_box.child(self.at(format!("value:{tag}")));
        }
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(gap * s))
            .min_w(px((knob_size + 8.).max(36.) * s))
            .child(top)
            .child(name_box)
            .child(value_box)
            .into_any_element()
    }

    /// The maker's name as on the nameboard: text, font and size.
    fn wordmark(&self) -> (String, &'static str, f32) {
        let e = &self.catalog.entries()[self.sel];
        match &e.nameboard {
            Some(nb) => match nb.lettering {
                Lettering::Script => (nb.text.clone(), "Snell Roundhand", 30.),
                Lettering::Blackletter => (nb.text.clone(), "Old English Text MT", 28.),
                Lettering::Sans => (caps(&nb.text), ".SystemUIFont", 20.),
                Lettering::Serif => (spaced(&nb.text), "Baskerville", 24.),
            },
            None => (caps(&e.name), ".SystemUIFont", 20.),
        }
    }

    /// What is sounding: the chord, then its notes; a hint at rest.
    fn now_playing(&self, s: f32, open: bool) -> impl IntoElement + use<> {
        let ringing = self.rings.ringing(0.04);
        let chord = chord_name(&self.rings.ringing(0.15));
        let accent = self.accent_hsla(1.);
        let mut row = div()
            .absolute()
            .left(px(14. * s))
            .right(px(130. * s))
            .top(px(12. * s))
            .flex()
            .items_center()
            .gap(px(8. * s))
            .overflow_hidden()
            .child(
                div()
                    .min_w(px(24. * s))
                    .text_size(px(14. * s))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(accent)
                    .child(chord.unwrap_or_else(|| "—".into()))
                    .child(self.at("playing:chord")),
            );
        if ringing.is_empty() && open {
            row = row.child(
                div()
                    .text_size(px(12.))
                    .text_color(hex(MUTED, 1.))
                    .child(format!(
                        "Click a key or string, or type A–; (C{}, Z / X to shift). Scroll to zoom.",
                        4 + self.octave
                    ))
                    .child(self.at("playing:hint")),
            );
        }
        for n in ringing.into_iter().take(if open { 8 } else { 4 }) {
            let e = self.rings.energy[n as usize].min(1.);
            row = row.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5. * s))
                    .h(px(22. * s))
                    .px(px(8. * s))
                    .rounded(px(11. * s))
                    .border_1()
                    .border_color(self.accent_hsla(0.2 + 0.6 * e))
                    .opacity(0.4 + 0.6 * e)
                    .child(
                        div()
                            .text_size(px(11. * s))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(accent)
                            .child(stage::note_name(n)),
                    )
                    .child(self.at(format!("note:{}", stage::note_name(n)))),
            );
        }
        row
    }

    fn look_switch(&self, s: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let pill = |view: &View| {
            let (angle, on) = (view.angle, view.angle == self.angle);
            div()
                .id(SharedString::from(format!("look-{}", view.label)))
                .h(px(24. * s))
                .px(px(11. * s))
                .flex()
                .items_center()
                .rounded(px(8. * s))
                .cursor_pointer()
                .when(on, |d| d.bg(hex(0xFFFFFF, 0.14)))
                .hover(|d| d.bg(hex(0xFFFFFF, 0.09)))
                .child(label(view.label, 11. * s, if on { TEXT } else { MUTED }))
                .child(self.at(format!("look:{}", view.label)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.angle = angle;
                    cx.notify();
                }))
        };
        glass(div(), 11. * s)
            .absolute()
            .right(px(10. * s))
            .top(px(8. * s))
            .p(px(3. * s))
            .flex()
            .gap(px(2. * s))
            .occlude()
            .child(pill(&self.views[0]))
            .child(pill(&self.views[1]))
    }

    fn pedal_row(&self, bottom: f32, s: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let e = &self.catalog.entries()[self.sel];
        let mut row = div().absolute().left(px(14. * s)).bottom(px(bottom * s)).flex().gap(px(6. * s)).occlude();
        let pill = |id: SharedString, text: &str, on: bool| {
            chip(div().id(id), on, s)
                .h(px(26. * s))
                .px(px(12. * s))
                .rounded(px(13. * s))
                .child(text.to_string())
                .child(self.at(format!("pedal:{text}")))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };
        if e.shape == crate::catalog::Shape::Harpsichord {
            let names: &[&str] =
                if e.id == "giusti" { &["8′ front", "8′ back"] } else { &["Lower 8′", "Upper 8′", "4′"] };
            for (i, name) in names.iter().enumerate() {
                let on = self.registers.get(i).copied().unwrap_or(false);
                row = row.child(pill(format!("reg-{i}").into(), name, on).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(r) = this.registers.get_mut(i) {
                            *r = !*r;
                        }
                        cx.notify();
                    },
                )));
            }
            return row;
        }
        let ped = self.pedals();
        let mut pedals: Vec<Pedal> =
            self.model.pedals.iter().copied().filter(|p| !matches!(p, Pedal::Harp(_))).collect();
        if pedals.is_empty() {
            pedals.push(Pedal::Sustain);
        }
        for p in pedals {
            let name = match p {
                Pedal::Soft => "Soft",
                Pedal::Sostenuto => "Sostenuto",
                _ => "Sustain",
            };
            row = row.child(pill(format!("pedal-{name}").into(), name, ped.get(p)).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.toggle_pedal(p);
                    cx.notify();
                },
            )));
        }
        row
    }

    /// The Instrument: the 3D model and the main knobs; open, every setting by section.
    fn instrument_body(&self, space: Space, cx: &mut Context<Self>) -> AnyElement {
        let (s, open) = (space.scale, space.shows_open());
        let prims = self.play_prims.clone();
        let stage_view = div()
            .absolute()
            .size_full()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press_play))
            .on_scroll(cx.listener(Self::scroll_play));
        if !open {
            let stage_view = stage_view
                .child(canvas(|_, _, _| (), move |_, _, window, cx| paint::prims(&prims, window, cx)).size_full());
            let main = match self.deck {
                Deck::Keyed(_) => INSTRUMENT_MAIN,
                Deck::Organ { .. } => ORGAN_MAIN,
                Deck::Violin(_) => VIOLIN_MAIN,
            };
            let knobs: Vec<AnyElement> =
                main.iter().filter(|c| self.param(c.id).is_some()).map(|c| self.control(*c, 32., s, cx)).collect();
            return div()
                .relative()
                .size_full()
                .child(stage_view)
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(KNOB_ROW * s))
                        .flex()
                        .items_center()
                        .justify_around()
                        .children(knobs),
                )
                .into_any_element();
        }
        let tabs = div().flex().flex_none().gap(px(2.)).p(px(3.)).rounded(px(11.)).bg(hex(0, 0.24)).children(
            self.sections().iter().map(|t| {
                let (tab, on) = (*t, self.section() == *t);
                div()
                    .id(SharedString::from(format!("tab-{}", t.title())))
                    .relative()
                    .h(px(26.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(self.accent_hsla(0.2)))
                    .hover(|d| d.bg(hex(0xFFFFFF, 0.09)))
                    .child(label(t.title(), 12., if on { 0xF6E7B4 } else { MUTED }))
                    .child(self.at(format!("tab:{}", t.title())))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.show_section(tab);
                        cx.notify();
                    }))
            }),
        );
        let section = match self.section() {
            Section::Organ(OrganTab::Keyboard(keyboard)) => self.keyboard_deck(keyboard, cx),
            Section::Organ(OrganTab::Console) => self.console_deck(cx),
            tab => {
                let knobs = tab.controls().iter().filter(|c| self.param(c.id).is_some());
                let knobs: Vec<AnyElement> = knobs.map(|c| self.control(*c, 66., s, cx)).collect();
                // A violin's bodies stand beside its player's hands.
                let declared = (tab == Section::Violin(ViolinTab::Player)).then(|| self.console_deck(cx));
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_around()
                    .children(declared)
                    .children(knobs)
                    .into_any_element()
            }
        };
        let (text, family, size) = self.wordmark();
        let line = self.catalog.entries()[self.sel].line.clone();
        // The instrument runs off the bottom of a close view: it stops at the deck rather than showing through.
        let stage_view = stage_view.child(
            canvas(
                |_, _, _| (),
                move |b, _, window, cx| {
                    let above_deck =
                        Bounds::new(b.origin, gpui_kit::size(b.size.width, b.size.height - px(OPEN_DECK + 10.)));
                    window.with_content_mask(Some(ContentMask { bounds: above_deck }), |window| {
                        paint::prims(&prims, window, cx);
                    });
                },
            )
            .size_full(),
        );
        div()
            .relative()
            .size_full()
            .child(stage_view)
            // An organ's manuals fill the close view to the top: its name is over the pipes.
            .when(!(self.organ() && self.angle == Angle::Keys), |d| {
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(40.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(px(size))
                                .font_family(family)
                                .text_color(hex(TEXT, 1.))
                                .whitespace_nowrap()
                                .child(text)
                                .child(self.at("wordmark")),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(hex(MUTED, 1.))
                                .child(line)
                                .child(self.at("wordmark:line")),
                        ),
                )
            })
            .child(self.now_playing(s, open))
            .child(self.look_switch(s, cx))
            .child(self.pedal_row(OPEN_DECK + 20., s, cx))
            .child(
                glass(div(), 16.)
                    .absolute()
                    .left(px(10.))
                    .right(px(10.))
                    .bottom(px(10.))
                    .h(px(OPEN_DECK))
                    .p(px(10.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .occlude()
                    .child(self.at("deck"))
                    .child(tabs)
                    .child(section),
            )
            .into_any_element()
    }

    /// A node of nothing but settings: the first few until it is opened.
    fn list_body(&self, ctls: &[Ctl], space: Space, cx: &mut Context<Self>) -> AnyElement {
        let (s, open) = (space.scale, space.shows_open());
        let shown: Vec<AnyElement> = ctls
            .iter()
            .filter(|c| self.param(c.id).is_some())
            .take(if open { usize::MAX } else { 3 })
            .map(|c| self.control(*c, if open { 84. } else { 32. }, s, cx))
            .collect();
        div()
            .size_full()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_around()
            .when(open, |d| d.p(px(60.)).content_center().gap(px(40.)))
            .when(shown.is_empty(), |d| {
                d.child(div().text_size(px(11. * s)).text_color(hex(MUTED, 1.)).child("Not on this instrument"))
            })
            .children(shown)
            .into_any_element()
    }

    /// The keys as notes arrive.
    fn key_strip(&self) -> impl IntoElement + Styled + use<> {
        let (down, energy) = (self.rings.down, self.rings.energy);
        canvas(
            |_, _, _| (),
            move |b, _, window, _| {
                window.paint_quad(fill(b, hex(0, 0.3)).corner_radii(px(6.)));
                let width = f32::from(b.size.width) / 88.;
                for i in 0..88 {
                    let key = 21 + i;
                    let black = matches!(key % 12, 1 | 3 | 6 | 8 | 10);
                    let cell = Bounds::new(
                        point(b.origin.x + px(i as f32 * width), b.origin.y + px(2.)),
                        size(px((width - 0.5).max(0.5)), b.size.height - px(4.)),
                    );
                    let glow = if down[key] { 1. } else { energy[key].min(1.) };
                    window.paint_quad(fill(cell, if black { hex(0x191715, 1.) } else { hex(0xCFC9C0, 1.) }));
                    if glow > 0.005 {
                        window.paint_quad(fill(cell, hex(YELLOW_HEX, glow)));
                    }
                }
            },
        )
    }

    /// MIDI: notes arriving, the velocity knobs; open, the curve and the devices.
    fn midi_body(&self, space: Space, cx: &mut Context<Self>) -> AnyElement {
        let (s, open) = (space.scale, space.shows_open());
        let knobs: Vec<AnyElement> = MIDI_CONTROLS
            .iter()
            .filter(|c| self.param(c.id).is_some())
            .map(|c| self.control(*c, if open { 84. } else { 38. }, s, cx))
            .collect();
        let top = div()
            .flex()
            .flex_col()
            .gap(px(10. * s))
            .p(px(if open { 40. } else { 12. } * s))
            .pt(px(if open { 40. } else { 10. } * s))
            .child(self.key_strip().w_full().h(px(if open { 90. } else { 32. } * s)))
            .child(div().flex().justify_around().children(knobs));
        if !open {
            return div().size_full().child(top).into_any_element();
        }
        let accent = self.accent_hsla(1.);
        let threshold = self.param("damper_velocity_threshold").map_or(0.25, |p| p.value);
        let offset = self.param("velocity_offset").map_or(0., |p| p.value);
        let rec = self.recording;
        let devices: Vec<(String, bool)> = self.midi.devices().map(|(n, on)| (n.to_string(), on)).collect();
        let no_device = devices.is_empty();
        let rows: Vec<_> = devices
            .iter()
            .map(|(name, on)| {
                let (owned, on) = (name.clone(), *on);
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(13.))
                            .text_color(hex(TEXT, 1.))
                            .child(name.clone()),
                    )
                    .child(
                        chip(div().id(SharedString::from(format!("midi-{name}"))), on, 1.)
                            .h(px(26.))
                            .px(px(12.))
                            .rounded(px(13.))
                            .child(if on { "On" } else { "Off" })
                            .child(self.at(format!("midi:device:{name}")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.midi.toggle(&owned);
                                cx.notify();
                            })),
                    )
            })
            .collect();
        div()
            .size_full()
            .child(top)
            .child(
                div()
                    .flex()
                    .gap(px(24.))
                    .px(px(40.))
                    // An organ's keys have no velocity: its side is how
                    // the devices' channels play its keyboards.
                    .child(if self.organ() {
                        self.mapping_chooser(cx)
                    } else {
                        div().flex_1().flex().flex_col().gap(px(8.)).child(label("Velocity", 13., TEXT)).child(
                            canvas(
                                |_, _, _| (),
                                move |b, _, window, _| velocity_curve(b, offset, threshold, accent, window),
                            )
                            .w_full()
                            .h(px(200.)),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .child(label("MIDI input", 13., TEXT))
                            .when(no_device, |d| {
                                d.child(div().text_size(px(13.)).text_color(hex(MUTED, 1.)).child(
                                    if self.midi.hosted() {
                                        "Notes come from the host's track."
                                    } else {
                                        "No device found. Plug one in and it connects by itself."
                                    },
                                ))
                            })
                            .children(rows)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .pt(px(10.))
                                    .border_t_1()
                                    .border_color(hex(0xFFFFFF, 0.08))
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_size(px(13.))
                                            .text_color(hex(TEXT, 1.))
                                            .child("MIDI recorder"),
                                    )
                                    .child(
                                        chip(div().id("rec"), rec, 1.)
                                            .h(px(26.))
                                            .px(px(12.))
                                            .rounded(px(13.))
                                            .child(if rec { "Recording" } else { "Off" })
                                            .child(self.at("midi:rec"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.recording = !this.recording;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// A setting of the effect in a slot, as a knob or a switch.
    fn effect_control(
        &self,
        slot: usize,
        control: &'static EffectControl,
        knob_size: f32,
        s: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(v) = self.sound.preset().and_then(|p| p.effect_value(slot, control)) else {
            return div().into_any_element();
        };
        let switch = control.kind == Kind::Switch;
        let top = if switch {
            let on = v.value >= 0.5;
            chip(div().id(SharedString::from(format!("fx-{slot}-{}", control.name))), on, s)
                .w(px(knob_size.max(46.) * s))
                .h(px(26. * s))
                .my(px((knob_size - 26.).max(0.) / 2. * s))
                .child(if on { "On" } else { "Off" })
                .child(self.at(format!("fx:toggle:{slot}:{}", control.name)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sound.edit_effects(|p| p.set_effect_value(slot, control, if on { 0. } else { 1. }));
                    this.commit();
                    cx.notify();
                }))
        } else {
            let (lo, hi) = (v.min, v.max);
            self.knob_dial(
                format!("fx-{slot}-{}", control.name),
                format!("fx:knob:{slot}:{}", control.name),
                Target::Effect(slot, control),
                v.value.clamp(lo, hi),
                (lo, hi),
                v.default,
                knob_size,
                s,
                cx,
            )
        };
        self.knob_column(top, control.name, if switch { String::new() } else { v.text }, None, 3., knob_size, s)
    }

    /// An effect node: what it is doing, its switch and its settings.
    fn effect_frame(
        &self,
        on: bool,
        anim: AnyElement,
        switch_view: AnyElement,
        knobs: Vec<AnyElement>,
        s: f32,
        open: bool,
    ) -> AnyElement {
        div()
            .size_full()
            .px(px(10. * s))
            .py(px(8. * s))
            .flex()
            .flex_col()
            .gap(px(6. * s))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8. * s))
                    .h(px(if open { 150. } else { 24. } * s))
                    .flex_none()
                    .child(div().flex_1().min_w(px(0.)).h_full().child(anim))
                    .child(switch_view),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .items_center()
                    .content_center()
                    .justify_around()
                    .when(open, |d| d.flex_wrap().gap(px(16.)))
                    .when(!open, gpui_kit::Styled::overflow_hidden)
                    .opacity(if on { 1. } else { 0.55 })
                    .children(knobs),
            )
            .into_any_element()
    }

    /// What an effect is doing, drawn from its settings and the signal's level.
    fn effect_anim(&self, slot: usize, effect: &'static EffectType, on: bool) -> AnyElement {
        let level = if on { loudness(self.level[0].max(self.level[1])) } else { 0. };
        let setting = |name: &str| {
            effect.controls.iter().find(|c| c.name == name).and_then(|c| self.sound.preset()?.effect_value(slot, c))
        };
        let unit = |name: &str, fallback: f32| {
            setting(name).map_or(fallback, |v| ((v.value - v.min) / (v.max - v.min)).clamp(0., 1.))
        };
        let rate = setting("Rate").map_or(1., |v| v.value.abs().clamp(0.05, 12.));
        let clock = self.clock;
        let alpha = if on { 0.45 + 0.55 * level } else { 0.25 };
        let colour = hex(YELLOW_HEX, alpha);
        match effect.name {
            "Delay" => {
                // Repeats: each dot quieter by the feedback, lit as the echo passes it.
                let feedback = unit("Feedback", 0.4);
                canvas(
                    |_, _, _| (),
                    move |b, _, window, _| {
                        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                        for i in 0..6 {
                            let strength = feedback.max(0.15).powi(i);
                            let lit = 1. - ((clock * 1.2).fract() * 6. - i as f32).abs().min(1.);
                            let r = 2. + 4. * strength;
                            let at = point(b.origin.x + px(w * (i as f32 + 0.5) / 6. - r), b.origin.y + px(h / 2. - r));
                            window.paint_quad(
                                fill(
                                    Bounds::new(at, size(px(2. * r), px(2. * r))),
                                    hex(
                                        YELLOW_HEX,
                                        (if on { 0.2 } else { 0.12 }) + level * strength * (0.3 + 0.7 * lit),
                                    ),
                                )
                                .corner_radii(px(r)),
                            );
                        }
                    },
                )
                .size_full()
                .into_any_element()
            }
            "Equalizer" => {
                // The bands' gains, brightening with the signal.
                let gains: Vec<f32> = (1..=5)
                    .map(|i| {
                        let v = setting(&format!("Band {i}"));
                        v.map_or(0.5, |v| ((v.value - v.min) / (v.max - v.min)).clamp(0., 1.))
                    })
                    .collect();
                canvas(
                    |_, _, _| (),
                    move |b, _, window, _| {
                        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                        window.paint_quad(fill(
                            Bounds::new(point(b.origin.x, b.origin.y + px(h / 2.)), size(b.size.width, px(1.))),
                            hex(0xFFFFFF, 0.14),
                        ));
                        for (i, g) in gains.iter().enumerate() {
                            let x = b.origin.x + px(w * (i as f32 + 0.25) / 5.);
                            let (top, height) = if *g >= 0.5 {
                                (h / 2. - (g - 0.5) * h, ((g - 0.5) * h).max(1.))
                            } else {
                                (h / 2., ((0.5 - g) * h).max(1.))
                            };
                            window.paint_quad(
                                fill(
                                    Bounds::new(point(x, b.origin.y + px(top)), size(px(w / 10.), px(height))),
                                    colour,
                                )
                                .corner_radii(px(1.)),
                            );
                        }
                    },
                )
                .size_full()
                .into_any_element()
            }
            "Compressor" | "Compressor 2" => {
                // How far the signal stands over the threshold.
                let threshold = unit("Threshold", 0.5);
                canvas(
                    |_, _, _| (),
                    move |b, _, window, _| {
                        let w = f32::from(b.size.width);
                        let track = Bounds::new(point(b.origin.x, b.center().y - px(3.)), size(b.size.width, px(6.)));
                        window.paint_quad(fill(track, hex(0, 0.3)).corner_radii(px(3.)));
                        window.paint_quad(
                            fill(Bounds::new(track.origin, size(px(w * level), px(6.))), colour).corner_radii(px(3.)),
                        );
                        window.paint_quad(fill(
                            Bounds::new(
                                point(b.origin.x + px(w * threshold), track.origin.y - px(2.)),
                                size(px(1.5), px(10.)),
                            ),
                            hex(TEXT, 0.8),
                        ));
                    },
                )
                .size_full()
                .into_any_element()
            }
            "Fuzz" | "Amp" => {
                // A wave clipping harder with the drive.
                let drive = unit("Drive", 0.5);
                wave(clock * 2., 3., level, 1. - 0.75 * drive, colour).size_full().into_any_element()
            }
            // The sweep of the low-frequency oscillator, at its rate.
            _ => wave(clock * rate, 1.5, level.max(if on { 0.08 } else { 0. }), 1., colour)
                .size_full()
                .into_any_element(),
        }
    }

    /// An effect of the rack.
    fn effect_body(&self, slot: usize, space: Space, cx: &mut Context<Self>) -> AnyElement {
        let (s, open) = (space.scale, space.shows_open());
        let Some(effect) = self.sound.preset().and_then(|p| p.effect(slot)) else { return div().into_any_element() };
        let on = self.sound.preset().is_some_and(|p| p.effect_on(slot));
        let switch_view = chip(div().id(("fx-on", slot)), on, s)
            .h(px(22. * s))
            .px(px(10. * s))
            .rounded(px(11. * s))
            .flex_none()
            .child(if on { "On" } else { "Bypassed" })
            .child(self.at(format!("fx:on:{slot}")))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.sound.edit_effects(|p| p.set_effect_on(slot, !on));
                this.commit();
                cx.notify();
            }))
            .into_any_element();
        let main = if effect.main > 4 && effect.controls.len() > 12 { effect.main } else { effect.main.min(4) };
        let closed_knob = 32.;
        let open_knob = if effect.controls.len() > 12 { 44. } else { 72. };
        let mut knobs: Vec<AnyElement> = effect
            .controls
            .iter()
            .take(if open { usize::MAX } else { main })
            .map(|c| self.effect_control(slot, c, if open { open_knob } else { closed_knob }, s, cx))
            .collect();
        // Open, the Equalizer's settings stand in rows, a column for each band.
        if open && effect.controls.len() > 12 {
            let mut rows = Vec::new();
            while !knobs.is_empty() {
                let rest = knobs.split_off(knobs.len().min(main));
                rows.push(
                    div()
                        .w_full()
                        .flex()
                        .justify_around()
                        .children(std::mem::replace(&mut knobs, rest))
                        .into_any_element(),
                );
            }
            knobs = vec![div().w_full().flex().flex_col().gap(px(10.)).children(rows).into_any_element()];
        }
        self.effect_frame(on, self.effect_anim(slot, effect, on), switch_view, knobs, s, open)
    }

    fn reverb_body(&self, space: Space, cx: &mut Context<Self>) -> AnyElement {
        let (s, open) = (space.scale, space.shows_open());
        let on = self.param(REVERB_SWITCH).is_some_and(|p| p.value >= 0.5);
        let switch_view = chip(div().id("fx-reverb"), on, s)
            .h(px(22. * s))
            .px(px(10. * s))
            .rounded(px(11. * s))
            .flex_none()
            .child(if on { "On" } else { "Bypassed" })
            .child(self.at(format!("switch:{REVERB_SWITCH}")))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.edit(REVERB_SWITCH, if on { 0. } else { 1. });
                this.commit();
                cx.notify();
            }))
            .into_any_element();
        let knobs: Vec<AnyElement> = REVERB_CONTROLS
            .iter()
            .filter(|c| self.param(c.id).is_some())
            .take(if open { usize::MAX } else { 4 })
            .map(|c| self.control(*c, if open { 72. } else { 32. }, s, cx))
            .collect();
        self.effect_frame(on, self.tail_view().size_full().into_any_element(), switch_view, knobs, s, open)
    }

    /// The list of what can be added, where it was asked for: a search field
    /// over the items, which can be clicked or dragged out onto a wire.
    fn add_menu_popover(&self, cx: &mut Context<Self>) -> KitPopover {
        let me = cx.entity();
        let layout = self.layout.clone();
        let (left, top) = match self.add_menu() {
            Some(menu) => {
                let count = self.add_items(menu).len();
                let full = self.rack().len() >= EFFECT_SLOTS;
                let height = 92. + 28. * count as f32 + if full { 22. } else { 0. };
                (
                    f32::from(menu.at.x).min(self.width - ADD_MENU_WIDTH - 16.).max(8.),
                    f32::from(menu.at.y).min(self.height - height - 8.).max(TITLE_BAR + 6.),
                )
            }
            None => (0., 0.),
        };
        let input = self.add_input.as_ref().map(|(input, _)| input.clone());
        let mut popover =
            self.popover_at("addmenu", point(px(left), px(top)), Anchor::TopLeft, Popover::is_add_menu, cx);
        if let Some(input) = &input {
            popover = popover.track_focus(&input.focus_handle(cx));
        }
        popover.content(move |_, _, cx| {
            let (Some(input), Some(menu)) = (&input, me.read(cx).add_menu()) else { return div() };
            let this = me.read(cx);
            let full = this.rack().len() >= EFFECT_SLOTS;
            let row = |item: Item| {
                let me = me.clone();
                div()
                    .id(SharedString::from(format!("add-{}", item.name())))
                    .relative()
                    .w_full()
                    .h(px(28.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(|d| d.bg(hex(0xFFFFFF, 0.09)))
                    .text_size(px(13.))
                    .text_color(hex(TEXT, 1.))
                    .child(item.name())
                    .child(tag(&layout, format!("add:{}", item.name()).into()))
                    .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, _, cx| {
                        me.update(cx, |this, cx| {
                            if let Popover::AddMenu(menu) = &mut this.popover {
                                menu.placing = Some(Placing { item, from: e.position, to: e.position });
                            }
                            cx.notify();
                        });
                        cx.stop_propagation();
                    })
            };
            let note = |text: &'static str| {
                div().px(px(10.)).pt(px(4.)).text_size(px(11.)).text_color(hex(MUTED, 1.)).child(text)
            };
            popover_panel(div())
                .w(px(ADD_MENU_WIDTH))
                .p(px(8.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(tag(&layout, "addmenu".into()))
                .child(
                    div()
                        .h(px(28.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .rounded(px(7.))
                        .bg(hex(0, 0.24))
                        .text_size(px(13.))
                        .text_color(hex(TEXT, 1.))
                        .child(Input::new(input).appearance(false).bordered(false).focus_bordered(false)),
                )
                .children(this.add_items(menu).into_iter().map(row))
                .when(full, |d| d.child(note("The rack holds three effects: remove one to add another.")))
                .child(note("Click to add, or drag onto a wire."))
        })
    }

    /// What the add menu offers: what can be added there, narrowed by what was typed.
    fn add_items(&self, menu: &AddMenu) -> Vec<Item> {
        let query = menu.query.to_lowercase();
        self.addable(menu.after).into_iter().filter(|item| item.name().to_lowercase().contains(&query)).collect()
    }

    /// What is being dragged out of the add menu, under the pointer.
    fn placing_view(&self) -> Option<impl IntoElement + use<>> {
        let Placing { item, to: at, .. } = self.add_menu()?.placing?;
        Some(
            glass(div(), 10.)
                .absolute()
                .left(at.x - px(50.))
                .top(at.y - px(14.))
                .h(px(28.))
                .px(px(12.))
                .flex()
                .items_center()
                .text_size(px(12.))
                .text_color(hex(TEXT, 1.))
                .child(item.name()),
        )
    }

    /// The reverb's tail: a falling curve as tall as the room still rings.
    fn tail_view(&self) -> impl IntoElement + Styled + use<> {
        let on = self.param("reverb_switch").is_some_and(|p| p.value >= 0.5);
        let tail = if on { loudness(self.tail) } else { 0. };
        canvas(
            |_, _, _| (),
            move |b, _, window, _| {
                let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                window.paint_quad(fill(
                    Bounds::new(point(b.origin.x, b.origin.y + px(h - 1.)), size(b.size.width, px(1.))),
                    hex(0xFFFFFF, 0.12),
                ));
                let on_line = |t: f32| b.origin + point(px(t * w), px(h - 2. - (h - 4.) * tail * (-3.5 * t).exp()));
                let mut path = PathBuilder::stroke(px(2.));
                path.move_to(on_line(0.));
                for step in 1..=32 {
                    path.line_to(on_line(step as f32 / 32.));
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, hex(YELLOW_HEX, if on { 0.45 + 0.55 * tail } else { 0.25 }));
                }
            },
        )
    }

    /// Output: volume, the limiter and the level.
    fn output_body(&self, space: Space, cx: &mut Context<Self>) -> AnyElement {
        let (s, open) = (space.scale, space.shows_open());
        let knobs: Vec<AnyElement> = OUTPUT_CONTROLS
            .iter()
            .filter(|c| self.param(c.id).is_some())
            .take(if open { usize::MAX } else { 2 })
            .map(|c| self.control(*c, if open { 84. } else { 34. }, s, cx))
            .collect();
        let level = self.level.map(loudness);
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_between()
            .px(px(if open { 60. } else { 10. } * s))
            .py(px(10. * s))
            .gap(px(8. * s))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_around()
                    .when(!open, |d| d.flex_col().gap(px(6. * s)))
                    .children(knobs),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |b, _, window, _| {
                        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                        for (side, level) in level.iter().enumerate() {
                            let x = b.origin.x + px(side as f32 * w * 0.56);
                            let width = w * 0.44;
                            window.paint_quad(
                                fill(Bounds::new(point(x, b.origin.y), size(px(width), b.size.height)), hex(0, 0.34))
                                    .corner_radii(px(width / 2.)),
                            );
                            window.paint_quad(
                                fill(
                                    Bounds::new(
                                        point(x, b.origin.y + px(h * (1. - level))),
                                        size(px(width), px(h * level)),
                                    ),
                                    hex(YELLOW_HEX, 1.),
                                )
                                .corner_radii(px(width / 2.)),
                            );
                        }
                    },
                )
                .flex_none()
                .w(px(22. * s))
                .h(px(if open { 400. } else { 110. } * s)),
            )
            .into_any_element()
    }

    /// A value dragged along a track. `id` tags the element.
    fn slider(
        &self,
        id: String,
        target: Target,
        v: f32,
        (lo, hi): (f32, f32),
        default: f32,
        length: f32,
        vertical: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let u = ((v - lo) / (hi - lo)).clamp(0., 1.);
        let accent = self.accent_hsla(1.);
        let d = div()
            .id(SharedString::from(id.clone()))
            .relative()
            .cursor_pointer()
            .child(canvas(|_, _, _| (), move |b, _, window, _| fader(b, u, vertical, accent, window)).size_full())
            .child(self.at(id))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(Self::value_press(target, v, (lo, hi), default, vertical, (hi - lo) / length)),
            );
        if vertical { d.w(px(26.)).h(px(length)) } else { d.w(px(length)).h(px(18.)) }
    }

    /// A small on/off button of the mixer.
    fn small_toggle(
        &self,
        id: String,
        text: &'static str,
        on: bool,
        cx: &mut Context<Self>,
        click: impl Fn(&mut Self) + 'static,
    ) -> Stateful<Div> {
        chip(div().id(SharedString::from(id.clone())), on, 1.)
            .flex_1()
            .w_full()
            .min_w(px(24.))
            .h(px(22.))
            .rounded(px(6.))
            .text_size(px(10.))
            .child(text)
            .child(self.at(id))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                click(this);
                this.commit();
                cx.notify();
            }))
    }

    /// One microphone's strip: model, enable, mute, solo, fader, pan, polarity and delays.
    fn strip(&self, slot: usize, r: &omnicoustic::Microphone, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (accent, selected) = (self.accent_hsla(1.), slot == self.shown.mic_sel);
        let tag = |what: &str| format!("strip:{slot}:{what}");
        let flip = move |t: Toggle| move |this: &mut Self| this.sound.edit_mics(|s| t.flip(&mut s.mics[slot]));
        let field = |f: Field| f.get_from(r);
        let level = field(Field::Level(slot));
        let pan = field(Field::Pan(slot));
        let delay = |side: &'static str, f: Field, invert: Toggle, on: bool, cx: &mut Context<Self>| {
            let v = field(f);
            let (lo, hi) = f.range();
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.))
                .child(self.small_toggle(tag(side), side, on, cx, flip(invert)))
                .child(
                    div()
                        .id(SharedString::from(tag(&format!("delay{side}"))))
                        .relative()
                        .text_size(px(10.))
                        .text_color(hex(MUTED, 1.))
                        .cursor_pointer()
                        .child(f.text(v))
                        .child(self.at(tag(&format!("delay{side}"))))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                this.pointer = Pointer::Drag(Drag::Value {
                                    target: Target::Mic(f),
                                    start: f32::from(e.position.y),
                                    vertical: true,
                                    v0: v,
                                    per_px: (hi - lo) / 400.,
                                    lo,
                                    hi,
                                });
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ),
                )
        };
        div()
            .id(SharedString::from(tag("strip")))
            .w(px(STRIP))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(5.))
            .p(px(6.))
            .rounded(px(10.))
            .border_1()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.shown.mic_sel = slot;
                    cx.notify();
                }),
            )
            .border_color(if selected { self.accent_hsla(0.7) } else { hex(0xFFFFFF, 0.08) })
            .bg(hex(0xFFFFFF, 0.05))
            .opacity(if r.on { 1. } else { 0.55 })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if selected { accent } else { hex(TEXT, 1.) })
                            .child(format!("{}", slot + 1)),
                    )
                    .child(div().flex_1())
                    .child(self.small_toggle(tag("on"), if r.on { "On" } else { "Off" }, r.on, cx, flip(Toggle::On))),
            )
            .child(
                div()
                    .id(SharedString::from(tag("menu")))
                    .relative()
                    .h(px(30.))
                    .rounded(px(6.))
                    .bg(hex(0xFFFFFF, 0.07))
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .overflow_hidden()
                    .text_size(px(9.))
                    .text_color(hex(TEXT, 1.))
                    .child(mics::model_name(r.model))
                    .child(self.at(tag("menu")))
                    .on_mouse_down(
                        MouseButton::Left,
                        self.opens(
                            move |p| matches!(p, Popover::MicModels(open) if *open == slot),
                            cx,
                            move |_| Popover::MicModels(slot),
                        ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.shown.mic_sel = slot;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .child(self.small_toggle(tag("mute"), "M", Toggle::Mute.get(r), cx, flip(Toggle::Mute)))
                    .child(self.small_toggle(tag("solo"), "S", Toggle::Solo.get(r), cx, flip(Toggle::Solo))),
            )
            .child(
                div().flex().justify_center().child(
                    div()
                        .relative()
                        .child(self.slider(
                            tag("level"),
                            Target::Mic(Field::Level(slot)),
                            level,
                            Field::Level(slot).range(),
                            0.,
                            FADER,
                            true,
                            cx,
                        ))
                        .child(self.fader_meter(self.mic_sound(r), FADER, 3.)),
                ),
            )
            .child(
                div()
                    .text_size(px(10.))
                    .text_color(hex(MUTED, 1.))
                    .flex()
                    .justify_center()
                    .whitespace_nowrap()
                    .child(Field::Level(slot).text(level)),
            )
            .child(self.slider(
                tag("pan"),
                Target::Mic(Field::Pan(slot)),
                pan,
                Field::Pan(slot).range(),
                0.,
                STRIP - 14.,
                false,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .child(delay("L", Field::DelayL(slot), Toggle::InvertL, Toggle::InvertL.get(r), cx))
                    .child(delay("R", Field::DelayR(slot), Toggle::InvertR, Toggle::InvertR.get(r), cx)),
            )
    }

    /// One microphone in the small node: its fader and its level.
    /// What a strip's meter shows: the output's level through the strip's own fader; nothing when it is silent.
    fn mic_sound(&self, r: &omnicoustic::Microphone) -> f32 {
        if !r.on || mics::send(r).is_some_and(|x| x.mute) {
            return 0.;
        }
        self.level[0].max(self.level[1]) * 10f32.powf(Field::Level(0).get_from(r) / 20.)
    }

    /// A level beside a fader, as long as the fader.
    fn fader_meter(&self, level: f32, length: f32, width: f32) -> impl IntoElement + use<> {
        div()
            .absolute()
            .top_0()
            .right(px(0.))
            .w(px(width))
            .h(px(length))
            .rounded(px(width / 2.))
            .bg(hex(0xFFFFFF, 0.07))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(length * loudness(level)))
                    .rounded(px(width / 2.))
                    .bg(hex(YELLOW_HEX, 0.95)),
            )
    }

    fn small_strip(
        &self,
        slot: usize,
        r: &omnicoustic::Microphone,
        length: f32,
        s: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let selected = slot == self.shown.mic_sel;
        let level = Field::Level(slot).get_from(r);
        div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(3. * s))
            .py(px(3. * s))
            .rounded(px(7. * s))
            .border_1()
            .border_color(if selected { self.accent_hsla(0.75) } else { hex(0xFFFFFF, 0.06) })
            .bg(hex(0xFFFFFF, 0.04))
            .opacity(if r.on { 1. } else { 0.5 })
            .child(
                div()
                    .text_size(px(11. * s))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if selected { self.accent_hsla(1.) } else { hex(TEXT, 1.) })
                    .child(format!("{}", slot + 1)),
            )
            .child(
                div()
                    .relative()
                    .child(
                        self.slider(
                            format!("strip:{slot}:level"),
                            Target::Mic(Field::Level(slot)),
                            level,
                            Field::Level(slot).range(),
                            0.,
                            length,
                            true,
                            cx,
                        )
                        .w(px(20. * s)),
                    )
                    .child(self.fader_meter(self.mic_sound(r), length, 2.5 * s)),
            )
            .child(div().text_size(px(9. * s)).text_color(hex(MUTED, 1.)).whitespace_nowrap().child(if r.on {
                format!("{level:+.0}")
            } else {
                "Off".into()
            }))
    }

    /// The Microphones node: the instrument with its mics around it and the
    /// main knobs; open, the selected mic's settings and the stereo techniques.
    fn mics_body(&self, space: Space, cx: &mut Context<Self>) -> AnyElement {
        let (s, open) = (space.scale, space.shows_open());
        let prims = self.mic_prims.clone();
        let rings = self.mic_rings();
        let stage_view = div()
            .absolute()
            .size_full()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press_mics))
            .on_scroll(cx.listener(Self::scroll_mics))
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, cx| {
                        paint::prims(&prims, window, cx);
                        for (c, radius, alpha) in &rings {
                            let r = px(*radius);
                            window.paint_quad(quad(
                                Bounds::new(point(px(c[0]) - r, px(c[1]) - r), size(r * 2., r * 2.)),
                                r,
                                hex(0, 0.),
                                px(1.5),
                                hex(YELLOW_HEX, *alpha),
                                BorderStyle::Solid,
                            ));
                        }
                    },
                )
                .size_full(),
            );
        if !open {
            return div()
                .relative()
                .size_full()
                .child(stage_view)
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px((KNOB_ROW + MIC_MIX) * s))
                        .bg(hex(0x2E2B28, 1.))
                        .rounded_b(px(10. * s))
                        .occlude()
                        .child(self.small_mixer(s, cx)),
                )
                .into_any_element();
        }
        let knobs: Vec<AnyElement> =
            MIC_CONTROLS.iter().filter(|c| self.param(c.id).is_some()).map(|c| self.control(*c, 44., 1., cx)).collect();
        let inspector = self.inspector(s, open, space.height, cx);
        let tech = |t: Technique| {
            let on = t == self.shown.technique;
            chip(div().id(SharedString::from(format!("tech-{}", t.title()))), on, 1.)
                .w(px(72.))
                .h(px(26.))
                .rounded(px(8.))
                .child(t.title())
                .child(self.at(format!("tech:{}", t.title())))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.shown.technique = t;
                    this.shown.mic_sel = 0;
                    if let Popover::MicModels(_) = this.popover {
                        this.popover = Popover::None;
                    }
                    if let Some(factory) = this.sound.factory_mics().cloned() {
                        let model = &this.model;
                        this.sound.edit_mics(|s| mics::apply(s, t, model, &factory));
                    }
                    this.commit();
                    cx.notify();
                }))
        };
        div()
            .relative()
            .size_full()
            .child(stage_view)
            .children(inspector)
            .child(
                div()
                    .absolute()
                    .left(px(14.))
                    .top(px(12.))
                    .text_size(px(12.))
                    .text_color(hex(MUTED, 1.))
                    .child("Drag a mic to move it, with ⌥ to raise it. Drag its dot to turn it. Drag elsewhere to look around, scroll to come nearer.")
                    .child(self.at("playing:hint")),
            )
            .child(
                glass(div(), 14.)
                    .absolute()
                    .left(px(10.))
                    .right(px(10.))
                    .bottom(px(10.))
                    .h(px(OPEN_TECH))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(14.))
                    .occlude()
                    .child(self.at("techniques"))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap(px(14.))
                            .w(px(232.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(label("Mic presets", 11., MUTED))
                                    .child(div().flex().flex_wrap().gap(px(4.)).children(Technique::ALL.map(tech))),
                            )
                            .child(self.compensation(cx))
                            .child(div().flex().gap(px(16.)).children(knobs)),
                    )
                    .child(self.open_mixer(cx)),
            )
            .into_any_element()
    }

    /// Each mic's fader and the mixed output's, in the small Microphones.
    fn small_mixer(&self, s: f32, cx: &mut Context<Self>) -> AnyElement {
        let Some(setup) = self.sound.preset().map(|p| &p.microphones) else { return div().into_any_element() };
        let (volume, bus_pan) = (Field::BusVolume.get(setup).unwrap_or(0.), Field::BusPan.get(setup).unwrap_or(0.));
        let strips: Vec<AnyElement> = setup
            .mics
            .iter()
            .enumerate()
            .take(mics::SLOTS)
            .map(|(i, r)| self.small_strip(i, r, 118. * s, s, cx).into_any_element())
            .collect();
        div()
            .size_full()
            .p(px(6. * s))
            .flex()
            .flex_col()
            .gap(px(4. * s))
            .child(
                div().flex_1().min_h(px(0.)).flex().gap(px(1. * s)).children(strips).child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .h_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(3. * s))
                        .py(px(3. * s))
                        .rounded(px(7. * s))
                        .bg(hex(0xFFFFFF, 0.09))
                        .child(div().text_size(px(10. * s)).text_color(hex(TEXT, 1.)).child("Mix"))
                        .child(
                            div()
                                .relative()
                                .child(
                                    self.slider(
                                        "bus:level".into(),
                                        Target::Mic(Field::BusVolume),
                                        volume,
                                        Field::BusVolume.range(),
                                        0.,
                                        118. * s,
                                        true,
                                        cx,
                                    )
                                    .w(px(20. * s)),
                                )
                                .child(self.fader_meter(self.level[0].max(self.level[1]), 118. * s, 2.5 * s)),
                        )
                        .child(
                            div()
                                .text_size(px(9. * s))
                                .text_color(hex(MUTED, 1.))
                                .whitespace_nowrap()
                                .child(Field::BusVolume.text(volume).replace(" dB", "")),
                        ),
                ),
            )
            .child(div().flex_none().flex().justify_center().child(self.mic_knob(
                "bus:pan".into(),
                "Pan",
                Field::BusPan,
                bus_pan,
                0.,
                26.,
                s,
                cx,
            )))
            .into_any_element()
    }

    /// Whether the engine evens out the mics' levels and delays.
    fn compensation(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(setup) = self.sound.preset().map(|p| &p.microphones) else { return div().into_any_element() };
        let (level_comp, delay_comp) = (setup.level_compensation, setup.delay_compensation);
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(label("Compensation", 11., MUTED))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .gap(px(6.))
                    .child(self.small_toggle("comp:level".into(), "Level", level_comp, cx, |this| {
                        this.sound.edit_mics(|s| s.level_compensation = !s.level_compensation);
                    }))
                    .child(self.small_toggle("comp:delay".into(), "Delay", delay_comp, cx, |this| {
                        this.sound.edit_mics(|s| s.delay_compensation = !s.delay_compensation);
                    })),
            )
            .into_any_element()
    }

    /// Every strip in full, in the open Microphones.
    fn open_mixer(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(setup) = self.sound.preset().map(|p| &p.microphones) else { return div().into_any_element() };
        let (volume, bus_pan) = (Field::BusVolume.get(setup).unwrap_or(0.), Field::BusPan.get(setup).unwrap_or(0.));
        let strips: Vec<AnyElement> = setup
            .mics
            .iter()
            .enumerate()
            .take(mics::SLOTS)
            .map(|(i, r)| self.strip(i, r, cx).into_any_element())
            .collect();
        div()
            .h(px(320.))
            .flex()
            .justify_center()
            .gap(px(6.))
            .children(strips)
            .child(
                div()
                    .w(px(STRIP + 8.))
                    .h_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .p(px(6.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(hex(0xFFFFFF, 0.14))
                    .bg(hex(0xFFFFFF, 0.09))
                    .child(
                        div()
                            .h(px(52.))
                            .flex()
                            .items_center()
                            .text_size(px(11.))
                            .text_color(hex(TEXT, 1.))
                            .child("Mixed output")
                            .child(self.at("bus:title")),
                    )
                    .child(
                        div()
                            .relative()
                            .child(self.slider(
                                "bus:level".into(),
                                Target::Mic(Field::BusVolume),
                                volume,
                                Field::BusVolume.range(),
                                0.,
                                FADER,
                                true,
                                cx,
                            ))
                            .child(self.fader_meter(self.level[0].max(self.level[1]), FADER, 3.)),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(hex(MUTED, 1.))
                            .whitespace_nowrap()
                            .child(Field::BusVolume.text(volume)),
                    )
                    .child(self.mic_knob("bus:pan".into(), "Pan", Field::BusPan, bus_pan, 0., 40., 1., cx)),
            )
            .into_any_element()
    }

    /// The selected mic's position and aim, or the head's.
    fn inspector(&self, s: f32, open: bool, room: f32, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let setup = &self.sound.preset()?.microphones;
        let slot = self.shown.mic_sel.min(setup.mics.len().saturating_sub(1));
        let r = setup.mics.get(slot)?;
        let rows: Vec<(&'static str, Field)> = if mics::is_ear(r) {
            vec![("Head angle", Field::HeadAngle), ("Head size", Field::HeadDiameter)]
        } else {
            vec![
                ("Across", Field::X(slot)),
                ("Depth", Field::Y(slot)),
                ("Height", Field::Z(slot)),
                ("Azimuth", Field::Azimuth(slot)),
                ("Elevation", Field::Elevation(slot)),
            ]
        };
        // Open in a small window, there is less height above the mixer.
        let knob_size = if !open {
            28.
        } else if room < 900. {
            40.
        } else {
            60.
        };
        let knobs: Vec<AnyElement> = rows
            .into_iter()
            .filter_map(|(name, f)| {
                f.get(setup).map(|v| self.mic_knob(format!("insp:{name}"), name, f, v, v, knob_size, s, cx))
            })
            .collect();
        let (prox, on) = (Toggle::Proximity.get(r), r.on);
        Some(
            glass(div(), 14. * s)
                .absolute()
                .right(px(10. * s))
                .top(px(10. * s))
                .w(px(INSPECTOR * s))
                .bottom(px((OPEN_TECH + 20.) * s))
                .p(px(8. * s))
                .flex()
                .flex_col()
                .gap(px(6. * s))
                .occlude()
                .overflow_hidden()
                .child(self.at("inspector"))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(6. * s))
                        .child(label(&format!("Mic {}", slot + 1), 12. * s, TEXT))
                        .child(
                            div()
                                .text_size(px(11. * s))
                                .text_color(hex(MUTED, 1.))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(mics::model_name(r.model)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_around()
                        .gap(px(if knob_size >= 60. { 16. } else { 0. } * s))
                        .children(knobs),
                )
                .when(open, |d| {
                    d.child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(self.small_toggle("insp:proximity".into(), "Proximity", prox, cx, move |this| {
                                this.sound.edit_mics(|s| Toggle::Proximity.flip(&mut s.mics[slot]));
                            }))
                            .child(self.small_toggle("insp:enabled".into(), "Enabled", on, cx, move |this| {
                                this.sound.edit_mics(|s| Toggle::On.flip(&mut s.mics[slot]));
                            })),
                    )
                }),
        )
    }

    /// The model menu of a strip, above the mixer.
    fn model_menu(&self, cx: &mut Context<Self>) -> KitPopover {
        let me = cx.entity();
        let layout = self.layout.clone();
        let slot = if let Popover::MicModels(slot) = self.popover { slot } else { 0 };
        self.popover_at(
            "micmenu",
            point(px(self.width - 14.), px(self.height - 60.)),
            Anchor::BottomRight,
            Popover::is_mic_models,
            cx,
        )
        .content(move |_, _, cx| {
            let this = me.read(cx);
            let Some(setup) = this.sound.preset().map(|p| &p.microphones) else { return div() };
            let current = setup.mics.get(slot).map_or(0, |m| m.model);
            let line_outs = this
                .sound
                .factory_mics()
                .is_some_and(|f| f.mics.iter().any(|m| omnicoustic::mic_setup::model(m).is_pickup()));
            let accent = this.accent_hsla(0.2);
            let models =
                mics::MODELS.iter().copied().chain(if line_outs { mics::LINE_OUTS.to_vec() } else { Vec::new() });
            let row = |id: u32, name: &'static str| {
                div()
                    .id(SharedString::from(format!("menu-{id}")))
                    .relative()
                    .w(px(150.))
                    .h(px(26.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .when(id == current, |d| d.bg(accent))
                    .hover(|d| d.bg(hex(0xFFFFFF, 0.09)))
                    .text_color(hex(TEXT, 1.))
                    .child(name)
                    .child(tag(&layout, format!("menu:{id}").into()))
                    .on_click(act(&me, move |this, cx| {
                        this.sound.edit_mics(|s| s.mics[slot].model = id);
                        this.popover = Popover::None;
                        this.commit();
                        cx.notify();
                    }))
            };
            popover_panel(div())
                .w(px(486.))
                .p(px(9.))
                .flex()
                .flex_wrap()
                .gap(px(2.))
                .child(tag(&layout, "micmenu".into()))
                .children(models.map(|(id, name)| row(id, name)))
        })
    }

    /// The library: the instruments by family, and the current instrument's presets.
    fn library(&self, cx: &mut Context<Self>) -> KitPopover {
        let me = cx.entity();
        let layout = self.layout.clone();
        self.popover_at("library", point(px(88.), px(TITLE_BAR + 6.)), Anchor::TopLeft, Popover::is_library, cx)
            .content(move |_, _, cx| {
                let this = me.read(cx);
                let width = 1064f32.min(this.width - 104.);
                popover_panel(div())
                    .w(px(width))
                    .h(px(640f32.min(this.height - TITLE_BAR - 22.)))
                    .p(px(16.))
                    .flex()
                    .gap(px(16.))
                    .child(tag(&layout, "library".into()))
                    .child(this.instrument_list(&me, width - 32. - 16. - PRESET_LIST))
                    .child(this.preset_list(&me))
            })
    }

    /// The instruments by family: a heading, then the cards in rows as wide as
    /// `width` holds, in a list that scrolls.
    fn instrument_list(&self, me: &Entity<Self>, width: f32) -> impl IntoElement + use<> {
        let entries = self.catalog.entries();
        let columns = (((width + CARD_GAP) / (CARD_WIDTH + CARD_GAP)) as usize).max(1);
        let mut shelves = Vec::new();
        for family in crate::catalog::Family::ALL {
            shelves.push(Shelf::Heading(family, shelves.is_empty()));
            let members: Vec<usize> = (0..entries.len()).filter(|i| entries[*i].family == family).collect();
            shelves.extend(members.chunks(columns).map(|row| Shelf::Cards(row.to_vec())));
        }
        let sizes = shelves
            .iter()
            .map(|shelf| {
                size(
                    px(width),
                    px(match shelf {
                        Shelf::Heading(_, true) => HEADING,
                        Shelf::Heading(..) => HEADING + FAMILY_GAP,
                        Shelf::Cards(_) => CARD_HEIGHT + CARD_GAP,
                    }),
                )
            })
            .collect();
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .child(
                v_virtual_list(me.clone(), "library-instruments", Rc::new(sizes), move |this, rows, _, cx| {
                    rows.map(|row| match &shelves[row] {
                        Shelf::Heading(family, first) => div()
                            .w_full()
                            .h(px(if *first { HEADING } else { HEADING + FAMILY_GAP }))
                            .flex()
                            .items_end()
                            .pb(px(6.))
                            .child(label(family.title(), 12., MUTED))
                            .into_any_element(),
                        Shelf::Cards(members) => div()
                            .w_full()
                            .h(px(CARD_HEIGHT + CARD_GAP))
                            .flex()
                            .gap(px(CARD_GAP))
                            .children(members.iter().map(|index| this.instrument_card(*index, cx)))
                            .into_any_element(),
                    })
                    .collect()
                })
                .track_scroll(&self.library_scroll),
            )
            .child(Scrollbar::vertical(&self.library_scroll).viewport_from_layout())
    }

    /// An instrument of the library, to choose.
    fn instrument_card(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let e = &self.catalog.entries()[index];
        let on = index == self.sel;
        let sub = if e.maker.is_empty() {
            e.line.clone()
        } else {
            e.maker.split([',', '(', ';']).next().unwrap_or("").trim().to_string()
        };
        div()
            .id(SharedString::from(format!("lib-{}", e.id)))
            .relative()
            .flex_none()
            .w(px(CARD_WIDTH))
            .h(px(CARD_HEIGHT))
            .p(px(10.))
            .rounded(px(10.))
            .border_1()
            .cursor_pointer()
            .border_color(if on { self.accent_hsla(0.6) } else { hex(0, 0.) })
            .when(on, |d| d.bg(self.accent_hsla(0.1)))
            .hover(|d| d.bg(hex(0xFFFFFF, 0.07)))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hex(TEXT, 1.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(e.name.clone()),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(hex(MUTED, 1.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(sub),
            )
            .child(self.at(format!("lib:{}", e.id)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.pick(index);
                cx.notify();
            }))
    }

    /// The current instrument's presets, beside the instruments: the saved ones
    /// first, in a list that scrolls.
    fn preset_list(&self, me: &Entity<Self>) -> impl IntoElement + use<> {
        let saved = self.sound.saved_presets();
        let mut rows = Vec::new();
        if !saved.is_empty() {
            rows.push(PresetRow::Heading("My presets", false));
            rows.extend(saved.iter().map(|name| PresetRow::Preset(Chosen::Saved(name.clone()), name.clone())));
        }
        rows.push(PresetRow::Heading("Presets", !saved.is_empty()));
        rows.extend(
            self.sound
                .factory_presets()
                .iter()
                .map(|name| PresetRow::Preset(Chosen::Factory(name.clone()), self.preset_label(name))),
        );
        let height = |row: &PresetRow| match row {
            PresetRow::Heading(_, below) => PRESET_HEADING + if *below { PRESET_GAP } else { 0. },
            PresetRow::Preset(..) => PRESET_ROW,
        };
        let sizes = rows.iter().map(|row| size(px(PRESET_LIST - 16.), px(height(row)))).collect();
        div()
            .id("library-presets")
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(PRESET_LIST))
            .h_full()
            .pl(px(16.))
            .border_l_1()
            .border_color(hex(0xFFFFFF, 0.08))
            .child(
                v_virtual_list(me.clone(), "library-preset-rows", Rc::new(sizes), move |this, shown, _, cx| {
                    shown
                        .map(|row| match &rows[row] {
                            PresetRow::Heading(title, _) => div()
                                .w_full()
                                .h(px(height(&rows[row])))
                                .flex()
                                .items_end()
                                .pb(px(4.))
                                .child(label(title, 12., MUTED))
                                .into_any_element(),
                            PresetRow::Preset(chosen, text) => {
                                this.preset_row(chosen.clone(), text, cx).into_any_element()
                            }
                        })
                        .collect()
                })
                .track_scroll(&self.preset_scroll),
            )
            .child(Scrollbar::vertical(&self.preset_scroll).viewport_from_layout())
    }

    /// A preset of the library, to choose.
    fn preset_row(&self, chosen: Chosen, text: &str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let on = *self.sound.chosen() == chosen;
        div().w_full().h(px(PRESET_ROW)).pb(px(2.)).child(
            div()
                .id(SharedString::from(format!("preset-{chosen:?}")))
                .relative()
                .size_full()
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .border_1()
                .cursor_pointer()
                .border_color(if on { self.accent_hsla(0.6) } else { hex(0, 0.) })
                .when(on, |d| d.bg(self.accent_hsla(0.1)))
                .hover(|d| d.bg(hex(0xFFFFFF, 0.07)))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(hex(TEXT, 1.))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(text.to_string()),
                )
                .child(self.at(format!("lib:preset:{text}")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pick_preset(chosen.clone());
                    cx.notify();
                })),
        )
    }

    fn help_popover(&self, cx: &mut Context<Self>) -> KitPopover {
        let rows = [
            ("Click a key, string or bar", "plays it"),
            ("A W S E D F T G Y H U J K O L P ;", "play from C4"),
            ("Z / X", "octave down / up"),
            ("Space", "hold the sustain pedal"),
            ("A MIDI keyboard", "connects by itself; open the MIDI node to list devices"),
            ("Drag a knob up or down", "turn it; double-click resets it"),
            ("+ or right-click the canvas", "add a node; drag it onto a wire to insert it there"),
            ("Drag a wire to empty canvas", "add what can follow it"),
            ("× or Delete", "remove the selected node; the chain closes up"),
            ("Wire one effect to another", "changes their order"),
            ("Scroll over the graph", "zoom about the pointer; drag its background to move it"),
            ("Open on a node", "fills the window with it"),
            ("Scroll over the open Instrument", "zoom into the keys; sideways moves along them"),
            ("Microphones: drag a mic", "move it; hold ⌥ to raise it; drag its dot to turn it"),
            ("Esc", "close popovers"),
        ];
        let layout = self.layout.clone();
        self.popover_at("help", point(px(320.), px(TITLE_BAR + 6.)), Anchor::TopLeft, Popover::is_help, cx).content(
            move |_, _, _| {
                popover_panel(div())
                    .w(px(470.))
                    .p(px(18.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(tag(&layout, "helppop".into()))
                    .child(label("Playing Omnicoustic", 13., TEXT))
                    .children(rows.into_iter().map(|(k, v)| {
                        div()
                            .flex()
                            .gap(px(12.))
                            .text_size(px(12.))
                            .child(div().w(px(210.)).flex_shrink_0().text_color(hex(TEXT, 1.)).child(k))
                            .child(div().text_color(hex(MUTED, 1.)).child(v))
                    }))
            },
        )
    }

    /// Rings spreading from each mic that hears something, as loud as the output.
    fn mic_rings(&self) -> Vec<([f32; 2], f32, f32)> {
        let level = loudness(self.level[0].max(self.level[1]));
        if level <= 0. {
            return Vec::new();
        }
        let Some(shot) = &self.mic_shot else { return Vec::new() };
        let phase = (self.clock / 1.4).fract();
        self.mics_now
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.muted)
            .filter_map(|(i, _)| shot.mics.get(i).copied().flatten())
            .map(|m| (m.0, 8. + 26. * phase, level * (1. - phase)))
            .collect()
    }

    fn shoot_stage(&self, view: &View, pose: Option<&Camera>, viewport: [f32; 4], mics: bool) -> Shot {
        let ped = self.pedals();
        let pose = pose.map(Camera::pose).unwrap_or_else(|| stage::frame(&self.model, view, &[]));
        let k = self.param("condition").map_or(0., |p| p.value / 10.) * 0.7;
        let look = Look {
            viewport,
            accent: stage::YELLOW,
            body: [
                BODY[0] + (WORN[0] - BODY[0]) * k,
                BODY[1] + (WORN[1] - BODY[1]) * k,
                BODY[2] + (WORN[2] - BODY[2]) * k,
            ],
            mics: if mics { &self.mics_now } else { &[] },
            selected_mic: mics.then_some(self.shown.mic_sel),
            fit: self.fit,
            zoom: if mics { 1. } else { self.zoom },
            pan: if mics { 0. } else { self.pan },
            lid: self.param("lid_position").map_or(1., |p| p.value),
            marks: self.graph.space(MICS_NODE).scale,
        };
        stage::shoot(&self.model, pose, &self.rings, &ped, &look)
    }

    /// The wires along the chain: gestures and the sound field follow what
    /// rings, audio the output's level.
    fn wires(&self) -> Vec<Wire> {
        let ringing = self.rings.energy.iter().copied().fold(0., f32::max).min(1.);
        let audio = loudness(self.level[0].max(self.level[1]));
        self.chain()
            .windows(2)
            .map(|pair| Wire {
                from: PinId { node: pair[0], pin: 0 },
                to: PinId { node: pair[1], pin: 0 },
                level: if pair[0] < MICS_NODE { ringing } else { audio },
            })
            .collect()
    }
}

/// The wires the hand may make: effects run one after another, so what can
/// change is their order, between the microphones and the reverb and output.
fn rewires(from: PinId, to: PinId) -> bool {
    let effect = |node: usize| (FX_NODE..REVERB_NODE).contains(&node);
    from.node != to.node
        && (from.node == MICS_NODE || effect(from.node))
        && (effect(to.node) || (effect(from.node) && matches!(to.node, REVERB_NODE | OUTPUT_NODE)))
}

impl GraphHost for Omni {
    fn graph(&mut self) -> &mut Graph {
        &mut self.graph
    }

    /// Joining an effect after another moves it there in the rack.
    fn connect(&mut self, from: PinId, to: PinId) {
        let slot = |node: usize| (FX_NODE..REVERB_NODE).contains(&node).then(|| node - FX_NODE);
        let mut order = self.rack();
        let before = order.clone();
        match (slot(from.node), slot(to.node)) {
            (None, Some(moved)) => {
                order.retain(|s| *s != moved);
                order.insert(0, moved);
            }
            (Some(first), Some(moved)) => {
                order.retain(|s| *s != moved);
                let at = order.iter().position(|s| *s == first).map_or(order.len(), |at| at + 1);
                order.insert(at, moved);
            }
            (Some(last), None) => {
                order.retain(|s| *s != last);
                order.push(last);
            }
            (None, None) => {}
        }
        if order != before {
            self.order_rack(order);
            self.commit();
        }
    }

    /// The chain has no gaps: a wire pulled off goes back.
    fn disconnect(&mut self, _: PinId, _: PinId) {}

    fn remove_node(&mut self, node: usize) {
        match node {
            BOUNCE_NODE => self.edit("bounce_switch", 0.),
            NOTE_EFFECTS_NODE => {
                self.shown.note_effects = Presence::FromPreset;
                for id in ["nfx_vibrato", "nfx_tremolo_depth"] {
                    self.edit(id, 0.);
                }
            }
            REVERB_NODE => {
                self.shown.reverb = Presence::Removed;
                self.edit(REVERB_SWITCH, 0.);
            }
            n if (FX_NODE..REVERB_NODE).contains(&n) => {
                self.sound.edit_effects(|p| p.set_effect(n - FX_NODE, None));
                // The rest close up in order.
                let order = self.rack();
                self.order_rack(order);
            }
            _ => return,
        }
        self.graph.selected = None;
        self.graph.show_open(None);
        self.commit();
    }

    /// A wire dropped on the canvas offers what could follow it.
    fn dropped_wire(&mut self, from: PinId, at: Point<Pixels>) {
        if !self.addable(Some(from.node)).is_empty() {
            self.open_add_menu(at, Some(from.node));
        }
    }

    /// A right-click offers what can be added, for the wire under it if any.
    fn context_menu(&mut self, at: Point<Pixels>) {
        let on_wire =
            self.graph.wire_at(at).map(|wire| wire.from.node).filter(|node| !self.addable(Some(*node)).is_empty());
        self.open_add_menu(at, on_wire);
    }
}

/// A wave moving with `phase`: `cycles` across, `level` tall, clipped at `ceiling`.
fn wave(phase: f32, cycles: f32, level: f32, ceiling: f32, colour: Hsla) -> impl IntoElement + Styled {
    canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
            let at = |t: f32| {
                let y = ((t * cycles + phase) * std::f32::consts::TAU).sin().clamp(-ceiling, ceiling) * level;
                b.origin + point(px(t * w), px(h / 2. - y * (h / 2. - 2.)))
            };
            let mut path = PathBuilder::stroke(px(1.5));
            path.move_to(at(0.));
            for step in 1..=48 {
                path.line_to(at(step as f32 / 48.));
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, colour);
            }
        },
    )
}

/// Tags the parent element with `name` in `layout`.
fn tag(layout: &Layout, name: SharedString) -> impl IntoElement + use<> {
    let layout = layout.clone();
    canvas(move |b, _, _| layout.borrow_mut().push((name, b)), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
}

/// Wide letter spacing for serif wordmarks (STEINWAY & SONS).
fn spaced(s: &str) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 {
            out.push_str("\u{2009}\u{200A}");
        }
        out.push(ch);
    }
    out
}

fn chord_name(notes: &[u8]) -> Option<String> {
    const NAMES: [&str; 12] = ["C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B"];
    const CHORDS: [(&str, &[u8]); 8] = [
        ("", &[0, 4, 7]),
        ("m", &[0, 3, 7]),
        ("7", &[0, 4, 7, 10]),
        ("maj7", &[0, 4, 7, 11]),
        ("m7", &[0, 3, 7, 10]),
        ("sus4", &[0, 5, 7]),
        ("dim", &[0, 3, 6]),
        ("aug", &[0, 4, 8]),
    ];
    let mut pcs = [false; 12];
    for n in notes {
        pcs[*n as usize % 12] = true;
    }
    let set: Vec<u8> = (0..12).filter(|p| pcs[*p as usize]).collect();
    let bass = *notes.iter().min()? % 12;
    if set.len() < 3 {
        return None;
    }
    for root in &set {
        for (name, iv) in CHORDS {
            if iv.len() == set.len() && iv.iter().all(|i| pcs[((root + i) % 12) as usize]) {
                let slash = if bass != *root { format!("/{}", NAMES[bass as usize]) } else { String::new() };
                return Some(format!("{}{name}{slash}", NAMES[*root as usize]));
            }
        }
    }
    None
}

/// A mixer fader or pan slider: a track, filled up to `u` from its start, and a thumb.
fn fader(b: Bounds<Pixels>, u: f32, vertical: bool, accent: Hsla, window: &mut Window) {
    let (x, y, w, h) =
        (f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height));
    let (cx_, cy_) = (x + w / 2., y + h / 2.);
    let (track, fill_box, thumb) = if vertical {
        let at = y + h * (1. - u);
        (
            Bounds::new(point(px(cx_ - 2.), px(y)), size(px(4.), px(h))),
            Bounds::new(point(px(cx_ - 2.), px(at)), size(px(4.), px(y + h - at))),
            Bounds::new(point(px(cx_ - w.min(18.) / 2.), px(at - 5.)), size(px(w.min(18.)), px(10.))),
        )
    } else {
        let at = x + w * u;
        (
            Bounds::new(point(px(x), px(cy_ - 2.)), size(px(w), px(4.))),
            Bounds::new(point(px(x), px(cy_ - 2.)), size(px(w * u), px(4.))),
            Bounds::new(point(px((at - 6.).clamp(x, x + w - 12.)), px(cy_ - 6.)), size(px(12.), px(12.))),
        )
    };
    window.paint_quad(fill(track, hex(0xFFFFFF, 0.12)).corner_radii(px(2.)));
    window.paint_quad(fill(fill_box, accent.opacity(0.7)).corner_radii(px(2.)));
    window.paint_quad(quad(thumb, px(4.), hex(0x57524C, 1.), px(1.), hex(0xFFFFFF, 0.4), BorderStyle::Solid));
}

fn velocity_curve(b: Bounds<Pixels>, offset: f32, threshold: f32, accent: Hsla, window: &mut Window) {
    let (x, y, w, h) =
        (f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height));
    let p = |u: f32, v: f32| point(px(x + 14. + u * (w - 22.)), px(y + h - 12. - v * (h - 20.)));
    let mut axes = PathBuilder::stroke(px(1.));
    axes.add_polygon(&[p(0., 1.), p(0., 0.), p(1., 0.)], false);
    if let Ok(a) = axes.build() {
        window.paint_path(a, hex(0xFFFFFF, 0.14));
    }
    let mut curve = PathBuilder::stroke(px(2.));
    let pts: Vec<_> = (0..=40)
        .map(|i| {
            let u = i as f32 / 40.;
            p(u, (u.powf(1.4 - offset * 0.6)).clamp(0., 1.))
        })
        .collect();
    curve.add_polygon(&pts, false);
    if let Ok(c) = curve.build() {
        window.paint_path(c, accent);
    }
    let mut damper = PathBuilder::stroke(px(1.)).dash_array(&[px(3.), px(4.)]);
    damper.add_polygon(&[p(threshold, 0.), p(threshold, 1.)], false);
    if let Ok(d) = damper.build() {
        window.paint_path(d, hex(MUTED, 1.));
    }
}

/// The window's background: warm gray, a touch lighter at the top.
fn backdrop(b: Bounds<Pixels>, window: &mut Window) {
    window.paint_quad(fill(
        b,
        linear_gradient(180., linear_color_stop(hex(0x282523, 1.), 0.), linear_color_stop(hex(GROUND, 1.), 1.)),
    ));
}

impl Render for Omni {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.layout.borrow_mut().clear();
        self.make_add_input(window, cx);
        let moving = self.advance();
        let viewport = window.viewport_size();
        let (w, h) = (f32::from(viewport.width), f32::from(viewport.height));
        (self.width, self.height) = (w, h);
        self.graph.set_region(Rect { x: 0., y: TITLE_BAR, width: w, height: h - TITLE_BAR });
        self.sync_nodes();
        self.graph.wires = self.wires();
        let open_node = self.graph.open_node();
        // The model menu is the open Microphones'.
        if matches!(self.popover, Popover::MicModels(_)) && open_node != Some(MICS_NODE) {
            self.popover = Popover::None;
        }

        // The two views of the instrument, each drawn in its own node.
        let play = self.graph.space(INSTRUMENT_NODE);
        let z = play.scale;
        self.play_viewport = if play.shows_open() {
            [play.x + 12., play.y + 104., play.width - 24., (play.height - 104. - OPEN_DECK - 66.).max(60.)]
        } else {
            [
                play.x + 8. * z,
                play.y + 6. * z,
                (play.width - 16. * z).max(40.),
                (play.height - (KNOB_ROW + 8.) * z).max(30.),
            ]
        };
        if matches!(open_node, None | Some(INSTRUMENT_NODE)) || self.graph.is_moving() {
            let view = self.views.iter().find(|v| v.angle == self.angle).unwrap_or(&self.views[0]);
            let mut shot = self.shoot_stage(view, self.camera.as_ref(), self.play_viewport, false);
            self.play_prims = Rc::new(std::mem::take(&mut shot.prims));
            self.shot = Some(shot);
        }
        if matches!(open_node, None | Some(MICS_NODE)) || self.graph.is_moving() {
            let space = self.graph.space(MICS_NODE);
            let z = space.scale;
            let mic_viewport = if space.shows_open() {
                [
                    space.x + 8.,
                    space.y + 8.,
                    (space.width - INSPECTOR - 28.).max(40.),
                    (space.height - OPEN_TECH - 28.).max(60.),
                ]
            } else {
                [
                    space.x + 6. * z,
                    space.y + 6. * z,
                    (space.width - 12. * z).max(40.),
                    (space.height - (KNOB_ROW + MIC_MIX + 8.) * z).max(30.),
                ]
            };
            let mut shot = self.shoot_stage(&self.views[2], self.mic_camera.as_ref(), mic_viewport, true);
            self.mic_prims = Rc::new(std::mem::take(&mut shot.prims));
            self.mic_shot = Some(shot);
        }

        if moving
            || matches!(self.pointer, Pointer::Drag(_))
            || self.notice.as_ref().is_some_and(|(_, at)| at.elapsed().as_secs_f32() < 4.)
        {
            window.request_animation_frame();
        }
        // Drags and releases are taken from the window, so a knob keeps turning over any element.
        let me = cx.entity();
        let listeners = canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let m = me.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble {
                        m.update(cx, |this, cx| this.mouse_move(e, window, cx));
                    }
                });
                let m = me.clone();
                window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
                        m.update(cx, |this, cx| this.mouse_up(e, window, cx));
                    }
                });
            },
        )
        .absolute()
        .size_full();

        let clock = self.clock;
        let graph = self.graph.view(clock, |index, space, cx| self.body(index, space, cx), cx);
        div()
            .id("window")
            .size_full()
            .relative()
            .overflow_hidden()
            .text_color(hex(TEXT, 1.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            .child(canvas(|_, _, _| (), |b, _, window, _| backdrop(b, window)).absolute().size_full())
            .child(listeners)
            .child(graph)
            .child(self.top_bar(cx))
            .children(self.placing_view())
            .child(self.add_menu_popover(cx))
            .child(self.help_popover(cx))
            .child(self.library(cx))
            .child(self.model_menu(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{caps, chord_name};

    #[test]
    fn chords() {
        assert_eq!(chord_name(&[57, 60, 64]).as_deref(), Some("Am"));
        assert_eq!(chord_name(&[53, 57, 60, 64]).as_deref(), Some("Fmaj7"));
        assert_eq!(chord_name(&[52, 57, 60]).as_deref(), Some("Am/E"));
        assert_eq!(chord_name(&[60, 62]), None);
    }

    #[test]
    fn caps_spacing() {
        assert_eq!(caps("ab"), "A\u{2009}B");
    }
}
