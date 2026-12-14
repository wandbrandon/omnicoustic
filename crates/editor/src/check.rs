//! The self-check: drives the real window offscreen through GPUI's own input
//! events and reports what does not work.
//!
//! - **Engine:** it must come up playing within 20 s.
//! - **Every control:** each clickable element in the graph and in every
//!   node opened is clicked and must change something; each knob and slider is
//!   dragged and must move its value.
//! - **Microphones:** a mic dragged across the floor moves, up and down with
//!   Option held, its aim handle turns it, and each of these and the mixer's
//!   controls change the rendered sound.
//! - **Playing:** keys typed and clicked play notes, pedals and panic work,
//!   scrolling zooms about the pointer.
//! - **MIDI:** a virtual device connects by itself, plays and pedals, switches
//!   off from the open MIDI node, and leaves the list when it goes.
//! - **Add menu:** right-clicking the canvas opens it, typing narrows it, a
//!   result found that way adds its node.
//! - **Presets:** the library switches instrument and preset by clicks and
//!   stays open; a saved preset comes back; every factory preset of every
//!   instrument loads in the window, keeps the layout rules and sounds.
//! - **Animation:** every node moves while a chord sounds, for every effect
//!   type, a bypassed effect doesn't, and nothing moves at rest.
//! - **Sound of every instrument:** offline, every key sounds, the phrase is
//!   finite and not silent, and each knob changes the sound, from the preset as
//!   it comes or with what the knob depends on switched on.
//! - **Audio device:** no step of the run costs an underrun, including a chord
//!   held in the window and chords on a heavy instrument with every core busy;
//!   the report gives what each step cost.
//! - **Layout:** at three window sizes, for every instrument, every node
//!   opened, tab and mic technique: no two elements overlap, nothing leaves
//!   the window, what is played and the mics' marks stay clear of the controls
//!   and the hint, the instrument doesn't show through the deck, and the Keys
//!   view fills the window with the keys. Clicking each instrument plays it.
//!
//! How much of this a run does is its [`Depth`]: `Smoke` is the gate for a
//! change that should not touch the window's behaviour (a dependency update,
//! a refactor) and takes about a minute; `Quick` and `Full` do all of it,
//! on eleven instruments or on every one. The app plays a check muted.
//!
//! It writes `report.md` and a picture gallery (`index.html`) to the output
//! folder and exits with status 1 when anything failed.
use crate::console::control_tag;
use crate::graph::PinId;
use crate::mics::Technique;
use crate::stage::{self, Angle};
use crate::window::{
    BOUNCE_NODE, FX_NODE, Form, INSTRUMENT_NODE, MICS_NODE, MIDI_NODE, NOTE_EFFECTS_NODE, OUTPUT_NODE, Omni, OrganTab,
    Popover, Presence, REVERB_NODE, Section, Tab,
};
use gpui_kit::*;
use omnicoustic::parameters::Kind;
use omnicoustic::{Control, ControlId, ControlKind};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// How much a run checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    /// The window opens, the engine plays, keys, pedals, MIDI and the add
    /// menu work, the organ's console and the violin's sections work, and
    /// three instruments keep the layout rules at one size. Nothing that
    /// times the audio device or sweeps the library.
    Smoke,
    /// Every step, on one instrument of each shape at two sizes.
    Quick,
    /// Every step, on every instrument at three sizes.
    Full,
}

/// The instruments `Depth::Smoke` lays out: a piano, the organ and the violin.
const SMOKE: [&str; 3] = ["steinwayny", "church-organ", "violin"];

const SIZES: [(f32, f32); 3] = [(1440., 1040.), (1200., 820.), (1920., 1200.)];
/// The instruments `--quick` sweeps: one of each kind of shape.
const QUICK: [&str; 11] =
    ["steinwayny", "su118", "ruckers", "harp", "alhambra", "v2", "hang", "mkii", "toypiano", "church-organ", "violin"];
/// How long a chord is held to see what it costs the audio device.
const HELD: Duration = Duration::from_secs(8);
/// How long chords play on a busy machine, how often they are struck again, and what they are.
const BUSY: Duration = Duration::from_secs(20);
const RESTRIKE: Duration = Duration::from_secs(2);
const BUSY_CHORD: [u8; 8] = [48, 55, 60, 64, 67, 72, 76, 79];
/// A key sounds if it comes within this of the instrument's loudest, as `scripts/port/keyrange.py` has it.
const KEY_RANGE_DB: f64 = 60.;
/// What knobs depend on, switched on to test them: a switch to 1, anything else to this part of its range.
const ENGAGED: [(&str, f32); 12] = [
    ("bounce_switch", 1.),
    ("nfx_vibrato", 0.5),
    ("nfx_tremolo_depth", 0.5),
    ("action_noises_switch", 1.),
    ("limiter_switch", 1.),
    ("reverb_switch", 1.),
    ("reverb_mix", 0.8),
    ("condition", 0.5),
    ("vibrato_depth", 0.5),
    ("tone_switch", 1.),
    ("tone_mid", 0.8),
    ("timbre_switch", 1.),
];

#[derive(Default)]
struct Report {
    failures: Vec<(String, String)>,
    inert: Vec<String>,
    /// For each knob that changed nothing, its label and the instruments.
    silent_knobs: std::collections::BTreeMap<(String, String), Vec<String>>,
    /// Instruments sounded, and knob tests run.
    instruments: usize,
    knob_tests: usize,
    keys: usize,
    presets: usize,
    /// The slowest instrument's phrase, in times real time, under the load of the test.
    slowest: Option<(String, f64)>,
    /// Each step of the run: its name, seconds, the underruns it cost and its slowest block in ms.
    steps: Vec<(String, f32, u32, f32)>,
    notes: Vec<String>,
    gallery: Vec<(String, String, Vec<String>)>,
}

impl Report {
    fn fail(&mut self, area: &str, what: String) {
        eprintln!("FAIL [{area}] {what}");
        self.failures.push((area.into(), what));
    }
}

struct Driver<'a> {
    cx: &'a mut AsyncApp,
    window: AnyWindowHandle,
    view: Entity<Omni>,
    out: PathBuf,
}

impl Driver<'_> {
    /// Draws `n` frames (an offscreen window gets none from the display).
    async fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.cx.background_executor().timer(Duration::from_millis(16)).await;
            let _ = self.cx.update_window(self.window, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }
    }

    fn read<R>(&mut self, f: impl FnOnce(&Omni) -> R) -> R {
        let view = self.view.clone();
        self.cx.update(|cx| f(view.read(cx)))
    }

    fn update<R>(&mut self, f: impl FnOnce(&mut Omni) -> R) -> R {
        let view = self.view.clone();
        self.cx.update(|cx| {
            view.update(cx, |v, cx| {
                let r = f(v);
                cx.notify();
                r
            })
        })
    }

    fn rect(&mut self, name: &str) -> Option<Bounds<Pixels>> {
        self.read(|v| v.layout.borrow().iter().find(|(n, _)| n == name).map(|x| x.1))
    }

    fn names(&mut self) -> Vec<String> {
        self.read(|v| v.layout.borrow().iter().map(|(n, _)| n.to_string()).collect())
    }

    fn send(&mut self, e: PlatformInput) {
        let _ = self.cx.update_window(self.window, |_, window, cx| {
            window.dispatch_event(e, cx);
        });
    }

    async fn click_at(&mut self, p: Point<Pixels>, clicks: usize) {
        let m = Modifiers::default();
        self.send(PlatformInput::MouseMove(MouseMoveEvent { position: p, pressed_button: None, modifiers: m }));
        self.send(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: p,
            modifiers: m,
            click_count: clicks,
            first_mouse: false,
        }));
        self.send(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: p,
            modifiers: m,
            click_count: clicks,
        }));
        self.frames(3).await;
    }

    /// Clicks the middle of a tagged element; false when it is not on screen.
    async fn click(&mut self, name: &str) -> bool {
        let Some(b) = self.rect(name) else { return false };
        self.click_at(b.center(), 1).await;
        true
    }

    /// A turn of the wheel over `at`, `dy` points (down is negative).
    async fn wheel(&mut self, at: Point<Pixels>, dy: f32) {
        self.send(PlatformInput::Scroll(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            source: ScrollSource::Pointer,
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
        }));
        self.frames(3).await;
    }

    /// Where a wheel turns the library's instruments (or its presets): over the list, below its heading.
    fn over_library(&mut self, presets: bool) -> Option<Point<Pixels>> {
        let lib = self.rect("library")?;
        Some(point(if presets { lib.right() - px(120.) } else { lib.left() + px(120.) }, lib.top() + px(200.)))
    }

    /// Whether `name` shows whole inside the library's panel.
    fn shows(&mut self, name: &str) -> bool {
        let lib = self.rect("library");
        self.rect(name)
            .zip(lib)
            .is_some_and(|(b, lib)| b.top() >= lib.top() + px(16.) && b.bottom() <= lib.bottom() - px(16.))
    }

    /// Scrolls the library's instruments (or presets) as a hand would until `name` shows in them, and says whether it does.
    async fn reveal(&mut self, name: &str, presets: bool) -> bool {
        let Some(over) = self.over_library(presets) else { return false };
        if self.shows(name) {
            return true;
        }
        for _ in 0..12 {
            self.wheel(over, 600.).await;
        }
        for _ in 0..40 {
            if self.shows(name) {
                return true;
            }
            self.wheel(over, -120.).await;
        }
        self.shows(name)
    }

    async fn drag(&mut self, name: &str, dx: f32, dy: f32) -> bool {
        let Some(b) = self.rect(name) else { return false };
        let (m, p) = (Modifiers::default(), b.center());
        self.send(PlatformInput::MouseMove(MouseMoveEvent { position: p, pressed_button: None, modifiers: m }));
        self.send(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: p,
            modifiers: m,
            click_count: 1,
            first_mouse: false,
        }));
        for i in 1..=8 {
            let q = point(p.x + px(dx * i as f32 / 8.), p.y + px(dy * i as f32 / 8.));
            self.send(PlatformInput::MouseMove(MouseMoveEvent {
                position: q,
                pressed_button: Some(MouseButton::Left),
                modifiers: m,
            }));
        }
        let end = point(p.x + px(dx), p.y + px(dy));
        self.send(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: end,
            modifiers: m,
            click_count: 1,
        }));
        self.frames(3).await;
        true
    }

    async fn key(&mut self, key: &str, down: bool) {
        let keystroke = Keystroke::parse_with_os(key, OperatingSystem::Mac).expect("key name");
        self.send(if down {
            PlatformInput::KeyDown(KeyDownEvent { keystroke, is_held: false, prefer_character_input: false })
        } else {
            PlatformInput::KeyUp(KeyUpEvent { keystroke })
        });
        self.frames(2).await;
    }

    /// Types text, as the system would deliver it: each key goes to what has the
    /// keyboard, and what that does not take goes to the text field, if one has it.
    async fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            let mut keystroke = Keystroke::parse_with_os(&c.to_string(), OperatingSystem::Mac).expect("key name");
            keystroke.key_char = Some(c.to_string());
            let _ = self.cx.update_window(self.window, |_, window, cx| window.dispatch_keystroke(keystroke, cx));
        }
        self.frames(2).await;
    }

    fn focus(&mut self) {
        let focus = self.read(|v| v.focus.clone());
        let _ = self.cx.update_window(self.window, |_, window, cx| focus.focus(window, cx));
    }

    /// How many times the device has reported trouble so far.
    fn underruns(&mut self) -> u32 {
        self.read(|v| v.sound.output().activity().stream_errors())
    }

    /// The slowest block since this was last asked, in ms.
    fn slowest_block(&mut self) -> f32 {
        self.read(|v| v.sound.output().activity().take_slowest_block() * 1e3)
    }

    /// The window as it stands, and its pixels per point.
    fn image(&mut self) -> Option<(image::RgbaImage, f32)> {
        let img = self.cx.update_window(self.window, |_, window, _| window.render_to_image()).ok()?.ok()?;
        let width = self.cx.update_window(self.window, |_, window, _| f32::from(window.viewport_size().width)).ok()?;
        let k = img.width() as f32 / width;
        Some((img, k))
    }

    async fn resize(&mut self, w: f32, h: f32) {
        let _ = self.cx.update_window(self.window, |_, window, _| window.resize(size(px(w), px(h))));
        self.frames(4).await;
    }

    /// Waits until the engine has prepared the current instrument (or failed).
    async fn settle_engine(&mut self) -> Option<f32> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            self.frames(3).await;
            if self.read(|v| v.ready() && !matches!(v.sound.status, crate::sound::Status::Preparing(_))) {
                return Some(start.elapsed().as_secs_f32());
            }
        }
        None
    }

    /// Saves the current frame, scaled to 900 px wide, with `marks` outlined in red.
    fn picture(&mut self, file: &str, marks: &[[f32; 4]]) -> Option<String> {
        let img = match self.cx.update_window(self.window, |_, window, _| window.render_to_image()) {
            Ok(Ok(img)) => img,
            Ok(Err(e)) => {
                eprintln!("picture {file}: {e}");
                return None;
            }
            Err(e) => {
                eprintln!("picture {file}: {e}");
                return None;
            }
        };
        let scale = 900. / img.width() as f32;
        let mut small = image::imageops::resize(
            &img,
            900,
            (img.height() as f32 * scale) as u32,
            image::imageops::FilterType::Triangle,
        );
        // Window points to picture pixels.
        let width =
            self.cx.update_window(self.window, |_, window, _| f32::from(window.viewport_size().width)).unwrap_or(1440.);
        let k = 900. / width;
        for m in marks {
            let (x0, y0, x1, y1) =
                ((m[0] * k) as i64, (m[1] * k) as i64, ((m[0] + m[2]) * k) as i64, ((m[1] + m[3]) * k) as i64);
            for t in 0..2 {
                for x in x0..=x1 {
                    for y in [y0 + t, y1 - t] {
                        put(&mut small, x, y);
                    }
                }
                for y in y0..=y1 {
                    for x in [x0 + t, x1 - t] {
                        put(&mut small, x, y);
                    }
                }
            }
        }
        if let Err(e) = small.save(self.out.join(file)) {
            eprintln!("picture {file}: {e}");
            return None;
        }
        Some(file.to_string())
    }
}

fn put(img: &mut image::RgbaImage, x: i64, y: i64) {
    if x >= 0 && y >= 0 && (x as u32) < img.width() && (y as u32) < img.height() {
        img.put_pixel(x as u32, y as u32, image::Rgba([255, 64, 64, 255]));
    }
}

/// Everything a click can change, as one comparable string.
fn fingerprint(v: &Omni) -> String {
    let params: Vec<String> =
        v.sound.patch().map(|p| p.parameters().iter().map(|x| format!("{}", x.value)).collect()).unwrap_or_default();
    let mics = v.sound.preset().map(|p| format!("{:?}", p.microphones)).unwrap_or_default();
    let rack = v.sound.preset().map(rack).unwrap_or_default();
    format!(
        "{} {:?} {:?} {:?} {:?} {:?} rec{} demo{} mic{} {:?} oct{} {:?} {:?} {:?} {} {mics} {rack} {:?}",
        v.sel,
        v.angle,
        v.section(),
        v.shown.technique,
        v.ped,
        v.popover,
        v.recording,
        v.demo.playing(),
        v.shown.mic_sel,
        v.registers,
        v.octave,
        v.graph.open_node(),
        v.graph.viewport,
        v.notice.as_ref().map(|n| &n.0),
        params.join(","),
        v.chain()
    )
}

/// The effects in a preset's rack and their values, as one comparable string.
fn rack(p: &omnicoustic::Preset) -> String {
    (0..omnicoustic::EFFECT_SLOTS)
        .map(|slot| match p.effect(slot) {
            Some(effect) => format!(
                "{} {} {:?};",
                effect.name,
                p.effect_on(slot),
                effect.controls.iter().map(|c| p.effect_value(slot, c).map(|v| v.value)).collect::<Vec<_>>()
            ),
            None => "-;".to_string(),
        })
        .collect()
}

/// Puts the window back to its starting state (and the preset to `preset`).
fn reset(v: &mut Omni, preset: Option<&omnicoustic::Preset>) {
    v.stop_demo();
    let _ = v.demo.stop();
    v.panic_notes();
    v.show_section(v.first_section());
    v.angle = Angle::Keys;
    v.graph.show_open(None);
    v.graph.fit();
    v.mic_orbit = crate::stage::Orbit::default();
    v.zoom = 1.;
    v.pan = 0.;
    v.popover = Popover::None;
    v.reset_preset_view();
    v.graph.selected = None;
    v.notice = None;
    v.recording = false;
    v.registers = vec![true, true, false];
    v.octave = 0;
    if let Some(p) = preset {
        let state = |x: &omnicoustic::Preset| {
            (x.parameters().iter().map(|q| q.value).collect::<Vec<_>>(), x.microphones.clone(), rack(x))
        };
        if v.sound.preset().map(state) != Some(state(p)) {
            v.sound.restore(p.clone());
        }
    }
}

/// Whether a and b (x, y, w, h) overlap by more than a sliver.
fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
    let w = (a[0] + a[2]).min(b[0] + b[2]) - a[0].max(b[0]);
    let h = (a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1]);
    w > 1.5 && h > 1.5
}

fn contains(a: [f32; 4], b: [f32; 4]) -> bool {
    b[0] >= a[0] - 1. && b[1] >= a[1] - 1. && b[0] + b[2] <= a[0] + a[2] + 1. && b[1] + b[3] <= a[1] + a[3] + 1.
}

fn rect(b: &Bounds<Pixels>) -> [f32; 4] {
    [f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height)]
}

/// Whether a polygon or polyline touches the rectangle.
fn touches(pts: &[[f32; 2]], r: [f32; 4]) -> bool {
    let inside = |p: [f32; 2]| p[0] >= r[0] && p[0] <= r[0] + r[2] && p[1] >= r[1] && p[1] <= r[1] + r[3];
    if pts.iter().any(|p| inside(*p)) {
        return true;
    }
    let edges = [
        [[r[0], r[1]], [r[0] + r[2], r[1]]],
        [[r[0] + r[2], r[1]], [r[0] + r[2], r[1] + r[3]]],
        [[r[0] + r[2], r[1] + r[3]], [r[0], r[1] + r[3]]],
        [[r[0], r[1] + r[3]], [r[0], r[1]]],
    ];
    let cross = |a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]| {
        let o = |p: [f32; 2], q: [f32; 2], s: [f32; 2]| (q[0] - p[0]) * (s[1] - p[1]) - (q[1] - p[1]) * (s[0] - p[0]);
        o(a, b, c) * o(a, b, d) < 0. && o(c, d, a) * o(c, d, b) < 0.
    };
    pts.windows(2).any(|w| edges.iter().any(|e| cross(w[0], w[1], e[0], e[1])))
}

/// Popovers float over the graph: they may cover its nodes, never the top bar.
fn popover(name: &str) -> bool {
    ["library", "lib:", "micmenu", "menu:", "helppop", "addmenu", "add:"].iter().any(|p| name.starts_with(p))
}

fn in_graph(name: &str) -> bool {
    !["icon:", "capsule:", "status"].iter().any(|p| name.starts_with(p))
}

/// Layout rules for the current frame; returns failures with the boxes involved.
fn layout_failures(d: &mut Driver<'_>) -> Vec<(String, Vec<[f32; 4]>)> {
    let mics = d.read(|v| v.graph.open_node() == Some(MICS_NODE));
    let (entries, mut extent, overlays, mut outline, w, h) = d.read(|v| {
        let e: Vec<(String, [f32; 4])> = v.layout.borrow().iter().map(|(n, b)| (n.to_string(), rect(b))).collect();
        let s = if mics { v.mic_shot.as_ref() } else { v.shot.as_ref() };
        (
            e,
            s.map(|s| s.extent).unwrap_or([0.; 4]),
            s.map(|s| s.overlays.clone()).unwrap_or_default(),
            s.map(|s| s.outline.clone()).unwrap_or_default(),
            0.,
            0.,
        )
    });
    // The playing angles are close up: only what is played has to stay clear of
    // the controls, the rest of the instrument runs under them.
    if !mics {
        outline = d.read(|v| {
            v.shot.as_ref().map_or_else(Vec::new, |s| {
                s.hits
                    .iter()
                    .map(|h| match h {
                        stage::Hit::Face(p, _) | stage::Hit::String(p, _) => p.clone(),
                    })
                    .collect()
            })
        });
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        for p in outline.iter().flatten() {
            lo = [lo[0].min(p[0]), lo[1].min(p[1])];
            hi = [hi[0].max(p[0]), hi[1].max(p[1])];
        }
        extent = [lo[0], lo[1], hi[0] - lo[0], hi[1] - lo[1]];
    }
    let (w, h): (f32, f32) = if w > 0. {
        (w, h)
    } else {
        let size =
            d.cx.update_window(d.window, |_, window, _| window.viewport_size()).unwrap_or(size(px(1440.), px(1040.)));
        (f32::from(size.width), f32::from(size.height))
    };
    let mut out = Vec::new();
    let library = entries.iter().find(|(n, _)| n == "library").map(|x| x.1);
    for (n, r) in &entries {
        if n.starts_with("lib:") {
            continue;
        }
        if r[0] < -1. || r[1] < -1. || r[0] + r[2] > w + 1. || r[1] + r[3] > h + 1. {
            out.push((format!("{n} leaves the {w}×{h} window"), vec![*r]));
        }
    }
    // Library entries scroll inside the library: only the part showing counts.
    let entries: Vec<(String, [f32; 4])> = entries
        .into_iter()
        .filter_map(|(n, r)| {
            if !n.starts_with("lib:") {
                return Some((n, r));
            }
            let l = library?;
            let (x0, y0, x1, y1) =
                (r[0].max(l[0]), r[1].max(l[1]), (r[0] + r[2]).min(l[0] + l[2]), (r[1] + r[3]).min(l[1] + l[3]));
            (x1 - x0 > 1. && y1 - y0 > 1.).then_some((n, [x0, y0, x1 - x0, y1 - y0]))
        })
        .collect();
    for i in 0..entries.len() {
        for j in i + 1..entries.len() {
            let ((a, ra), (b, rb)) = (&entries[i], &entries[j]);
            if a == b || contains(*ra, *rb) || contains(*rb, *ra) || !overlaps(*ra, *rb) {
                continue;
            }
            if (popover(a) && in_graph(b)) || (popover(b) && in_graph(a)) {
                continue;
            }
            out.push((format!("{a} overlaps {b}"), vec![*ra, *rb]));
        }
    }
    // The instrument and what is drawn over it stay clear of the controls (popovers may cover them).
    // With another node open, the instrument isn't on screen.
    if !d.read(|v| matches!(v.graph.open_node(), None | Some(INSTRUMENT_NODE) | Some(MICS_NODE))) {
        extent = [0.; 4];
    }
    let solid: Vec<&(String, [f32; 4])> =
        entries.iter().filter(|(n, _)| !popover(n) && !n.starts_with("playing:hint")).collect();
    if extent[2] > 0. {
        let mut hit: Vec<&str> = Vec::new();
        for (n, r) in &solid {
            if overlaps(extent, *r) && outline.iter().any(|p| touches(p, *r)) {
                hit.push(n);
            }
        }
        if !hit.is_empty() {
            out.push((format!("the instrument runs under {}", hit.join(", ")), vec![extent]));
        }
    }
    // What is drawn over the instrument keeps clear of the hint as well.
    let controls_and_hint: Vec<&(String, [f32; 4])> = entries.iter().filter(|(n, _)| !popover(n)).collect();
    for (o, ro) in overlays.iter().filter(|_| extent[2] > 0.) {
        for (n, r) in &controls_and_hint {
            if overlaps(*ro, *r) {
                out.push((format!("{o} overlaps {n}"), vec![*ro, *r]));
            }
        }
    }
    for i in 0..overlays.len() {
        for j in i + 1..overlays.len() {
            // A mic's own label may touch its capsule, and presets do place pairs of mics almost together.
            let own = overlays[i].0.rsplit(':').next() == overlays[j].0.rsplit(':').next()
                && overlays[i].0.starts_with("3d:mic")
                && overlays[j].0.starts_with("3d:mic");
            let capsules = overlays[i].0.starts_with("3d:mic:") && overlays[j].0.starts_with("3d:mic:");
            // An aim handle goes where the mic points, over whatever is there.
            let aim = overlays[i].0.starts_with("3d:aim") || overlays[j].0.starts_with("3d:aim");
            if overlaps(overlays[i].1, overlays[j].1) && !own && !capsules && !aim {
                out.push((format!("{} overlaps {}", overlays[i].0, overlays[j].0), vec![overlays[i].1, overlays[j].1]));
            }
        }
    }
    // The Keys view fills the Instrument with the keys.
    let (keyed, room) = d.read(|v| {
        (
            !mics
                && v.angle == Angle::Keys
                && v.model.faces.iter().any(|f| matches!(f.tag, Some(crate::model::Tag::Key(_)))),
            v.play_viewport[2],
        )
    });
    if keyed && extent[2] > 0. && extent[2] < 0.8 * room {
        out.push((format!("the keys span only {:.0} of {room:.0} px", extent[2]), vec![extent]));
    }
    out
}

/// What a change is heard on: notes across the range, loud and soft, under both
/// pedals, and a key pressed again softly under the sustain pedal.
fn phrase() -> omnicoustic::Score {
    let mut score = omnicoustic::Score::new(120.).tail(1.);
    for (beat, note, vel) in [
        (0., "C2", 90),
        (0.5, "C4", 90),
        (0.5, "E4", 90),
        (0.5, "G4", 90),
        (1., "C6", 90),
        (1.4, "C4", 20),
        (2., "A3", 90),
        (2.5, "E3", 30),
        (2.5, "C5", 30),
    ] {
        score = score.note(beat, 0.75, note, vel).expect("note names");
    }
    score.pedal(0.4, 1.8).soft_at(0.9, 1.2)
}

/// How far `b` is from `a`, relative to `a`.
fn change(a: &omnicoustic::Audio, b: &omnicoustic::Audio) -> f64 {
    let (mut d, mut e) = (0f64, 0f64);
    for (x, y) in a.left.iter().zip(&b.left).chain(a.right.iter().zip(&b.right)) {
        d += ((x - y) as f64).powi(2);
        e += (*x as f64).powi(2);
    }
    (d / e.max(1e-30)).sqrt()
}

fn energy(a: &omnicoustic::Audio) -> f64 {
    a.left.iter().chain(&a.right).map(|x| (*x as f64).powi(2)).sum::<f64>() / a.left.len().max(1) as f64
}

/// Renders presets offline on a thread of its own, to tell whether a change is audible.
struct Ears {
    ask: mpsc::Sender<(String, omnicoustic::Preset, omnicoustic::Preset)>,
    answer: mpsc::Receiver<Result<f64, String>>,
}

impl Ears {
    fn start() -> Self {
        let (ask, rx) = mpsc::channel::<(String, omnicoustic::Preset, omnicoustic::Preset)>();
        let (tx, answer) = mpsc::channel();
        std::thread::spawn(move || {
            let library = match omnicoustic::library::Library::open_default() {
                Ok(l) => l,
                Err(e) => {
                    for _ in rx {
                        let _ = tx.send(Err(e.to_string()));
                    }
                    return;
                }
            };
            let score = phrase();
            let mut loaded: Option<omnicoustic::Instrument> = None;
            for (id, a, b) in rx {
                if loaded.as_ref().is_none_or(|inst| inst.name() != id) {
                    loaded = library.instrument(&id).ok();
                }
                let result = loaded.as_ref().ok_or_else(|| format!("{id} not in the library")).and_then(|inst| {
                    let ra = inst.player(&a, 48_000).map_err(|e| e.to_string())?.render(&score);
                    let rb = inst.player(&b, 48_000).map_err(|e| e.to_string())?.render(&score);
                    Ok(change(&ra, &rb))
                });
                let _ = tx.send(result);
            }
        });
        Ears { ask, answer }
    }

    async fn difference(
        &self,
        d: &mut Driver<'_>,
        id: &str,
        a: omnicoustic::Preset,
        b: omnicoustic::Preset,
    ) -> Result<f64, String> {
        let _ = self.ask.send((id.into(), a, b));
        loop {
            if let Ok(r) = self.answer.try_recv() {
                return r;
            }
            d.cx.background_executor().timer(Duration::from_millis(50)).await;
        }
    }
}

pub fn schedule(window: AnyWindowHandle, view: Entity<Omni>, out: PathBuf, depth: Depth, cx: &mut App) {
    cx.spawn(async move |cx| {
        let _ = std::fs::create_dir_all(&out);
        let mut d = Driver { cx, window, view, out: out.clone() };
        let mut r = Report::default();
        let start = Instant::now();
        run(&mut d, &mut r, depth).await;
        r.notes.push(format!("{depth:?} check in {:.0} s.", start.elapsed().as_secs_f32()));
        let failed = !r.failures.is_empty();
        write(&out, &r);
        println!(
            "check: {} failures, {} settings and {} knobs changed nothing somewhere -> {}",
            r.failures.len(),
            r.inert.len(),
            r.silent_knobs.len(),
            out.join("report.md").display()
        );
        std::process::exit(if failed { 1 } else { 0 });
    })
    .detach();
}

/// Runs a step of the check, and notes how long it took and what it cost the audio device.
macro_rules! step {
    ($d:ident, $r:ident, $name:expr, $work:expr) => {{
        let (before, start) = ($d.underruns(), Instant::now());
        $d.slowest_block();
        $work.await;
        let (cost, slowest) = ($d.underruns().saturating_sub(before), $d.slowest_block());
        $r.steps.push(($name.to_string(), start.elapsed().as_secs_f32(), cost, slowest));
        if cost > 0 {
            $r.fail("audio", format!("{} cost {cost} underruns, the slowest block {slowest:.1} ms", $name));
        }
    }};
}

/// Nodes the hand has moved off the chain's line: nothing but the graph test may do that.
fn nodes_off_line(v: &Omni) -> Vec<String> {
    let line = 160.;
    v.graph
        .nodes
        .iter()
        .filter(|n| n.present && (n.at.y + n.height / 2. - line).abs() > 0.5)
        .map(|n| n.title.to_string())
        .collect()
}

async fn run(d: &mut Driver<'_>, r: &mut Report, depth: Depth) {
    let quick = depth != Depth::Full;
    d.resize(SIZES[0].0, SIZES[0].1).await;
    match d.settle_engine().await {
        Some(t) if d.read(|v| matches!(v.sound.status, crate::sound::Status::Playing { .. })) => {
            r.notes.push(format!("Engine playing after {t:.1} s."));
        }
        _ => {
            let s = d.read(|v| format!("{:?}", v.sound.status));
            r.fail("engine", format!("the engine is not playing after 20 s: {s}"));
        }
    }
    if depth == Depth::Smoke {
        step!(d, r, "Knob changes, silent", settings_changes(d, false));
        step!(d, r, "Add menu by right-click and search", add_menu_gestures(d, r));
        step!(d, r, "Playing", playing(d, r));
        #[cfg(unix)]
        step!(d, r, "MIDI", midi(d, r));
        step!(d, r, "An organ's console", organ_console(d, r));
        step!(d, r, "A violin's sections", violin_sections(d, r));
        step!(d, r, "Three instruments at one size", sweep(d, r, depth));
        return;
    }
    // Held first: nothing else is rendering, so what it costs is the window's and the engine's own.
    step!(d, r, "Chord held in the graph", held_chord(d, None));
    step!(d, r, "Chord held in the open Instrument", held_chord(d, Some(INSTRUMENT_NODE)));
    step!(d, r, "Chords with every core busy", chords_on_a_busy_machine(d));
    step!(d, r, "Knob changes, silent", settings_changes(d, false));
    step!(d, r, "Knob changes under a chord", settings_changes(d, true));
    step!(d, r, "Switching every instrument, silent", switching(d, r, false));
    step!(d, r, "Switching every instrument under a chord", switching(d, r, true));
    step!(d, r, "Every control", controls(d, r));
    step!(d, r, "Add menu by right-click and search", add_menu_gestures(d, r));
    step!(d, r, "Playing", playing(d, r));
    #[cfg(unix)]
    step!(d, r, "MIDI", midi(d, r));
    step!(d, r, "Animation", animation(d, r));
    step!(d, r, "An organ's console", organ_console(d, r));
    step!(d, r, "A violin's sections", violin_sections(d, r));
    step!(d, r, "Sound of every instrument", sound_everywhere(d, r, quick));
    step!(d, r, "Every preset in the window", presets(d, r, quick));
    step!(d, r, "Every instrument at every size", sweep(d, r, depth));
}

const CHORD: [u8; 6] = [48, 55, 60, 64, 67, 72];

/// A knob turned the way a hand does it, each change taking over from the last.
async fn settings_changes(d: &mut Driver<'_>, sounding: bool) {
    d.update(|v| {
        reset(v, None);
        if sounding {
            for k in &CHORD {
                v.note_on(*k, 0.75);
            }
        }
    });
    d.frames(10).await;
    let start = d.read(|v| v.param("reverb_mix").map_or(0., |p| p.value));
    for i in 0..30 {
        d.update(|v| {
            v.edit("reverb_mix", start + if i % 2 == 0 { 1. } else { 0. });
            v.commit();
        });
        d.frames(12).await;
    }
    d.update(|v| {
        v.edit("reverb_mix", start);
        v.commit();
        reset(v, None);
    });
    d.frames(30).await;
}

/// Every instrument one after another, each given time to take over; the
/// report names the slowest block any of them caused.
async fn switching(d: &mut Driver<'_>, r: &mut Report, sounding: bool) {
    let count = d.read(|v| v.catalog.entries().len());
    let mut slowest = (String::new(), 0f32);
    for index in (0..count).chain([0]) {
        d.slowest_block();
        d.update(|v| {
            reset(v, None);
            v.pick(index);
        });
        d.settle_engine().await;
        if sounding {
            d.update(|v| CHORD.iter().for_each(|k| v.note_on(*k, 0.75)));
        }
        d.frames(10).await;
        let block = d.slowest_block();
        if block > slowest.1 {
            slowest = (d.read(|v| v.catalog.entries()[index].id.clone()), block);
        }
    }
    r.notes.push(format!(
        "Switching instruments{}: the slowest block was {:.1} ms, taking over to {}.",
        if sounding { " under a chord" } else { "" },
        slowest.1,
        slowest.0
    ));
    d.update(|v| reset(v, None));
    d.frames(30).await;
}

/// A chord and the sustain pedal held in the running window, drawing all the while.
async fn held_chord(d: &mut Driver<'_>, node: Option<usize>) {
    d.update(|v| {
        reset(v, None);
        v.graph.show_open(node);
    });
    d.frames(30).await;
    d.update(|v| {
        for k in &CHORD {
            v.note_on(*k, 0.75);
        }
    });
    let start = Instant::now();
    while start.elapsed() < HELD {
        d.frames(10).await;
    }
    d.update(|v| reset(v, None));
    d.frames(30).await;
}

/// A big chord struck again and again on a heavy instrument, while something
/// else keeps every core busy, as a build or a heavy app does. A light
/// instrument or a single strike doesn't show a thread held up behind the others.
async fn chords_on_a_busy_machine(d: &mut Driver<'_>) {
    let back = d.read(|v| v.sel);
    let heavy = d.read(|v| v.catalog.index("k2")).expect("catalogue id");
    d.update(|v| {
        reset(v, None);
        v.pick(heavy);
    });
    d.settle_engine().await;
    let stop = Arc::new(AtomicBool::new(false));
    let cores = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    let others: Vec<_> = (0..cores)
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                // Enough memory to compete for the caches as well as the cores.
                let mut memory = vec![1u64; 1 << 22];
                while !stop.load(Ordering::Relaxed) {
                    for i in (0..memory.len()).step_by(61) {
                        memory[i] = memory[i].wrapping_mul(6364136223846793005).wrapping_add(i as u64);
                    }
                }
            })
        })
        .collect();
    let start = Instant::now();
    let mut struck = None::<Instant>;
    while start.elapsed() < BUSY {
        if struck.is_none_or(|t| t.elapsed() >= RESTRIKE) {
            d.update(|v| BUSY_CHORD.iter().for_each(|k| v.note_on(*k, 0.2)));
            struck = Some(Instant::now());
        }
        d.frames(5).await;
    }
    stop.store(true, Ordering::Relaxed);
    for other in others {
        let _ = other.join();
    }
    d.update(|v| {
        reset(v, None);
        v.pick(back);
    });
    d.settle_engine().await;
}

/// A way of looking at the window: which node is open, and how the Instrument is showing.
type Place = (Option<usize>, Angle, Section);

const fn place(node: Option<usize>) -> Place {
    (node, Angle::Keys, Section::Keyed(Tab::Voicing))
}

/// The graph, then every node opened, with the Instrument in each of its ways.
const PLACES: [Place; 16] = [
    place(None),
    (Some(INSTRUMENT_NODE), Angle::Keys, Section::Keyed(Tab::Voicing)),
    (Some(INSTRUMENT_NODE), Angle::Keys, Section::Keyed(Tab::Body)),
    (Some(INSTRUMENT_NODE), Angle::Keys, Section::Keyed(Tab::Tuning)),
    (Some(INSTRUMENT_NODE), Angle::Keys, Section::Keyed(Tab::Action)),
    (Some(INSTRUMENT_NODE), Angle::Keys, Section::Keyed(Tab::Dynamics)),
    (Some(INSTRUMENT_NODE), Angle::Keys, Section::Keyed(Tab::Condition)),
    (Some(INSTRUMENT_NODE), Angle::Keys, Section::Keyed(Tab::Tone)),
    (Some(INSTRUMENT_NODE), Angle::Inside, Section::Keyed(Tab::Voicing)),
    place(Some(MICS_NODE)),
    place(Some(MIDI_NODE)),
    place(Some(BOUNCE_NODE)),
    place(Some(NOTE_EFFECTS_NODE)),
    place(Some(FX_NODE)),
    place(Some(REVERB_NODE)),
    place(Some(OUTPUT_NODE)),
];

fn go(v: &mut Omni, (node, angle, tab): Place, baseline: Option<&omnicoustic::Preset>) {
    reset(v, baseline);
    v.angle = angle;
    v.show_section(tab);
    // Optional nodes have to be in the graph to be opened.
    match node {
        Some(BOUNCE_NODE) => {
            v.edit("bounce_switch", 1.);
            v.commit();
        }
        Some(NOTE_EFFECTS_NODE) => v.shown.note_effects = Presence::Added,
        _ => {}
    }
    v.graph.show_open(node);
}

/// Every clickable element, everywhere, must change something.
async fn controls(d: &mut Driver<'_>, r: &mut Report) {
    // The last step's instrument may still be on its way in.
    d.settle_engine().await;
    let baseline = d.read(|v| v.sound.preset().cloned());
    let clickable = |n: &str| {
        [
            "open:",
            "remove:",
            "look:",
            "icon:",
            "capsule:name",
            "pedal:",
            "tab:",
            "switch:",
            "fx:on:",
            "fx:toggle:",
            "tech:",
            "comp:",
            "midi:rec",
            "insp:proximity",
            "insp:enabled",
        ]
        .iter()
        .any(|p| n.starts_with(p))
            || (n.starts_with("strip:")
                && [":on", ":mute", ":solo", ":L", ":R", ":menu"].iter().any(|s| n.ends_with(s)))
    };
    let mut tested = std::collections::BTreeSet::new();
    for here in PLACES {
        d.update(|v| go(v, here, baseline.as_ref()));
        d.frames(6).await;
        // Clicking the choice already made, Panic with nothing playing and Fit with the view fitted rightly change nothing.
        let active: Vec<String> = d.read(|v| {
            vec![
                format!("look:{}", v.view().label),
                format!("tab:{}", v.section().title()),
                format!("tech:{}", v.shown.technique.title()),
                "icon:panic".to_string(),
                "icon:fit".to_string(),
            ]
        });
        let names: Vec<String> =
            d.names().into_iter().filter(|n| clickable(n) && !tested.contains(n) && !active.contains(n)).collect();
        for n in names {
            tested.insert(n.clone());
            d.update(|v| go(v, here, baseline.as_ref()));
            // The click before may have stepped to another instrument: an organ takes seconds to leave.
            d.settle_engine().await;
            d.frames(4).await;
            let before = d.read(fingerprint);
            if !d.click(&n).await {
                continue;
            }
            d.frames(2).await;
            let after = d.read(fingerprint);
            if before == after {
                let shown = d.rect(&n).map(|b| rect(&b));
                r.fail("controls", format!("clicking {n} changes nothing ({here:?})"));
                if let Some(b) = shown {
                    let file = format!("noop-{}.png", n.replace([':', '/', ' '], "_"));
                    if let Some(f) = d.picture(&file, &[b]) {
                        r.gallery.push((format!("{n} does nothing"), f, vec![]));
                    }
                }
            }
        }
    }
    // Knobs and sliders: a drag must move the value.
    let draggable = |n: &str| {
        ["knob:", "fx:knob:", "bus:level", "bus:pan"].iter().any(|p| n.starts_with(p))
            || (n.starts_with("insp:") && !n.ends_with("proximity") && !n.ends_with("enabled"))
            || (n.starts_with("strip:") && [":level", ":pan", ":delayL", ":delayR"].iter().any(|s| n.ends_with(s)))
    };
    let mut dragged = std::collections::BTreeSet::new();
    for here in PLACES {
        d.update(|v| go(v, here, baseline.as_ref()));
        d.frames(6).await;
        for n in d.names().into_iter().filter(|n| draggable(n)) {
            if !dragged.insert(n.clone()) {
                continue;
            }
            let before = d.read(fingerprint);
            d.drag(&n, 30., -30.).await;
            // A value already at its end moves the other way.
            if d.read(fingerprint) == before {
                d.drag(&n, -30., 30.).await;
            }
            if d.read(fingerprint) == before {
                r.fail("controls", format!("dragging {n} does not move its value ({here:?})"));
            }
            d.update(|v| go(v, here, baseline.as_ref()));
            d.frames(3).await;
        }
    }
    graph(d, r, baseline.as_ref()).await;
    effects(d, r, baseline.as_ref()).await;
    // The model menu: a pick changes the mic and closes the menu.
    d.update(|v| go(v, place(Some(MICS_NODE)), baseline.as_ref()));
    d.frames(6).await;
    d.click("strip:0:menu").await;
    d.frames(2).await;
    if !d.click("menu:17").await {
        r.fail("controls", "strip 1's menu does not offer the R84".into());
    } else if d
        .read(|v| v.sound.preset().map(|p| (p.microphones.mics[0].model, matches!(v.popover, Popover::MicModels(_)))))
        != Some((17, false))
    {
        r.fail("controls", "picking the R84 does not change mic 1 or close the menu".into());
    }
    microphones(d, r, baseline.as_ref()).await;
    d.update(|v| reset(v, baseline.as_ref()));
}

/// Presses at one point, moves in steps and lets go at another.
fn drag_between(d: &mut Driver<'_>, from: Point<Pixels>, to: Point<Pixels>) {
    let m = Modifiers::default();
    d.send(PlatformInput::MouseMove(MouseMoveEvent { position: from, pressed_button: None, modifiers: m }));
    d.send(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: from,
        modifiers: m,
        click_count: 1,
        first_mouse: false,
    }));
    for i in 1..=6 {
        let k = i as f32 / 6.;
        d.send(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(from.x + (to.x - from.x) * k, from.y + (to.y - from.y) * k),
            pressed_button: Some(MouseButton::Left),
            modifiers: m,
        }));
    }
    d.send(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: to,
        modifiers: m,
        click_count: 1,
    }));
}

fn pin_at(v: &Omni, node: usize, input: bool) -> Point<Pixels> {
    let at = v.graph.pin_place(PinId { node, pin: 0 }, input);
    point(px(at.x), px(at.y))
}

fn effect_names(v: &Omni) -> Vec<&'static str> {
    v.sound.preset().map_or_else(Vec::new, |p| {
        (0..omnicoustic::EFFECT_SLOTS).filter_map(|slot| p.effect(slot).map(|e| e.name)).collect()
    })
}

/// Nodes added every way, removed, and reordered by their wires; each effect heard.
async fn effects(d: &mut Driver<'_>, r: &mut Report, baseline: Option<&omnicoustic::Preset>) {
    // An empty rack to work with.
    d.update(|v| {
        go(v, place(None), baseline);
        for slot in 0..omnicoustic::EFFECT_SLOTS {
            v.sound.edit_effects(|p| p.set_effect(slot, None));
        }
        v.commit();
    });
    d.frames(8).await;
    // From the + button, one click.
    d.click("icon:add").await;
    d.frames(3).await;
    if !d.read(|v| v.add_menu().is_some()) {
        r.fail("nodes", "the + button opens no menu".into());
    }
    if !d.click("add:Delay").await {
        r.fail("nodes", "the add menu does not offer Delay".into());
    }
    d.frames(4).await;
    if d.read(effect_names) != ["Delay"] {
        r.fail("nodes", format!("adding Delay from the menu gives {:?}", d.read(effect_names)));
    }
    if d.read(|v| v.add_menu().is_some()) {
        r.fail("nodes", "the add menu stays open after a pick".into());
    }
    // A wire dropped on empty canvas offers what can follow it, and inserts it there.
    let (from, empty) = d.read(|v| (pin_at(v, MICS_NODE, false), point(px(1100.), px(960.))));
    drag_between(d, from, empty);
    d.frames(4).await;
    if d.read(|v| v.add_menu().map(|m| m.after)) != Some(Some(MICS_NODE)) {
        r.fail("nodes", "a wire dropped on the canvas offers nothing to follow it".into());
    }
    if d.click("add:Fuzz").await {
        d.frames(4).await;
    }
    if d.read(effect_names) != ["Fuzz", "Delay"] {
        r.fail("nodes", format!("Fuzz added from the microphones' wire should come first: {:?}", d.read(effect_names)));
    }
    // Reordered by wiring one to the other.
    let (out, into) = d.read(|v| (pin_at(v, FX_NODE + 1, false), pin_at(v, FX_NODE, true)));
    drag_between(d, out, into);
    d.frames(4).await;
    if d.read(effect_names) != ["Delay", "Fuzz"] {
        r.fail("nodes", format!("wiring Delay into Fuzz should put Delay first: {:?}", d.read(effect_names)));
    }
    // A wire that makes no sense is refused.
    let before = d.read(fingerprint);
    let (out, into) = d.read(|v| (pin_at(v, MIDI_NODE, false), pin_at(v, FX_NODE, true)));
    drag_between(d, out, into);
    d.frames(3).await;
    d.update(|v| v.popover = Popover::None);
    d.frames(2).await;
    if d.read(fingerprint) != before {
        r.fail("nodes", "gestures wired into an effect changed something".into());
    }
    // Dragged out of the menu onto a wire, inserted there.
    d.click("icon:add").await;
    d.frames(3).await;
    let wire = d.read(|v| {
        let (a, b) = (
            v.graph.pin_place(PinId { node: FX_NODE, pin: 0 }, false),
            v.graph.pin_place(PinId { node: FX_NODE + 1, pin: 0 }, true),
        );
        point(px((a.x + b.x) / 2.), px((a.y + b.y) / 2.))
    });
    match d.rect("add:Chorus") {
        Some(b) => drag_between(d, b.center(), wire),
        None => r.fail("nodes", "the add menu does not offer Chorus".into()),
    }
    d.frames(4).await;
    if d.read(effect_names) != ["Delay", "Chorus", "Fuzz"] {
        r.fail("nodes", format!("Chorus dropped on the wire after Delay: {:?}", d.read(effect_names)));
    }
    // The rack is full: no more effects on offer.
    if d.read(|v| v.addable(None).iter().any(|i| matches!(i, crate::window::Item::Effect(_)))) {
        r.fail("nodes", "effects are still on offer with the rack full".into());
    }
    // Removed by its ×: the chain closes up and the wires go round it.
    let chain = d.read(super::window::Omni::chain);
    d.click(&format!("remove:{}", FX_NODE + 1)).await;
    d.frames(4).await;
    if d.read(effect_names) != ["Delay", "Fuzz"] {
        r.fail("nodes", format!("removing Chorus leaves {:?}", d.read(effect_names)));
    }
    if d.read(|v| v.chain().len()) + 1 != chain.len()
        || !d.read(|v| v.graph.wires.windows(2).all(|w| w[0].to.node == w[1].from.node))
    {
        r.fail("nodes", "removing a node leaves the chain open".into());
    }
    // Removed by Delete, selected by its title.
    let title = d.read(|v| {
        let s = v.graph.space(FX_NODE);
        point(px(s.x + 20.), px(s.y - 17. * s.scale))
    });
    d.click_at(title, 1).await;
    d.key("delete", true).await;
    d.key("delete", false).await;
    d.frames(3).await;
    if d.read(effect_names) != ["Fuzz"] {
        r.fail("nodes", format!("Delete on a selected effect leaves {:?}", d.read(effect_names)));
    }
    // The backbone can't be removed.
    let mic_title = d.read(|v| {
        let s = v.graph.space(MICS_NODE);
        point(px(s.x + 20.), px(s.y - 17. * s.scale))
    });
    d.click_at(mic_title, 1).await;
    d.key("delete", true).await;
    d.key("delete", false).await;
    d.frames(3).await;
    if !d.read(|v| v.chain().contains(&MICS_NODE)) || d.rect(&format!("remove:{MICS_NODE}")).is_some() {
        r.fail("nodes", "the Microphones can be removed".into());
    }
    // Reverb goes and comes back, and the sound's switch with it.
    d.click(&format!("remove:{REVERB_NODE}")).await;
    d.frames(3).await;
    if d.read(|v| v.chain().contains(&REVERB_NODE) || v.param("reverb_switch").is_some_and(|p| p.value >= 0.5)) {
        r.fail("nodes", "removing the Reverb leaves it in the graph or the sound".into());
    }
    d.update(|v| v.add_item(crate::window::Item::Reverb, None));
    d.frames(3).await;
    if !d.read(|v| v.chain().contains(&REVERB_NODE)) {
        r.fail("nodes", "the Reverb does not come back".into());
    }
    // Notes: Bounce only follows the gestures.
    if d.read(|v| v.addable(Some(MIDI_NODE)).iter().any(|i| matches!(i, crate::window::Item::Effect(_)))) {
        r.fail("nodes", "effects are offered on the gestures' wire".into());
    }
    d.update(|v| reset(v, baseline));
    d.frames(3).await;
    // Every type can be heard.
    let Some(base) = baseline.cloned() else { return };
    let ears = Ears::start();
    let id = d.read(|v| v.catalog.entries()[v.sel].id.clone());
    let mut empty = base.clone();
    (0..omnicoustic::EFFECT_SLOTS).for_each(|slot| empty.set_effect(slot, None));
    for effect in &omnicoustic::EFFECT_TYPES {
        let mut with = empty.clone();
        with.set_effect(0, Some(effect));
        match ears.difference(d, &id, empty.clone(), with.clone()).await {
            Ok(x) if x < 1e-6 => {
                r.inert.push(format!("{}: at its defaults, changes nothing in the sound", effect.name));
            }
            Ok(_) => {}
            Err(e) => r.fail("engine", format!("rendering with {} failed: {e}", effect.name)),
        }
        // Each setting, as the type starts or with everything it depends on turned up.
        let mut engaged = with.clone();
        for control in effect.controls {
            let Some(v) = with.effect_value(0, control) else { continue };
            match control.kind {
                Kind::Continuous => engaged.set_effect_value(0, control, v.min + 0.7 * (v.max - v.min)),
                Kind::Switch if control.name.starts_with("On") => engaged.set_effect_value(0, control, 1.),
                _ => {}
            }
        }
        for control in effect.controls {
            let mut heard = false;
            for from in [&with, &engaged] {
                let mut turned = from.clone();
                let Some(v) = from.effect_value(0, control) else { continue };
                turned.set_effect_value(0, control, turned_effect_value(control, &v));
                match ears.difference(d, &id, from.clone(), turned).await {
                    Ok(x) if x < 1e-6 => {}
                    Ok(_) => {
                        heard = true;
                        break;
                    }
                    Err(e) => r.fail("engine", format!("rendering with {} {} failed: {e}", effect.name, control.name)),
                }
            }
            if !heard {
                r.inert.push(format!("{} {} changes nothing in the sound", effect.name, control.name));
            }
        }
    }
}

/// A different value of an effect's setting: a switch flips, the rest move by 30% of the range.
fn turned_effect_value(control: &omnicoustic::EffectControl, v: &omnicoustic::EffectValue) -> f32 {
    let step = 0.3 * (v.max - v.min);
    let to = if v.value + step <= v.max { v.value + step } else { v.value - step };
    match control.kind {
        Kind::Continuous => to,
        Kind::Integer => {
            if to.round() == v.value {
                v.value + if v.value < v.max { 1. } else { -1. }
            } else {
                to.round()
            }
        }
        Kind::Switch => {
            if v.value >= 0.5 {
                0.
            } else {
                1.
            }
        }
    }
}

/// The add menu's other ways in: a right-click on the canvas, and typing to narrow it.
async fn add_menu_gestures(d: &mut Driver<'_>, r: &mut Report) {
    let baseline = d.read(|v| v.sound.preset().cloned());
    d.focus();
    d.update(|v| {
        go(v, place(None), baseline.as_ref());
        for slot in 0..omnicoustic::EFFECT_SLOTS {
            v.sound.edit_effects(|p| p.set_effect(slot, None));
        }
        v.commit();
    });
    d.frames(8).await;
    // The chain runs across the middle: the canvas above it is empty.
    let canvas = d.read(|v| point(px(v.width / 2.), px(crate::window::TITLE_BAR + 40.)));
    let right_click = |d: &mut Driver<'_>, p: Point<Pixels>| {
        let m = Modifiers::default();
        d.send(PlatformInput::MouseMove(MouseMoveEvent { position: p, pressed_button: None, modifiers: m }));
        d.send(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Right,
            position: p,
            modifiers: m,
            click_count: 1,
            first_mouse: false,
        }));
        d.send(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Right,
            position: p,
            modifiers: m,
            click_count: 1,
        }));
    };
    right_click(d, canvas);
    d.frames(3).await;
    if !d.read(|v| v.add_menu().is_some()) {
        r.fail("nodes", "right-clicking the canvas opens no menu".into());
    }
    let shown =
        |d: &mut Driver<'_>| -> Vec<String> { d.names().into_iter().filter(|n| n.starts_with("add:")).collect() };
    let all = shown(d);
    if !all.iter().any(|n| n == "add:Delay") || !all.iter().any(|n| n == "add:Chorus") {
        r.fail("nodes", format!("the right-click menu offers {all:?}"));
    }
    d.type_text("del").await;
    if shown(d) != ["add:Delay"] {
        r.fail("nodes", format!("typing \"del\" leaves {:?}", shown(d)));
    }
    d.key("backspace", true).await;
    d.key("backspace", false).await;
    if d.read(|v| v.add_menu().map(|m| m.query.clone())) != Some("de".to_string()) {
        r.fail("nodes", "backspace does not shorten the search".into());
    }
    d.type_text("zzz").await;
    if !shown(d).is_empty() {
        r.fail("nodes", format!("a search for nothing leaves {:?}", shown(d)));
    }
    d.key("escape", true).await;
    d.key("escape", false).await;
    if d.read(|v| v.add_menu().is_some()) {
        r.fail("nodes", "Escape leaves the add menu open".into());
    }
    // Typing in the menu searches: it plays nothing.
    right_click(d, canvas);
    d.frames(3).await;
    d.type_text("a").await;
    if d.read(|v| v.rings.down[60]) {
        r.fail("nodes", "typing in the add menu plays a note".into());
    }
    d.type_text("").await;
    d.key("backspace", true).await;
    d.key("backspace", false).await;
    // A result found by typing adds its node.
    d.type_text("cho").await;
    if !d.click("add:Chorus").await {
        r.fail("nodes", "the search does not find Chorus".into());
    }
    d.frames(4).await;
    if d.read(effect_names) != ["Chorus"] {
        r.fail("nodes", format!("adding the search's result gives {:?}", d.read(effect_names)));
    }
    if d.read(|v| v.add_menu().is_some()) {
        r.fail("nodes", "the add menu stays open after adding".into());
    }
    // On a node, the right button is not the canvas's.
    let on_node = d.read(|v| {
        let s = v.graph.space(INSTRUMENT_NODE);
        point(px(s.x + s.width / 2.), px(s.y + s.height / 2.))
    });
    right_click(d, on_node);
    d.frames(3).await;
    if d.read(|v| v.add_menu().is_some()) {
        r.fail("nodes", "right-clicking a node opens the canvas's menu".into());
    }
    d.update(|v| reset(v, baseline.as_ref()));
    d.frames(4).await;
}

/// The library by hand, a saved preset coming back, then every preset in the window.
async fn presets(d: &mut Driver<'_>, r: &mut Report, quick: bool) {
    use crate::sound::Chosen;
    d.focus();
    d.update(|v| {
        reset(v, None);
        v.pick(0);
    });
    d.settle_engine().await;
    d.click("capsule:name").await;
    d.frames(2).await;
    if !(d.reveal("lib:k2", false).await && d.click("lib:k2").await) {
        r.fail("presets", "the library does not list K2".into());
    }
    d.frames(2).await;
    if !d.read(|v| matches!(v.popover, Popover::Library)) {
        r.fail("presets", "choosing an instrument closes the library before a preset can be chosen".into());
    }
    d.settle_engine().await;
    d.frames(3).await;
    let factory = d.read(|v| v.sound.factory_presets().to_vec());
    if factory.len() < 2 {
        r.fail("presets", format!("K2 lists {} presets", factory.len()));
    }
    // The list scrolls: from its top, every row must come by as it is turned.
    let mut seen = std::collections::BTreeSet::new();
    if let Some(over) = d.over_library(true) {
        for _ in 0..12 {
            d.wheel(over, 600.).await;
        }
        for _ in 0..40 {
            seen.extend(d.names().into_iter().filter(|n| n.starts_with("lib:preset:")));
            d.wheel(over, -120.).await;
        }
    }
    if seen.len() != factory.len() {
        r.fail("presets", "the library does not show every preset of K2".into());
    }
    if let Some(second) = factory.get(1) {
        let row = d.read(|v| format!("lib:preset:{}", v.preset_label(second)));
        if !(d.reveal(&row, true).await && d.click(&row).await) {
            r.fail("presets", format!("{row} is not on screen"));
        }
        d.settle_engine().await;
        d.frames(3).await;
        if d.read(|v| v.sound.patch().map(|p| p.name().to_owned())).as_ref() != Some(second) {
            r.fail("presets", format!("clicking {second} does not play it"));
        }
        if !d.read(|v| matches!(v.popover, Popover::Library)) {
            r.fail("presets", "choosing a preset closes the library".into());
        }
        check_here(d, r, "library with presets").await;
        if d.picture("library-presets.png", &[]).is_some() {
            r.gallery.push(("library with presets".into(), "library-presets.png".into(), Vec::new()));
        }
    }
    d.key("escape", true).await;
    d.key("escape", false).await;
    if d.read(|v| matches!(v.popover, Popover::Library)) {
        r.fail("presets", "Escape leaves the library open".into());
    }
    // Saved, it is listed, and comes back as it was.
    let turned = d.read(|v| v.param("hammer_hardness").map(|p| p.value + 0.25));
    if let Some(value) = turned {
        d.update(|v| {
            v.edit("hammer_hardness", value);
            v.commit();
            v.save();
        });
        let saved = d.read(|v| v.sound.saved_presets().first().cloned());
        match saved {
            None => r.fail("presets", "a saved preset is not listed".into()),
            Some(name) => {
                d.update(|v| v.pick_preset(Chosen::Factory(factory[0].clone())));
                d.settle_engine().await;
                d.update(|v| v.popover = Popover::Library);
                d.frames(3).await;
                let row = format!("lib:preset:{name}");
                if !(d.reveal(&row, true).await && d.click(&row).await) {
                    r.fail("presets", format!("{name} is not on screen"));
                }
                d.settle_engine().await;
                d.frames(3).await;
                if d.read(|v| v.param("hammer_hardness").map(|p| p.value)) != Some(value) {
                    r.fail("presets", format!("{name} does not come back as saved"));
                }
            }
        }
    }
    // Every preset, where what changes with it shows: the mics and the chain.
    let count = d.read(|v| v.catalog.entries().len());
    let ids: Vec<usize> =
        (0..count).filter(|i| !quick || d.read(|v| QUICK.contains(&v.catalog.entries()[*i].id.as_str()))).collect();
    for index in ids {
        d.update(|v| {
            reset(v, None);
            v.pick(index);
            v.graph.show_open(Some(MICS_NODE));
        });
        d.settle_engine().await;
        let (id, names) = d.read(|v| (v.catalog.entries()[index].id.clone(), v.sound.factory_presets().to_vec()));
        for name in names.iter().take(if quick { 3 } else { usize::MAX }) {
            d.update(|v| v.pick_preset(Chosen::Factory(name.clone())));
            d.settle_engine().await;
            d.frames(3).await;
            let playing = d.read(|v| v.sound.patch().map(|p| p.name().to_owned()));
            if playing.as_ref() != Some(name) {
                let status = d.read(|v| format!("{:?}", v.sound.status));
                r.fail("presets", format!("{id}: {name} does not load: {status}"));
                continue;
            }
            check_here(d, r, &format!("{id} · {name} · mics")).await;
        }
    }
    d.update(|v| {
        reset(v, None);
        v.pick(0);
    });
    d.settle_engine().await;
}

/// Whether a node's body differs between two pictures of the window.
fn moved(a: &(image::RgbaImage, f32), b: &(image::RgbaImage, f32), s: crate::graph::Space) -> bool {
    let k = a.1;
    let (x0, y0, x1, y1) =
        ((s.x * k) as u32, (s.y * k) as u32, ((s.x + s.width) * k) as u32, ((s.y + s.height) * k) as u32);
    let (w, h) = (a.0.width().min(b.0.width()), a.0.height().min(b.0.height()));
    let mut changed = 0;
    for y in y0..y1.min(h) {
        for x in x0..x1.min(w) {
            let (p, q) = (a.0.get_pixel(x, y).0, b.0.get_pixel(x, y).0);
            if (0..3).any(|c| p[c].abs_diff(q[c]) > 10) {
                changed += 1;
            }
        }
    }
    changed >= 12
}

/// Everything that sounds moves: every node while a chord rings, whichever
/// effect is in the rack; a bypassed effect doesn't, and at rest nothing does.
async fn animation(d: &mut Driver<'_>, r: &mut Report) {
    let baseline = d.read(|v| v.sound.preset().cloned());
    for effect in &omnicoustic::EFFECT_TYPES {
        for on in [true, false] {
            d.update(|v| {
                go(v, place(None), baseline.as_ref());
                for slot in 0..omnicoustic::EFFECT_SLOTS {
                    v.sound.edit_effects(|p| p.set_effect(slot, if slot == 0 { Some(effect) } else { None }));
                }
                v.sound.edit_effects(|p| p.set_effect_on(0, on));
                v.commit();
            });
            d.frames(170).await;
            let Some(before) = d.image() else { continue };
            d.update(|v| CHORD.iter().for_each(|k| v.note_on(*k, 0.8)));
            d.frames(40).await;
            let Some(during) = d.image() else { continue };
            d.update(|v| CHORD.iter().for_each(|k| v.note_off(*k)));
            let spaces: Vec<(usize, String, crate::graph::Space)> = d.read(|v| {
                v.chain().into_iter().map(|n| (n, v.graph.nodes[n].title.to_string(), v.graph.space(n))).collect()
            });
            for (node, title, space) in spaces {
                let effect_node = (FX_NODE..REVERB_NODE).contains(&node);
                let moves = moved(&before, &during, space);
                if !moves && (on || !effect_node) {
                    r.fail(
                        "animation",
                        format!(
                            "{title} does not move while a chord rings (with {}, {})",
                            effect.name,
                            if on { "on" } else { "bypassed" }
                        ),
                    );
                }
                if moves && effect_node && !on {
                    r.fail("animation", format!("{title} moves while bypassed"));
                }
            }
            d.update(super::window::Omni::panic_notes);
        }
    }
    // At rest, once everything has rung out.
    d.update(|v| go(v, place(None), baseline.as_ref()));
    d.frames(500).await;
    let first = d.image();
    d.frames(30).await;
    let second = d.image();
    if let (Some(first), Some(second)) = (first, second) {
        let spaces: Vec<(String, crate::graph::Space)> =
            d.read(|v| v.chain().into_iter().map(|n| (v.graph.nodes[n].title.to_string(), v.graph.space(n))).collect());
        for (title, space) in spaces {
            if moved(&first, &second, space) {
                r.fail("animation", format!("{title} keeps moving at rest"));
            }
        }
    }
    d.update(|v| reset(v, baseline.as_ref()));
    d.frames(4).await;
}

/// The graph itself: pan, zoom about the pointer, moving a node, opening one.
async fn graph(d: &mut Driver<'_>, r: &mut Report, baseline: Option<&omnicoustic::Preset>) {
    d.update(|v| go(v, place(None), baseline));
    d.frames(6).await;
    let view = |v: &Omni| v.graph.viewport;
    // The empty space under the Output.
    let empty = point(px(1100.), px(980.));
    let before = d.read(view);
    let m = Modifiers::default();
    d.send(PlatformInput::MouseMove(MouseMoveEvent { position: empty, pressed_button: None, modifiers: m }));
    d.send(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: empty,
        modifiers: m,
        click_count: 1,
        first_mouse: false,
    }));
    let to = point(empty.x + px(40.), empty.y + px(-20.));
    d.send(PlatformInput::MouseMove(MouseMoveEvent {
        position: to,
        pressed_button: Some(MouseButton::Left),
        modifiers: m,
    }));
    d.send(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: to,
        modifiers: m,
        click_count: 1,
    }));
    d.frames(3).await;
    let panned = d.read(view);
    if (panned.x - before.x - 40.).abs() > 1. || (panned.y - before.y + 20.).abs() > 1. {
        r.fail("graph", format!("dragging the background does not pan: {before:?} -> {panned:?}"));
    }
    d.send(PlatformInput::Scroll(ScrollEvent {
        position: empty,
        delta: ScrollDelta::Pixels(point(px(0.), px(120.))),
        source: ScrollSource::Pointer,
        modifiers: m,
        touch_phase: TouchPhase::Moved,
    }));
    d.frames(3).await;
    let zoomed = d.read(view);
    let held = |w: &crate::flow::Viewport| (f32::from(empty.x) - w.x) / w.zoom;
    if zoomed.zoom <= panned.zoom || (held(&zoomed) - held(&panned)).abs() > 1. {
        r.fail("graph", format!("scrolling does not zoom about the pointer: {panned:?} -> {zoomed:?}"));
    }
    d.click("icon:fit").await;
    if d.read(view) != before {
        r.fail("graph", "Fit does not bring the view back".into());
    }
    let at = |v: &Omni| v.graph.nodes[OUTPUT_NODE].at;
    let was = d.read(at);
    let title = d.read(|v| {
        let s = v.graph.space(OUTPUT_NODE);
        point(px(s.x + 30.), px(s.y - 17. * s.scale))
    });
    d.send(PlatformInput::MouseMove(MouseMoveEvent { position: title, pressed_button: None, modifiers: m }));
    d.send(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: title,
        modifiers: m,
        click_count: 1,
        first_mouse: false,
    }));
    let down = point(title.x, title.y + px(40.));
    d.send(PlatformInput::MouseMove(MouseMoveEvent {
        position: down,
        pressed_button: Some(MouseButton::Left),
        modifiers: m,
    }));
    d.send(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: down,
        modifiers: m,
        click_count: 1,
    }));
    d.frames(3).await;
    if d.read(at) == was {
        r.fail("graph", "dragging a node's title does not move it".into());
    }
    d.update(|v| v.graph.nodes[OUTPUT_NODE].at = was);
    // Opened by its button, a node fills the view and closes again.
    d.click(&format!("open:{INSTRUMENT_NODE}")).await;
    d.frames(40).await;
    let filled = d.read(|v| v.graph.space(INSTRUMENT_NODE).open == 1.);
    if !filled {
        r.fail("graph", "Open does not fill the view with the node".into());
    }
    d.click(&format!("open:{INSTRUMENT_NODE}")).await;
    d.frames(40).await;
    if d.read(|v| v.graph.open_node().is_some()) {
        r.fail("graph", "Close does not bring the graph back".into());
    }
    // What is played shows on the wires, the MIDI keys and the meters.
    d.update(|v| v.note_on(60, 0.9));
    d.frames(30).await;
    if !d.read(|v| v.graph.wires.iter().any(|w| w.level > 0.)) {
        r.fail("graph", "a note played moves nothing on the wires".into());
    }
    let sounding = d.read(|v| matches!(v.sound.status, crate::sound::Status::Playing { .. }));
    if sounding && !d.read(|v| v.level.iter().any(|l| *l > 0.)) {
        r.fail("graph", "a note played does not reach the output's meters".into());
    }
    d.update(|v| v.note_off(60));
    d.frames(3).await;
    d.update(|v| reset(v, baseline));
}

/// The camera turns by hand all the way round: the mics stay where they are
/// and can still be taken, a second press resets the view, the wheel brings it
/// nearer, and nothing runs over the controls.
async fn orbit(
    d: &mut Driver<'_>,
    r: &mut Report,
    base: &omnicoustic::Preset,
    press: &impl Fn(&mut Driver<'_>, [f32; 2], f32, f32, bool),
) {
    d.update(|v| go(v, place(Some(MICS_NODE)), Some(base)));
    d.frames(40).await;
    let setup = |v: &Omni| v.sound.preset().map(|p| p.microphones.clone());
    let before = d.read(setup);
    let pose = |v: &Omni| v.mic_camera.as_ref().map(super::stage::Camera::pose);
    let start = d.read(pose);
    // A corner of the stage, away from the instrument and the mics.
    let spot = d.read(|v| {
        let s = v.graph.space(MICS_NODE);
        [s.x + 30., s.y + 60.]
    });
    press(d, spot, 90., 40., false);
    d.frames(40).await;
    let turned = d.read(pose);
    if turned.zip(start).is_none_or(|(t, s)| (t.yaw - s.yaw).abs() < 0.3 || (t.pitch - s.pitch).abs() < 0.1) {
        r.fail("mics", format!("dragging the stage should turn the camera: {start:?} -> {turned:?}"));
    }
    if d.read(setup) != before {
        r.fail("mics", "turning the camera changed the mics".into());
    }
    // The way round: every side, from low and from high.
    let id = d.read(|v| v.catalog.entries()[v.sel].id.clone());
    for (name, yaw, pitch) in [
        ("side", 1.57, 0.),
        ("back", std::f32::consts::PI, 0.),
        ("other side", -1.57, 0.),
        ("low", 0., -2.),
        ("above", 0., 2.),
        ("back above", std::f32::consts::PI, 2.),
    ] {
        d.update(|v| v.mic_orbit = crate::stage::Orbit { yaw, pitch, zoom: 1. });
        d.frames(70).await;
        for (what, _) in layout_failures(d) {
            r.fail("layout", format!("{id} mics turned to the {name}: {what}"));
        }
        let file = format!("orbit-{id}-{}.png", name.replace(' ', "-"));
        if let Some(f) = d.picture(&file, &[]) {
            r.gallery.push((format!("{id} · mics turned to the {name}"), f, Vec::new()));
        }
        // Taken from there, a mic still moves.
        let found = d.read(|v| {
            v.mic_shot
                .as_ref()
                .and_then(|s| v.mics_now.iter().position(|m| m.slot == 0).and_then(|i| s.mics[i].map(|m| m.0)))
        });
        let was = d.read(setup);
        match found {
            Some(p) => {
                press(d, p, 25., 15., false);
                d.frames(3).await;
                if d.read(setup) == was {
                    r.fail("mics", format!("mic 1 can't be moved with the camera turned to the {name}"));
                }
                d.update(|v| v.sound.restore(base.clone()));
                d.settle_engine().await;
            }
            None => r.fail("mics", format!("mic 1 is off the stage with the camera turned to the {name}")),
        }
    }
    d.update(|v| v.mic_orbit = crate::stage::Orbit { yaw: 1., pitch: 0.2, zoom: 1. });
    let m = Modifiers::default();
    let at = point(px(spot[0]), px(spot[1]));
    d.send(PlatformInput::Scroll(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(120.))),
        source: ScrollSource::Pointer,
        modifiers: m,
        touch_phase: TouchPhase::Moved,
    }));
    d.frames(3).await;
    if d.read(|v| v.mic_orbit.zoom) >= 1. {
        r.fail("mics", "scrolling over the stage does not bring the camera nearer".into());
    }
    for count in [1, 2] {
        d.send(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: m,
            click_count: count,
            first_mouse: false,
        }));
        d.send(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: m,
            click_count: count,
        }));
    }
    d.frames(3).await;
    if d.read(|v| v.mic_orbit) != crate::stage::Orbit::default() {
        r.fail("mics", "a double-click on the stage does not reset the camera".into());
    }
}

/// Mics follow the pointer on the stage, and the sound follows the mics.
async fn microphones(d: &mut Driver<'_>, r: &mut Report, baseline: Option<&omnicoustic::Preset>) {
    d.update(|v| go(v, place(Some(MICS_NODE)), baseline));
    d.frames(60).await;
    let Some(base) = baseline.cloned() else { return };
    let position = |v: &Omni, slot: usize| {
        v.sound.preset().map(|p| (p.microphones.mics[slot].position, p.microphones.mics[slot].azimuth))
    };
    let at = |v: &Omni, slot: usize| {
        v.mic_shot
            .as_ref()
            .and_then(|s| v.mics_now.iter().position(|m| m.slot == slot).and_then(|i| s.mics[i].map(|m| m.0)))
    };
    let press = |d: &mut Driver<'_>, p: [f32; 2], dx: f32, dy: f32, alt: bool| {
        let m = Modifiers { alt, ..Default::default() };
        let from = point(px(p[0]), px(p[1]));
        d.send(PlatformInput::MouseMove(MouseMoveEvent { position: from, pressed_button: None, modifiers: m }));
        d.send(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: from,
            modifiers: m,
            click_count: 1,
            first_mouse: false,
        }));
        for i in 1..=6 {
            d.send(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(from.x + px(dx * i as f32 / 6.), from.y + px(dy * i as f32 / 6.)),
                pressed_button: Some(MouseButton::Left),
                modifiers: m,
            }));
        }
        d.send(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(from.x + px(dx), from.y + px(dy)),
            modifiers: m,
            click_count: 1,
        }));
    };
    let Some(here) = d.read(|v| at(v, 0)) else {
        r.fail("mics", "mic 1 is not on the stage".into());
        return;
    };
    let before = d.read(|v| position(v, 0));
    press(d, here, 40., 20., false);
    d.frames(3).await;
    let moved = d.read(|v| position(v, 0));
    if moved == before || moved.is_some_and(|m| (m.0[2] - before.map_or(0., |b| b.0[2])).abs() > 1e-3) {
        r.fail("mics", format!("dragging mic 1 should move it across the floor: {before:?} -> {moved:?}"));
    }
    if d.read(|v| v.shown.mic_sel) != 0 {
        r.fail("mics", "dragging mic 1 does not select it".into());
    }
    d.update(|v| go(v, place(Some(MICS_NODE)), Some(&base)));
    d.frames(40).await;
    if let Some(here) = d.read(|v| at(v, 0)) {
        press(d, here, 0., -30., true);
        d.frames(3).await;
        let raised = d.read(|v| position(v, 0));
        if !raised.is_some_and(|m| before.is_some_and(|b| m.0[2] > b.0[2] && (m.0[0] - b.0[0]).abs() < 1e-3)) {
            r.fail("mics", format!("dragging mic 1 up with Option should raise it: {before:?} -> {raised:?}"));
        }
    }
    d.update(|v| go(v, place(Some(MICS_NODE)), Some(&base)));
    d.frames(40).await;
    let handle = d.read(|v| {
        v.mic_shot.as_ref().and_then(|s| v.mics_now.iter().position(|m| m.slot == 0).and_then(|i| s.aims[i]))
    });
    if let Some(p) = handle {
        press(d, p, 30., 30., false);
        d.frames(3).await;
        let turned = d.read(|v| position(v, 0));
        if turned.map(|t| t.1) == before.map(|b| b.1) {
            r.fail("mics", "dragging mic 1's aim handle does not turn it".into());
        }
    }
    orbit(d, r, &base, &press).await;
    d.update(|v| reset(v, Some(&base)));
    // What the mixer changes must be heard.
    let ears = Ears::start();
    let edits: [(&str, fn(&mut omnicoustic::Microphones)); 8] = [
        ("moving a mic", |m| m.mics[0].position[0] += 0.5),
        ("turning a mic", |m| m.mics[0].azimuth += 40.),
        ("another mic model", |m| m.mics[0].model = 17),
        ("switching a mic off", |m| m.mics[0].on = false),
        ("a mic's level", |m| {
            crate::mics::Field::Level(0).set(m, -6.);
        }),
        ("the mixed output's level", |m| {
            crate::mics::Field::BusVolume.set(m, -6.);
        }),
        ("level compensation", |m| m.level_compensation ^= true),
        ("delay compensation", |m| m.delay_compensation ^= true),
    ];
    let id = d.read(|v| v.catalog.entries()[v.sel].id.clone());
    for (what, edit) in edits {
        let mut changed = base.clone();
        edit(&mut changed.microphones);
        match ears.difference(d, &id, base.clone(), changed).await {
            Ok(x) if x < 1e-6 => r.inert.push(format!("{id}: {what} changes nothing in the sound")),
            Ok(_) => {}
            Err(e) => r.fail("engine", format!("{id}: rendering with {what} failed: {e}")),
        }
    }
}

/// Keys typed and clicked play, pedals hold, panic silences.
async fn playing(d: &mut Driver<'_>, r: &mut Report) {
    let focus = d.read(|v| v.focus.clone());
    let _ = d.cx.update_window(d.window, |_, window, cx| focus.focus(window, cx));
    d.update(|v| v.graph.show_open(Some(INSTRUMENT_NODE)));
    d.frames(4).await;
    d.key("a", true).await;
    if !d.read(|v| v.rings.down[60] && v.rings.energy[60] > 0.) {
        r.fail("playing", "typing A does not play C4".into());
    }
    d.frames(3).await;
    if d.rect("note:C4").is_none() {
        r.fail("playing", "C4 does not show under Now playing while it sounds".into());
    }
    d.key("a", false).await;
    if d.read(|v| v.rings.down[60]) {
        r.fail("playing", "releasing A does not release C4".into());
    }
    d.key("x", true).await;
    d.key("x", false).await;
    if d.read(|v| v.octave) != 1 {
        r.fail("playing", "X does not shift the octave".into());
    }
    d.update(|v| v.octave = 0);
    // A click on a key in the Keys view.
    d.update(|v| {
        v.angle = Angle::Keys;
        v.graph.show_open(Some(INSTRUMENT_NODE));
    });
    d.frames(50).await;
    let target = d.read(|v| {
        v.shot.as_ref().and_then(|s| {
            s.hits.iter().find_map(|h| match h {
                stage::Hit::Face(p, 60) => Some([
                    p.iter().map(|q| q[0]).sum::<f32>() / p.len() as f32,
                    p.iter().map(|q| q[1]).sum::<f32>() / p.len() as f32,
                ]),
                _ => None,
            })
        })
    });
    match target {
        Some(c) => {
            let p = point(px(c[0]), px(c[1]));
            let m = Modifiers::default();
            d.send(PlatformInput::MouseMove(MouseMoveEvent { position: p, pressed_button: None, modifiers: m }));
            d.send(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: p,
                modifiers: m,
                click_count: 1,
                first_mouse: false,
            }));
            d.frames(2).await;
            if !d.read(|v| v.rings.energy.iter().any(|e| *e > 0.5)) {
                r.fail("playing", "clicking a key in the Keys view plays nothing".into());
            }
            d.send(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: p,
                modifiers: m,
                click_count: 1,
            }));
            d.frames(2).await;
        }
        None => r.fail("playing", "no key C4 to click in the Keys view".into()),
    }
    // Scrolling zooms in about the pointer: C4 stays under it.
    if let Some(c) = target {
        let p = point(px(c[0]), px(c[1]));
        d.send(PlatformInput::Scroll(ScrollEvent {
            position: p,
            delta: ScrollDelta::Pixels(point(px(0.), px(120.))),
            source: ScrollSource::Pointer,
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
        }));
        d.frames(3).await;
        if d.read(|v| v.zoom) <= 1. {
            r.fail("playing", "scrolling does not zoom in on the keys".into());
        }
        let under = d.read(|v| v.shot.as_ref().and_then(|s| s.note_at(c[0], c[1])));
        if under != Some(60) {
            r.fail("playing", format!("zooming moved the key under the pointer: {under:?} instead of C4"));
        }
        d.update(|v| {
            v.zoom = 1.;
            v.pan = 0.;
        });
        d.frames(3).await;
    }
    // Panic silences.
    d.update(|v| {
        v.note_on(48, 0.9);
        v.note_on(52, 0.9);
    });
    d.frames(2).await;
    d.click("icon:panic").await;
    if d.read(|v| v.rings.energy.iter().any(|e| *e > 0.)) {
        r.fail("playing", "Panic leaves notes ringing".into());
    }
    // The demo plays.
    d.click("icon:demo").await;
    d.frames(40).await;
    if !d.read(|v| v.rings.energy.iter().any(|e| *e > 0.)) {
        r.fail("playing", "the demo plays nothing".into());
    }
    d.click("icon:demo").await;
    // Save writes a preset file.
    let dir = omnicoustic::library::user_presets_dir();
    let count = |dir: &Path| {
        std::fs::read_dir(dir)
            .map(|r| {
                r.flatten().map(|e| std::fs::read_dir(e.path()).map_or(0, std::iter::Iterator::count)).sum::<usize>()
            })
            .unwrap_or(0)
    };
    let before = count(&dir);
    d.click("icon:save").await;
    if count(&dir) <= before {
        r.fail("controls", format!("Save wrote no preset to {}", dir.display()));
    }
    d.update(|v| reset(v, None));
}

/// A MIDI device plays and pedals through the real path: it appears by itself,
/// notes and pedals reach the window, and switching it off silences it.
#[cfg(unix)]
async fn midi(d: &mut Driver<'_>, r: &mut Report) {
    use midir::os::unix::VirtualOutput;
    const NAME: &str = "Omnicoustic check";
    let output = midir::MidiOutput::new("omnicoustic check")
        .map_err(|e| e.to_string())
        .and_then(|o| o.create_virtual(NAME).map_err(|e| e.to_string()));
    let mut device = match output {
        Ok(o) => o,
        Err(e) => {
            r.fail("midi", format!("no virtual MIDI device to test with: {e}"));
            return;
        }
    };
    let has = |v: &Omni| v.midi.connected().any(|n| n == NAME);
    let start = Instant::now();
    while !d.read(has) && start.elapsed() < Duration::from_secs(5) {
        d.frames(10).await;
    }
    if !d.read(has) {
        r.fail("midi", "a new MIDI device does not connect by itself within 5 s".into());
        return;
    }
    r.notes.push(format!("A new MIDI device connected after {:.1} s.", start.elapsed().as_secs_f32()));
    if !d.read(|v| v.midi.target().is_set()) {
        r.fail("midi", "MIDI has no engine to play".into());
    }
    let mut send = |d: &mut Driver<'_>, m: [u8; 3]| {
        let _ = device.send(&m);
        let _ = d;
    };
    send(d, [0x90, 60, 100]);
    d.frames(6).await;
    if !d.read(|v| v.rings.down[60] && v.rings.energy[60] > 0.5) {
        r.fail("midi", "a MIDI note-on does not play C4".into());
    }
    send(d, [0x80, 60, 0]);
    d.frames(6).await;
    if d.read(|v| v.rings.down[60]) {
        r.fail("midi", "a MIDI note-off does not release C4".into());
    }
    // Velocity 0 is a note-off, on any channel.
    send(d, [0x93, 62, 90]);
    d.frames(6).await;
    send(d, [0x93, 62, 0]);
    d.frames(6).await;
    if d.read(|v| v.rings.down[62]) {
        r.fail("midi", "a note-on at velocity 0 does not release the key".into());
    }
    for (cc, what, get) in [
        (64u8, "sustain", (|v: &Omni| v.ped.sustain) as fn(&Omni) -> bool),
        (67, "soft", |v| v.ped.soft),
        (66, "sostenuto", |v| v.ped.sostenuto.is_some()),
    ] {
        send(d, [0xb0, cc, 127]);
        d.frames(6).await;
        if !d.read(get) {
            r.fail("midi", format!("CC {cc} does not press the {what} pedal"));
        }
        send(d, [0xb0, cc, 0]);
        d.frames(6).await;
        if d.read(get) {
            r.fail("midi", format!("CC {cc} does not release the {what} pedal"));
        }
    }
    // The open MIDI node lists it; switched off, it plays nothing.
    d.update(|v| {
        reset(v, None);
        v.graph.show_open(Some(MIDI_NODE));
    });
    d.frames(6).await;
    let toggle = format!("midi:device:{NAME}");
    if !d.click(&toggle).await || d.read(has) {
        r.fail("midi", "the MIDI node cannot switch the device off".into());
    }
    d.frames(6).await;
    send(d, [0x90, 64, 100]);
    d.frames(6).await;
    if d.read(|v| v.rings.down[64]) {
        r.fail("midi", "a device switched off still plays".into());
    }
    d.click(&toggle).await;
    if !d.read(has) {
        r.fail("midi", "the device does not come back when switched on".into());
    }
    d.frames(6).await;
    send(d, [0xb0, 123, 0]);
    d.frames(3).await;
    // Unplugged, it leaves the list.
    drop(device);
    let start = Instant::now();
    while d.read(has) && start.elapsed() < Duration::from_secs(5) {
        d.frames(10).await;
    }
    if d.read(has) {
        r.fail("midi", "an unplugged MIDI device stays listed".into());
    }
    d.update(|v| reset(v, None));
}

/// What one instrument was heard to do.
#[derive(Default)]
struct Heard {
    id: String,
    problems: Vec<String>,
    silent_knobs: Vec<(String, String)>,
    knob_tests: usize,
    keys: usize,
    presets: usize,
    speed: f64,
}

/// A different value of a knob or switch, 30% of the range along.
fn turned(ctl: &crate::window::Ctl, p: &omnicoustic::Parameter) -> f32 {
    let (lo, hi) = (p.min.max(-1e6), p.max.min(1e6));
    let v = match ctl.form {
        Form::Switch => 1. - p.value.round(),
        Form::Choice => crate::window::stepped(p.value, (p.min, p.max), 1.),
        Form::Knob => (p.value + 0.3 * (hi - lo)).min(p.max),
    };
    if v == p.value { p.value - 0.3 * (hi - lo) } else { v }
}

/// An instrument's preset with what knobs depend on switched on.
fn engaged(base: &omnicoustic::Patch) -> omnicoustic::Patch {
    let mut on = base.clone();
    for (id, part) in ENGAGED {
        if let Ok(p) = base.parameter(id) {
            let _ = on.set(id, if part == 1. { p.max.min(1.) } else { p.min + part * (p.max - p.min) });
        }
    }
    on
}

/// Every key, the phrase, and each knob of one instrument, offline.
fn hear(
    library: &omnicoustic::library::Library,
    catalog: &crate::catalog::Catalog,
    id: &str,
    controls: &[crate::window::Ctl],
) -> Heard {
    let mut heard = Heard { id: id.into(), ..Heard::default() };
    let inst = match library.instrument(id) {
        Ok(inst) => inst,
        Err(e) => {
            heard.problems.push(format!("not in the library: {}", e));
            return heard;
        }
    };
    let Some(&name) = inst.preset_names().first() else {
        heard.problems.push("no factory presets".into());
        return heard;
    };
    let base = match inst.patch(name) {
        Ok(p) => p,
        Err(e) => {
            heard.problems.push(format!("its preset does not load: {}", e));
            return heard;
        }
    };
    let player = match inst.play(&base, 48_000) {
        Ok(p) => p,
        Err(e) => {
            heard.problems.push(format!("does not prepare: {}", e));
            return heard;
        }
    };
    for (key, why) in player.skipped() {
        heard.problems.push(format!("key {key} could not be prepared: {why}"));
    }
    if let omnicoustic::Reverb::Unavailable(e) = player.reverb() {
        heard.problems.push(format!("its reverb does not play: {e}"));
    }
    if let Some(e) = player.harp_error() {
        heard.problems.push(format!("its harp does not play: {e}"));
    }
    // What the picture offers has to sound.
    if let Some(entry) = catalog.entries().iter().find(|e| e.id == id) {
        let model = crate::model::build(entry);
        for key in (0..128u8).filter(|k| model.plays(*k) || model.notes[*k as usize]) {
            if !player.keys().contains(&key) {
                heard.problems.push(format!("key {key} is drawn or played but the engine has no such key"));
            }
        }
    }
    // Each key alone, so no ringing can fake a note.
    let levels: Vec<(u8, f64)> = player
        .keys()
        .iter()
        .filter_map(|&key| {
            let score = omnicoustic::Score::new(120.).tail(0.25).note_at(0., 0.25, key, 100).ok()?;
            Some((key, energy(&player.render(&score))))
        })
        .collect();
    heard.keys = levels.len();
    let loudest = levels.iter().map(|l| l.1).fold(0., f64::max);
    for (key, level) in &levels {
        if !level.is_finite() {
            heard.problems.push(format!("key {key} is not a number"));
        } else if *level <= loudest * 10f64.powf(-KEY_RANGE_DB / 10.) {
            heard.problems.push(format!("key {key} is silent"));
        }
    }
    if levels.is_empty() || loudest <= 0. {
        heard.problems.push("no key makes a sound".into());
    }
    // Every preset of the instrument prepares and sounds.
    let every = library.presets(id);
    heard.presets = every.len();
    for name in every {
        let patch = inst.patch(name).map_err(|e| e.to_string());
        // A score's notes play an organ's main keyboard, which a preset may leave without a stop.
        let speaks = patch.as_ref().ok().and_then(|p| p.organ()).is_none_or(|organ| {
            organ
                .keyboards
                .get(crate::console::MAIN_MANUAL)
                .is_some_and(|k| k.slots.iter().any(|s| s.drawn && s.stop.is_some()))
        });
        match patch.and_then(|p| inst.play(&p, 48_000).map_err(|e| e.to_string())) {
            Ok(p) => {
                // Outside what the picture offers, the trial has silent keys too.
                let drawn = catalog.entries().iter().find(|e| e.id == id).map(crate::model::build);
                for (key, why) in p.skipped().iter().filter(|(key, _)| drawn.as_ref().is_some_and(|m| m.plays(*key))) {
                    heard.problems.push(format!("{name}: key {key} could not be prepared: {why}"));
                }
                // Two neighbouring keys: a diatonic harp has no black ones.
                let middle = p.keys().len() / 2;
                let levels: Vec<f64> = p
                    .keys()
                    .iter()
                    .skip(middle)
                    .take(2)
                    .filter_map(|key| {
                        Some(energy(
                            &p.render(&omnicoustic::Score::new(120.).tail(0.25).note_at(0., 0.25, *key, 100).ok()?),
                        ))
                    })
                    .collect();
                if levels.iter().any(|l| !l.is_finite()) || (speaks && !levels.iter().any(|l| *l > 0.)) {
                    heard
                        .problems
                        .push(format!("{name}: the keys around {:?} are silent or not numbers", p.keys().get(middle)));
                }
            }
            Err(e) => heard.problems.push(format!("{name} does not prepare: {e}")),
        }
    }
    let score = phrase();
    let start = Instant::now();
    let plain = player.render(&score);
    heard.speed = (plain.left.len() as f64 / 48_000.) / start.elapsed().as_secs_f64().max(1e-6);
    if plain.left.iter().chain(&plain.right).any(|x| !x.is_finite()) {
        heard.problems.push("the phrase is not finite".into());
    }
    if energy(&plain) <= 0. {
        heard.problems.push("the phrase is silent".into());
    }
    if plain.strike_fallbacks > 0 {
        heard.problems.push(format!("{} strikes fell back to another velocity layer", plain.strike_fallbacks));
    }
    // Each knob, from the preset as it comes, then with what it depends on switched on.
    let on = engaged(&base);
    let mut on_audio = None;
    let mut seen = std::collections::BTreeSet::new();
    let render = |p: &omnicoustic::Patch| -> Result<omnicoustic::Audio, String> {
        Ok(inst.play(p, 48_000).map_err(|e| e.to_string())?.render(&score))
    };
    for ctl in controls {
        if !seen.insert(ctl.id) {
            continue;
        }
        // Not every instrument has every setting; its node leaves those out.
        let Ok(p) = base.parameter(ctl.id) else { continue };
        if !p.min.is_finite() || !p.max.is_finite() {
            continue;
        }
        heard.knob_tests += 1;
        let mut changed = base.clone();
        if changed.set(ctl.id, turned(ctl, &p)).is_err() {
            continue;
        }
        let first = match render(&changed) {
            Ok(a) => change(&plain, &a),
            Err(e) => {
                heard.problems.push(format!("rendering with {} changed: {e}", ctl.id));
                continue;
            }
        };
        if first >= 1e-6 {
            continue;
        }
        if on_audio.is_none() {
            on_audio = render(&on).ok();
        }
        let Some(reference) = &on_audio else { continue };
        let Ok(q) = on.parameter(ctl.id) else { continue };
        let mut changed = on.clone();
        if changed.set(ctl.id, turned(ctl, &q)).is_err() {
            continue;
        }
        match render(&changed) {
            Ok(a) if change(reference, &a) < 1e-6 => {
                heard.silent_knobs.push((ctl.label.to_string(), ctl.id.to_string()));
            }
            Ok(_) => {}
            Err(e) => heard.problems.push(format!("rendering with {} changed: {e}", ctl.id)),
        }
    }
    heard
}

/// Every instrument heard offline, on as many threads as leaves the machine room.
async fn sound_everywhere(d: &mut Driver<'_>, r: &mut Report, quick: bool) {
    let ids: Vec<String> = d.read(|v| v.catalog.entries().iter().map(|e| e.id.clone()).collect());
    let ids: Vec<String> = if quick { ids.into_iter().filter(|i| QUICK.contains(&i.as_str())).collect() } else { ids };
    let total = ids.len();
    let queue = std::sync::Arc::new(std::sync::Mutex::new(ids));
    let (tx, rx) = mpsc::channel();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get() / 2).max(2);
    for _ in 0..threads {
        let (queue, tx) = (queue.clone(), tx.clone());
        std::thread::spawn(move || {
            let library = match omnicoustic::library::Library::open_default() {
                Ok(l) => l,
                Err(e) => {
                    let _ = tx.send(Err(e.to_string()));
                    return;
                }
            };
            let controls = crate::window::all_controls();
            let catalog = crate::catalog::Catalog::load();
            loop {
                let Some(id) = queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pop() else { return };
                let _ = tx.send(Ok(hear(&library, &catalog, &id, &controls)));
            }
        });
    }
    drop(tx);
    let mut done = 0;
    while done < total {
        match rx.try_recv() {
            Ok(Ok(heard)) => {
                done += 1;
                eprintln!(
                    "heard {} ({done}/{total}): {} keys, {} knobs, {} silent, {} problems",
                    heard.id,
                    heard.keys,
                    heard.knob_tests,
                    heard.silent_knobs.len(),
                    heard.problems.len()
                );
                r.instruments += 1;
                r.knob_tests += heard.knob_tests;
                r.keys += heard.keys;
                r.presets += heard.presets;
                for problem in &heard.problems {
                    r.fail("sound", format!("{}: {problem}", heard.id));
                }
                for knob in heard.silent_knobs {
                    r.silent_knobs.entry(knob).or_default().push(heard.id.clone());
                }
                if r.slowest.as_ref().is_none_or(|s| heard.speed < s.1) {
                    r.slowest = Some((heard.id.clone(), heard.speed));
                }
            }
            Ok(Err(e)) => {
                r.fail("sound", format!("the library does not open: {e}"));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                r.fail("sound", format!("only {done} of {total} instruments were heard"));
                return;
            }
            Err(mpsc::TryRecvError::Empty) => d.cx.background_executor().timer(Duration::from_millis(100)).await,
        }
    }
    // A knob no instrument responds to is broken.
    for ((label, id), instruments) in &r.silent_knobs.clone() {
        if instruments.len() == total {
            r.fail("sound", format!("{label} ({id}) changes nothing on any instrument"));
        }
    }
}

/// Playing the instrument by clicking what is played: a key, a string or a bar.
async fn plays_by_click(d: &mut Driver<'_>, r: &mut Report, id: &str) {
    d.update(|v| {
        v.angle = Angle::Keys;
        v.show_section(v.first_section());
        v.graph.show_open(Some(INSTRUMENT_NODE));
    });
    if d.settle_engine().await.is_none() {
        r.fail("playing", format!("{id} does not get ready"));
        return;
    }
    d.frames(40).await;
    let target = d.read(|v| {
        v.shot.as_ref().and_then(|s| {
            let at = |h: &stage::Hit| match h {
                stage::Hit::Face(p, n) | stage::Hit::String(p, n) => (
                    [
                        p.iter().map(|q| q[0]).sum::<f32>() / p.len() as f32,
                        p.iter().map(|q| q[1]).sum::<f32>() / p.len() as f32,
                    ],
                    *n,
                ),
            };
            s.hits.get(s.hits.len() / 2).map(at)
        })
    });
    let Some((c, key)) = target else {
        r.fail("playing", format!("{id} shows nothing to play"));
        return;
    };
    let (p, m) = (point(px(c[0]), px(c[1])), Modifiers::default());
    d.send(PlatformInput::MouseMove(MouseMoveEvent { position: p, pressed_button: None, modifiers: m }));
    d.send(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: p,
        modifiers: m,
        click_count: 1,
        first_mouse: false,
    }));
    let mut loudest = 0f32;
    let mut rang = false;
    for _ in 0..60 {
        d.frames(1).await;
        loudest = loudest.max(d.read(|v| v.level[0].max(v.level[1])));
        rang |= d.read(|v| v.rings.energy.iter().any(|e| *e > 0.));
    }
    if !rang {
        r.fail("playing", format!("{id}: clicking key {key} rings nothing in the picture"));
    }
    if loudest <= 0. {
        r.fail("playing", format!("{id}: clicking key {key} is not heard at the output"));
    }
    d.send(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: p,
        modifiers: m,
        click_count: 1,
    }));
    d.frames(2).await;
    d.update(super::window::Omni::panic_notes);
}

/// The controls the instrument declares, as the preset holds them now.
fn declared(d: &mut Driver<'_>, keep: impl Fn(&Control) -> bool) -> Vec<Control> {
    d.read(|v| v.sound.controls().into_iter().filter(|c| keep(c)).collect())
}
/// A declared control's value.
fn value(d: &mut Driver<'_>, id: ControlId) -> Option<f32> {
    declared(d, |c| c.id == id).first().map(|c| c.value)
}
/// A click flips the switch, and another puts it back.
async fn flips(d: &mut Driver<'_>, r: &mut Report, step: &'static str, switch: &Control) {
    let tag = control_tag(switch.id);
    let before = value(d, switch.id);
    for want in [before.map(|on| 1. - on), before] {
        if !d.click(&tag).await {
            r.fail(step, format!("{} ({tag}) is not on screen", switch.name));
            return;
        }
        if value(d, switch.id) != want {
            r.fail(step, format!("clicking {} ({tag}) leaves it as it was", switch.name));
        }
    }
}
/// The parameter `identifier` has a knob on screen, and dragging it turns it.
async fn turns(d: &mut Driver<'_>, r: &mut Report, step: &'static str, identifier: &str) {
    let now = |d: &mut Driver<'_>| d.read(|v| v.param(identifier).map(|p| (p.value, p.min, p.max)));
    let Some((before, min, max)) = now(d) else {
        r.fail(step, format!("the preset has no setting {identifier}"));
        return;
    };
    let down = before - min > max - before;
    if !d.drag(&format!("knob:{identifier}"), 0., if down { 30. } else { -30. }).await
        || now(d).is_none_or(|after| after.0 == before)
    {
        r.fail(step, format!("dragging the knob of {identifier} does not turn it"));
    }
    d.update(|v| {
        v.edit(identifier, before);
        v.commit();
    });
}
/// The choice `identifier` has a chip on screen; each click goes to its
/// next value and, after the last, back to where it was.
async fn steps(d: &mut Driver<'_>, r: &mut Report, step: &'static str, identifier: &str) {
    let now = |d: &mut Driver<'_>| d.read(|v| v.param(identifier).map(|p| (p.value, p.min, p.max)));
    let Some((before, min, max)) = now(d) else {
        r.fail(step, format!("the preset has no setting {identifier}"));
        return;
    };
    let mut expected = before;
    for _ in 0..=(max - min) as usize {
        expected = crate::window::stepped(expected, (min, max), 1.);
        if !d.click(&format!("choice:{identifier}")).await || now(d).is_none_or(|after| after.0 != expected) {
            r.fail(step, format!("clicking the choice {identifier} does not go to its next value"));
            break;
        }
    }
    d.update(|v| {
        v.edit(identifier, before);
        v.commit();
    });
}

/// The control touched last shows its own settings, each a knob that turns.
async fn own_settings(d: &mut Driver<'_>, r: &mut Report, step: &'static str, control: &Control) {
    if control.settings.is_empty() {
        r.fail(step, format!("{} declares no settings of its own", control.name));
    }
    for setting in &control.settings {
        turns(d, r, step, setting.parameter).await;
    }
}

/// An organ's console: every stop, coupler and tremulant is a switch the
/// preset keeps, the pedals are knobs, and a stop drawn is heard at once
/// where none was.
async fn organ_console(d: &mut Driver<'_>, r: &mut Report) {
    use crate::console::KEYBOARDS;
    use omnicoustic::Place;
    let organ = d.read(|v| v.catalog.entries().iter().position(|e| e.shape == crate::catalog::Shape::PipeOrgan));
    let Some(index) = organ else { return };
    d.update(|v| {
        reset(v, None);
        v.pick(index);
    });
    // Nothing but pipes: without the key noises and the room, silence is silence.
    d.settle_engine().await;
    d.update(|v| {
        v.edit("noise_volume", -96.);
        v.edit("reverb_switch", 0.);
        v.commit();
    });
    d.frames(3).await;
    if d.settle_engine().await.is_none() || d.read(|v| v.sound.organ().is_none()) {
        r.fail("console", "the organ does not get ready".into());
        return;
    }
    // The MIDI node chooses how devices play the keyboards; an organ
    // comes in with every channel on its main keyboard.
    d.update(|v| v.graph.show_open(Some(MIDI_NODE)));
    d.frames(6).await;
    if d.read(Omni::mapping) != 0 {
        r.fail("console", "the organ does not come in played by one keyboard".into());
    }
    for index in [1, 2, 0] {
        if !d.click(&format!("midi:mapping:{index}")).await || d.read(Omni::mapping) != index {
            r.fail("console", format!("the MIDI node does not choose {}", crate::console::MAPPINGS[index]));
        }
    }
    check_here(d, r, "organ · MIDI").await;
    d.update(|v| v.graph.show_open(Some(INSTRUMENT_NODE)));
    d.frames(6).await;
    let slots = |d: &mut Driver<'_>, keyboard: usize| declared(d, |c| c.place == Place::Keyboard(keyboard));
    for (keyboard, name) in KEYBOARDS.iter().enumerate() {
        if !d.click(&format!("tab:{name}")).await {
            r.fail("console", format!("the organ has no section {name}"));
            continue;
        }
        d.frames(4).await;
        if d.read(|v| (v.keyboard(), v.section())) != (Some(keyboard), Section::Organ(OrganTab::Keyboard(keyboard))) {
            r.fail("console", format!("choosing {name} does not make it the keyboard played"));
        }
        check_here(d, r, &format!("organ · {name}")).await;
        let stops = slots(d, keyboard);
        for switch in &stops {
            flips(d, r, "console", switch).await;
        }
        // The last stop clicked is the one voiced; the keyboard's division is beside it.
        if let Some(last) = stops.last() {
            own_settings(d, r, "console", last).await;
        }
        for part in ["gain", "presence"] {
            turns(d, r, "console", &format!("keyboard_{keyboard}_{part}")).await;
        }
    }
    d.click("tab:Console").await;
    d.frames(4).await;
    check_here(d, r, "organ · Console").await;
    let on_panel = |c: &Control| matches!(c.place, Place::Group(_));
    let switches = declared(d, |c| on_panel(c) && c.kind == ControlKind::Switch);
    for switch in &switches {
        flips(d, r, "console", switch).await;
        if !switch.settings.is_empty() {
            own_settings(d, r, "console", switch).await;
        }
    }
    for pedal in declared(d, |c| on_panel(c) && c.kind != ControlKind::Switch) {
        let tag = control_tag(pedal.id);
        // An open box closes downwards; the crescendo at rest opens upwards.
        let up = pedal.value < 0.5;
        if !d.drag(&tag, 0., if up { -40. } else { 40. }).await || value(d, pedal.id) == Some(pedal.value) {
            r.fail("console", format!("dragging {} ({tag}) does not move it", pedal.name));
        }
        d.update(|v| v.set_control(pedal.id, pedal.value));
    }
    // Heard: with nothing drawn or coupled a held key is silent and lights
    // no pipe; drawing one stop sounds it and lights it, at once.
    for switch in &switches {
        if value(d, switch.id) == Some(1.) {
            d.update(|v| v.set_control(switch.id, 0.));
        }
    }
    d.click(&format!("tab:{}", KEYBOARDS[1])).await;
    d.frames(4).await;
    let stops = slots(d, 1);
    for stop in &stops {
        if stop.on() {
            d.click(&control_tag(stop.id)).await;
        }
    }
    // What sounded until now dies away first.
    d.frames(90).await;
    d.update(|v| v.note_on(60, 0.8));
    d.frames(45).await;
    let (level, lit) = d.read(|v| (v.level[0].max(v.level[1]), v.rings.energy[60]));
    if level > 0. || lit > 0. {
        r.fail("console", format!("a key with no stop drawn sounds (level {level}) or lights its pipe ({lit})"));
    }
    if let Some(stop) = stops.first() {
        d.click(&control_tag(stop.id)).await;
        d.frames(45).await;
        let (level, lit) = d.read(|v| (v.level[0].max(v.level[1]), v.rings.energy[60]));
        if level <= 0. || lit <= 0. {
            r.fail("console", format!("drawing {} under a held key: level {level}, its pipe lit {lit}", stop.name));
        }
    } else {
        r.fail("console", "the first manual has no stops".into());
    }
    d.update(|v| {
        reset(v, None);
        v.pick(0);
    });
    d.settle_engine().await;
}

/// A violin's sections: each opens with its knobs, which turn, and its
/// choices, which step; the player's bodies are switches, of which one is
/// always on; and
/// a held key sounds for as long as it is held, louder with the expression.
async fn violin_sections(d: &mut Driver<'_>, r: &mut Report) {
    const STEP: &str = "violin";
    let violin = d.read(|v| v.catalog.entries().iter().position(|e| e.shape == crate::catalog::Shape::Violin));
    let Some(index) = violin else { return };
    d.update(|v| {
        reset(v, None);
        v.pick(index);
    });
    if d.settle_engine().await.is_none() || d.read(|v| v.sound.patch().and_then(|p| p.violin()).is_none()) {
        r.fail(STEP, "the violin does not get ready".into());
        return;
    }
    // Nothing but the instrument: without the room, silence is silence.
    d.update(|v| {
        v.edit("reverb_switch", 0.);
        v.commit();
    });
    d.frames(3).await;
    d.settle_engine().await;
    d.update(|v| v.graph.show_open(Some(INSTRUMENT_NODE)));
    d.frames(6).await;
    let sections = d.read(|v| v.sections().to_vec());
    for section in sections {
        let title = section.title();
        if !d.click(&format!("tab:{title}")).await || d.read(Omni::section) != section {
            r.fail(STEP, format!("the violin has no section {title}"));
            continue;
        }
        d.frames(4).await;
        check_here(d, r, &format!("violin · {title}")).await;
        for control in section.controls() {
            match control.form {
                Form::Knob => turns(d, r, STEP, control.id).await,
                Form::Choice => steps(d, r, STEP, control.id).await,
                Form::Switch => {}
            }
        }
    }
    d.click("tab:Player").await;
    d.frames(4).await;
    let bodies = declared(d, |c| c.kind == ControlKind::Switch);
    if bodies.len() < 2 || bodies.iter().filter(|c| c.on()).count() != 1 {
        r.fail(STEP, format!("the violin shows {} bodies, not one of them chosen", bodies.len()));
    }
    // Each body clicked becomes the one chosen; clicking it again leaves it.
    for body in bodies.iter().chain(bodies.first()) {
        let tag = control_tag(body.id);
        for _ in 0..2 {
            if !d.click(&tag).await {
                r.fail(STEP, format!("the body {} ({tag}) is not on screen", body.name));
            }
            let chosen: Vec<String> =
                declared(d, |c| c.kind == ControlKind::Switch && c.on()).into_iter().map(|c| c.name).collect();
            if chosen != [body.name.clone()] {
                r.fail(STEP, format!("clicking the body {} leaves {chosen:?} chosen", body.name));
            }
        }
    }
    // Heard: a held key goes on sounding and swings its string; with the
    // expression up it is louder; released, it stops.
    d.frames(60).await;
    d.update(|v| v.note_on(69, 0.7));
    d.frames(120).await;
    let (held, swinging) = d.read(|v| (v.level[0].max(v.level[1]), v.rings.energy[69]));
    if held <= 0. || swinging <= 0. {
        r.fail(STEP, format!("a held key after two seconds: level {held}, its string swinging {swinging}"));
    }
    // The expression is a control: it plays at once, under the held key.
    if let Some(expression) = d.read(|v| v.param("expression").map(|p| p.value)) {
        d.update(|v| v.edit("expression", 1.));
        d.frames(60).await;
        let loud = d.read(|v| v.level[0].max(v.level[1]));
        if loud <= held {
            r.fail(STEP, format!("the expression turned up under a held key: level {held} to {loud}"));
        }
        d.update(|v| v.edit("expression", expression));
    } else {
        r.fail(STEP, "the violin has no expression".into());
    }
    d.update(|v| v.note_off(69));
    d.frames(120).await;
    let after = d.read(|v| v.level[0].max(v.level[1]));
    if after >= held * 0.25 {
        r.fail(STEP, format!("two seconds after the key's release: level {held} to {after}"));
    }
    d.update(|v| {
        reset(v, None);
        v.pick(0);
    });
    d.settle_engine().await;
}

/// Whether the deck's bottom edge shows anything but itself: the instrument must stop at it.
fn shows_through(d: &mut Driver<'_>) -> Option<[f32; 4]> {
    let deck = rect(&d.rect("deck")?);
    let (img, k) = d.image()?;
    let y = ((deck[1] + deck[3] - 5.) * k) as u32;
    let (x0, x1) = (((deck[0] + 20.) * k) as u32, ((deck[0] + deck[2] - 20.) * k) as u32);
    let (mut lo, mut hi) = ([255u8; 3], [0u8; 3]);
    for x in x0..x1.min(img.width()) {
        let c = img.get_pixel(x, y.min(img.height() - 1)).0;
        (0..3).for_each(|i| {
            lo[i] = lo[i].min(c[i]);
            hi[i] = hi[i].max(c[i]);
        });
    }
    (0..3).any(|i| hi[i] - lo[i] > 6).then_some(deck)
}

/// The layout rules where the window is now; a picture only when they fail.
async fn check_here(d: &mut Driver<'_>, r: &mut Report, label: &str) {
    let fails = layout_failures(d);
    if fails.is_empty() {
        return;
    }
    for (what, _) in &fails {
        r.fail("layout", format!("{label}: {what}"));
    }
    let marks: Vec<[f32; 4]> = fails.iter().flat_map(|f| f.1.clone()).collect();
    let file =
        format!("fail-{}.png", label.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect::<String>())
            .to_lowercase();
    if let Some(f) = d.picture(&file, &marks) {
        r.gallery.push((label.to_string(), f, fails.into_iter().map(|f| f.0).collect()));
    }
}

/// Every instrument, angle and window size: layout rules, and a picture of each main view.
async fn sweep(d: &mut Driver<'_>, r: &mut Report, depth: Depth) {
    let ids: Vec<String> = d.read(|v| v.catalog.entries().iter().map(|e| e.id.clone()).collect());
    let (kept, sizes): (Option<&[&str]>, &[(f32, f32)]) = match depth {
        Depth::Smoke => (Some(&SMOKE), &SIZES[..1]),
        Depth::Quick => (Some(&QUICK), &SIZES[..2]),
        Depth::Full => (None, &SIZES),
    };
    let ids: Vec<String> = ids.into_iter().filter(|i| kept.is_none_or(|k| k.contains(&i.as_str()))).collect();
    for (si, (w, h)) in sizes.iter().enumerate() {
        d.resize(*w, *h).await;
        for id in &ids {
            let index = d.read(|v| v.catalog.index(id)).expect("catalogue id");
            d.update(|v| {
                reset(v, None);
                v.pick(index);
            });
            if si == 0 {
                plays_by_click(d, r, id).await;
            }
            d.update(|v| reset(v, None));
            let off = d.read(nodes_off_line);
            if !off.is_empty() {
                r.fail("nodes", format!("before {id} at {w}×{h}: {off:?} have moved off the chain's line"));
            }
            // The instrument's own sections, and its microphones if it has that node.
            let (first, tabs, has_mics) = d.read(|v| (v.first_section(), v.sections(), v.chain().contains(&MICS_NODE)));
            let views = [
                ("graph", (None, Angle::Keys, first)),
                ("keys", (Some(INSTRUMENT_NODE), Angle::Keys, first)),
                ("inside", (Some(INSTRUMENT_NODE), Angle::Inside, first)),
                ("mics", (Some(MICS_NODE), Angle::Keys, first)),
            ];
            for (name, here) in views.into_iter().filter(|(_, here)| has_mics || here.0 != Some(MICS_NODE)) {
                d.update(|v| {
                    v.angle = here.1;
                    v.show_section(here.2);
                    v.graph.show_open(here.0);
                });
                d.frames(45).await;
                let mut fails = layout_failures(d);
                if here.0 == Some(INSTRUMENT_NODE)
                    && let Some(deck) = shows_through(d)
                {
                    fails.push(("the instrument shows through the deck".to_string(), vec![deck]));
                }
                let label = format!("{id} · {name} · {w}×{h}");
                for (what, _) in &fails {
                    r.fail("layout", format!("{label}: {what}"));
                }
                let marks: Vec<[f32; 4]> = fails.iter().flat_map(|f| f.1.clone()).collect();
                let file = format!("{id}-{name}-{w}x{h}.png").to_lowercase();
                if let Some(f) = d.picture(&file, &marks) {
                    r.gallery.push((label, f, fails.into_iter().map(|f| f.0).collect()));
                }
            }
            // What is left of the instrument: rules only, unless one fails.
            let others: Vec<usize> =
                d.read(|v| v.chain().into_iter().filter(|n| ![INSTRUMENT_NODE, MICS_NODE].contains(n)).collect());
            let mut rest: Vec<(String, Place)> =
                others.into_iter().map(|n| (format!("node {n}"), (Some(n), Angle::Keys, first))).collect();
            let more = tabs.iter().filter(|t| **t != first);
            rest.extend(more.map(|t| (format!("tab {}", t.title()), (Some(INSTRUMENT_NODE), Angle::Keys, *t))));
            for (name, here) in rest {
                d.update(|v| {
                    v.angle = here.1;
                    v.show_section(here.2);
                    v.graph.show_open(here.0);
                });
                d.frames(4).await;
                check_here(d, r, &format!("{id} · {name} · {w}×{h}")).await;
            }
            for t in Technique::ALL.into_iter().filter(|_| has_mics) {
                d.update(|v| v.graph.show_open(Some(MICS_NODE)));
                d.frames(3).await;
                d.click(&format!("tech:{}", t.title())).await;
                d.frames(3).await;
                check_here(d, r, &format!("{id} · mics {} · {w}×{h}", t.title())).await;
            }
        }
        // Popovers and tabs at this size, on the first instrument.
        d.update(|v| {
            reset(v, None);
            v.pick(0);
        });
        d.settle_engine().await;
        let baseline = d.read(|v| v.sound.preset().cloned());
        // Every effect type, small and open, and the fullest chain the graph can hold.
        for effect in &omnicoustic::EFFECT_TYPES {
            for (view, node) in [("small", None), ("open", Some(FX_NODE))] {
                d.update(|v| {
                    go(v, place(node), baseline.as_ref());
                    for slot in 0..omnicoustic::EFFECT_SLOTS {
                        v.sound.edit_effects(|p| p.set_effect(slot, if slot == 0 { Some(effect) } else { None }));
                    }
                    v.commit();
                });
                d.frames(12).await;
                let label = format!("{} {view} · {w}×{h}", effect.name);
                let fails = layout_failures(d);
                for (what, _) in &fails {
                    r.fail("layout", format!("{label}: {what}"));
                }
                let marks: Vec<[f32; 4]> = fails.iter().flat_map(|f| f.1.clone()).collect();
                let file = format!("effect-{}-{view}-{w}x{h}.png", effect.name.replace(' ', "")).to_lowercase();
                if let Some(f) = d.picture(&file, &marks) {
                    r.gallery.push((label, f, fails.into_iter().map(|f| f.0).collect()));
                }
            }
        }
        d.update(|v| {
            go(v, place(None), baseline.as_ref());
            let equalizer = omnicoustic::EFFECT_TYPES.iter().find(|e| e.name == "Equalizer");
            for slot in 0..omnicoustic::EFFECT_SLOTS {
                v.sound.edit_effects(|p| p.set_effect(slot, equalizer));
            }
            v.edit("bounce_switch", 1.);
            v.edit("nfx_vibrato", 0.5);
            v.commit();
        });
        d.frames(20).await;
        let fails = layout_failures(d);
        let label = format!("fullest chain · {w}×{h}");
        for (what, _) in &fails {
            r.fail("layout", format!("{label}: {what}"));
        }
        let marks: Vec<[f32; 4]> = fails.iter().flat_map(|f| f.1.clone()).collect();
        if let Some(f) = d.picture(&format!("fullest-{w}x{h}.png"), &marks) {
            r.gallery.push((label, f, fails.into_iter().map(|f| f.0).collect()));
        }
        d.update(|v| reset(v, baseline.as_ref()));
        for (name, node, set) in [
            ("library", None, 0),
            ("help", None, 1),
            ("addmenu", None, 5),
            ("micmenu", Some(MICS_NODE), 2),
            ("body", Some(INSTRUMENT_NODE), 3),
            ("midi", Some(MIDI_NODE), 4),
            ("reverb", Some(REVERB_NODE), 4),
            ("effect", Some(FX_NODE), 4),
            ("output", Some(OUTPUT_NODE), 4),
        ] {
            d.update(|v| {
                reset(v, None);
                v.graph.show_open(node);
                match set {
                    0 => v.popover = Popover::Library,
                    1 => v.popover = Popover::Help,
                    2 => v.popover = Popover::MicModels(0),
                    3 => v.show_section(Section::Keyed(Tab::Body)),
                    5 => v.open_add_menu(point(px(300.), px(200.)), None),
                    _ => {}
                }
            });
            d.frames(45).await;
            let fails = layout_failures(d);
            let label = format!("{name} · {w}×{h}");
            for (what, _) in &fails {
                r.fail("layout", format!("{label}: {what}"));
            }
            let marks: Vec<[f32; 4]> = fails.iter().flat_map(|f| f.1.clone()).collect();
            if let Some(f) = d.picture(&format!("{name}-{w}x{h}.png"), &marks) {
                r.gallery.push((label, f, fails.into_iter().map(|f| f.0).collect()));
            }
        }
    }
    d.update(|v| reset(v, None));
}

fn write(out: &Path, r: &Report) {
    let mut md = String::new();
    let _ = writeln!(
        md,
        "# Omnicoustic self-check\n\n{} failures, {} settings and {} knobs changed nothing somewhere.\n",
        r.failures.len(),
        r.inert.len(),
        r.silent_knobs.len()
    );
    for n in &r.notes {
        let _ = writeln!(md, "- {n}");
    }
    let mut seen = std::collections::BTreeSet::new();
    for area in r.failures.iter().map(|f| f.0.as_str()) {
        if !seen.insert(area) {
            continue;
        }
        let _ = writeln!(md, "\n## Failures: {area}\n");
        for (_, what) in r.failures.iter().filter(|f| f.0 == area) {
            let _ = writeln!(md, "- {what}");
        }
    }
    if r.instruments > 0 {
        let _ = writeln!(
            md,
            "\n## Sound\n\n{} instruments heard: {} keys one by one, {} knob tests, {} presets.",
            r.instruments, r.keys, r.knob_tests, r.presets
        );
        if let Some((id, speed)) = &r.slowest {
            let _ = writeln!(md, "Slowest phrase: {id}, {speed:.1} times real time on one thread of a loaded machine.");
        }
    }
    if !r.steps.is_empty() {
        let _ = writeln!(
            md,
            "\n## What each step cost the audio device\n\n| Step | Seconds | Underruns | Slowest block (ms of 10.7) |\n|---|---|---|---|"
        );
        for (name, seconds, cost, slowest) in &r.steps {
            let _ = writeln!(md, "| {name} | {seconds:.0} | {cost} | {slowest:.1} |");
        }
    }
    if !r.inert.is_empty() {
        let _ = writeln!(md, "\n## Settings that changed nothing\n");
        for i in &r.inert {
            let _ = writeln!(md, "- {i}");
        }
    }
    if !r.silent_knobs.is_empty() {
        let _ = writeln!(md, "\n## Knobs that changed nothing, even with what they depend on switched on\n");
        let mut knobs: Vec<_> = r.silent_knobs.iter().collect();
        knobs.sort_by_key(|(_, instruments)| std::cmp::Reverse(instruments.len()));
        for ((label, id), instruments) in knobs {
            let _ = writeln!(
                md,
                "- {label} ({id}), {} of {}: {}",
                instruments.len(),
                r.instruments,
                instruments.join(", ")
            );
        }
    }
    let _ = std::fs::write(out.join("report.md"), md);
    let mut html = String::from(
        "<!doctype html><meta charset=utf-8><title>Omnicoustic self-check</title><style>body{background:#0E0F12;color:#ECEDEF;font:13px system-ui;margin:16px}figure{display:inline-block;width:440px;margin:6px;vertical-align:top}img{width:100%;border:1px solid #333;border-radius:6px}figcaption{padding:4px 0}.bad{color:#FF8080}</style>",
    );
    let _ = write!(html, "<h1>Self-check</h1><p>{} failures. See report.md.</p>", r.failures.len());
    let mut items: Vec<&(String, String, Vec<String>)> = r.gallery.iter().collect();
    items.sort_by_key(|g| g.2.is_empty());
    for (label, file, fails) in items {
        let _ = write!(
            html,
            "<figure><img src=\"{file}\" loading=lazy><figcaption>{label}{}</figcaption></figure>",
            fails.iter().map(|f| format!("<div class=bad>{f}</div>")).collect::<String>()
        );
    }
    let _ = std::fs::write(out.join("index.html"), html);
    // Contact sheets, nine pictures each, failures first: a whole run at a glance.
    let pictures: Vec<&str> = r
        .gallery
        .iter()
        .filter(|g| !g.2.is_empty())
        .chain(r.gallery.iter().filter(|g| g.2.is_empty()))
        .map(|g| g.1.as_str())
        .collect();
    for (n, chunk) in pictures.chunks(9).enumerate() {
        let (cw, ch) = (600u32, 434u32);
        let mut sheet = image::RgbaImage::from_pixel(cw * 3, ch * 3, image::Rgba([14, 15, 18, 255]));
        for (i, file) in chunk.iter().enumerate() {
            if let Ok(img) = image::open(out.join(file)) {
                let small =
                    image::imageops::resize(&img.to_rgba8(), cw - 6, ch - 6, image::imageops::FilterType::Triangle);
                image::imageops::overlay(
                    &mut sheet,
                    &small,
                    ((i as u32 % 3) * cw + 3) as i64,
                    ((i as u32 / 3) * ch + 3) as i64,
                );
            }
        }
        let _ = sheet.save(out.join(format!("sheet-{:02}.png", n + 1)));
    }
}
