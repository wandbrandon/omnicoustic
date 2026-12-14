//! A small macOS host for the app's window: loads the built bundles the way a
//! DAW does, opens editors inside views of its own placed away from the
//! window's corner, and sends them real mouse and key events. It checks that
//! knobs reach the engine and the host's parameters, that a search keeps the
//! keyboard, that other keys reach the host, that what the window and the host
//! play both sound, and that several instances and several copies of the
//! plugin live together and can close and reopen.
//!
//!   scripts/plugin/install.sh --build-only
//!   cargo run --release -p omnicoustic-plugin --example embed_host -- OUT_DIR
#![allow(deprecated, unexpected_cfgs, reason = "the objc and cocoa crates' macros and bindings")]

use clack_extensions::gui::{GuiApiType, GuiConfiguration, PluginGui, Window as ClapWindow};
use clack_extensions::params::PluginParams;
use clack_host::events::event_types::{NoteOffEvent, NoteOnEvent};
use clack_host::events::{Match, Pckn};
use clack_host::prelude::*;
use cocoa::appkit::{
    NSApp, NSApplication, NSApplicationActivationPolicyRegular, NSBackingStoreBuffered, NSEvent, NSEventModifierFlags,
    NSEventType, NSView, NSWindow, NSWindowStyleMask,
};
use cocoa::base::{NO, YES, id, nil};
use cocoa::foundation::{NSAutoreleasePool, NSPoint, NSRect, NSSize, NSString};
use objc::declare::ClassDecl;
use objc::runtime::{Class, Object, Sel};
use objc::{class, msg_send, sel, sel_impl};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

const PLUGIN_ID: &std::ffi::CStr = c"audio.omnicoustic.omnicoustic";
const HARDNESS: ClapId = ClapId::new(3);
const INSTRUMENT: ClapId = ClapId::new(1);
const BLOCK: u32 = 512;

/// The editor's view sits this far from its window's bottom-left corner.
const OFFSET: (f64, f64) = (40., 30.);
const SIZE: (f64, f64) = (1200., 820.);

/// A spot in the panel with no control, on the title bar.
const EMPTY_SPOT: (f64, f64) = (700., 26.);

/// Where panel `number` last logged a control, from its top left.
fn place(log: &Path, number: u32, name: &str) -> (f64, f64) {
    let logged = std::fs::read_to_string(log).unwrap_or_default();
    let prefix = format!("panel {number}: place {name} = ");
    let line = logged
        .lines()
        .rev()
        .find_map(|l| l.strip_prefix(&prefix))
        .unwrap_or_else(|| panic!("panel {number} never placed {name}"));
    let (x, y) = line.split_once(", ").expect("x, y");
    (x.parse().expect("x"), y.parse().expect("y"))
}

/// The newest panel's number.
fn newest_panel(log: &Path) -> u32 {
    let logged = std::fs::read_to_string(log).unwrap_or_default();
    logged
        .lines()
        .rev()
        .find_map(|l| l.strip_suffix(": open")?.strip_prefix("panel ")?.parse().ok())
        .expect("a panel opened")
}

static KEYS_DOWN_AT_HOST: AtomicU32 = AtomicU32::new(0);
static KEYS_UP_AT_HOST: AtomicU32 = AtomicU32::new(0);

extern "C" fn host_key_down(_: &Object, _: Sel, _: id) {
    KEYS_DOWN_AT_HOST.fetch_add(1, Ordering::Relaxed);
}

extern "C" fn host_key_up(_: &Object, _: Sel, _: id) {
    KEYS_UP_AT_HOST.fetch_add(1, Ordering::Relaxed);
}

/// A view that counts the keys reaching it: what a DAW's window would get.
fn host_view_class() -> &'static Class {
    let mut decl = ClassDecl::new("EmbedHostView", class!(NSView)).expect("the class");
    unsafe {
        decl.add_method(sel!(keyDown:), host_key_down as extern "C" fn(&Object, Sel, id));
        decl.add_method(sel!(keyUp:), host_key_up as extern "C" fn(&Object, Sel, id));
    }
    decl.register()
}

struct TestHost;
struct TestShared;
struct TestMainThread;

impl HostHandlers for TestHost {
    type Shared<'a> = TestShared;
    type MainThread<'a> = TestMainThread;
    type AudioProcessor<'a> = ();
}

impl SharedHandler<'_> for TestShared {
    fn request_restart(&self) {}
    fn request_process(&self) {}
    fn request_callback(&self) {}
}

impl MainThreadHandler<'_> for TestMainThread {}

/// Lets the host's run loop go, as a DAW's does between events.
fn pump(seconds: f64) {
    let until = Instant::now() + Duration::from_secs_f64(seconds);
    unsafe {
        let app = NSApp();
        while Instant::now() < until {
            let pool = NSAutoreleasePool::new(nil);
            let date: id = msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: 0.005f64];
            let mode = NSString::alloc(nil).init_str("kCFRunLoopDefaultMode");
            let event: id = msg_send![app, nextEventMatchingMask: u64::MAX untilDate: date inMode: mode dequeue: YES];
            if event != nil {
                let () = msg_send![app, sendEvent: event];
            }
            let () = msg_send![pool, drain];
        }
    }
}

/// A window with a view for one editor.
struct HostWindow {
    window: id,
    view: id,
}

impl HostWindow {
    fn new(title: &str, x: f64, y: f64) -> Self {
        unsafe {
            static CLASS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            let class = *CLASS.get_or_init(|| host_view_class() as *const Class as usize) as *const Class;
            let frame = NSRect::new(NSPoint::new(x, y), NSSize::new(SIZE.0 + 2. * OFFSET.0, SIZE.1 + 2. * OFFSET.1));
            let window = NSWindow::alloc(nil).initWithContentRect_styleMask_backing_defer_(
                frame,
                NSWindowStyleMask::NSTitledWindowMask,
                NSBackingStoreBuffered,
                NO,
            );
            window.setTitle_(NSString::alloc(nil).init_str(title));
            let view: id = msg_send![class, alloc];
            let view = view.initWithFrame_(NSRect::new(NSPoint::new(OFFSET.0, OFFSET.1), NSSize::new(SIZE.0, SIZE.1)));
            window.contentView().addSubview_(view);
            window.makeKeyAndOrderFront_(nil);
            HostWindow { window, view }
        }
    }

    fn at(&self, panel: (f64, f64)) -> NSPoint {
        NSPoint::new(OFFSET.0 + panel.0, OFFSET.1 + SIZE.1 - panel.1)
    }

    fn mouse(&self, kind: NSEventType, panel: (f64, f64), clicks: i64) {
        unsafe {
            let number: i64 = msg_send![self.window, windowNumber];
            let event: id = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure_(
                nil,
                kind,
                self.at(panel),
                NSEventModifierFlags::empty(),
                0.,
                number,
                nil,
                0,
                clicks,
                1.0,
            );
            let () = msg_send![self.window, sendEvent: event];
        }
        pump(0.03);
    }

    fn click(&self, panel: (f64, f64)) {
        self.mouse(NSEventType::NSLeftMouseDown, panel, 1);
        self.mouse(NSEventType::NSLeftMouseUp, panel, 1);
        pump(0.1);
    }

    /// Drags `by` points upward from `panel`, in steps as a hand does.
    fn drag_up(&self, panel: (f64, f64), by: f64) {
        self.mouse(NSEventType::NSLeftMouseDown, panel, 1);
        for step in 1..=10 {
            self.mouse(NSEventType::NSLeftMouseDragged, (panel.0, panel.1 - by * step as f64 / 10.), 1);
        }
        self.mouse(NSEventType::NSLeftMouseUp, (panel.0, panel.1 - by), 1);
        pump(0.1);
    }

    /// Drags from one spot to another, in steps as a hand does.
    fn drag(&self, from: (f64, f64), to: (f64, f64)) {
        self.mouse(NSEventType::NSLeftMouseDown, from, 1);
        for step in 1..=10 {
            let k = step as f64 / 10.;
            self.mouse(
                NSEventType::NSLeftMouseDragged,
                (from.0 + (to.0 - from.0) * k, from.1 + (to.1 - from.1) * k),
                1,
            );
        }
        self.mouse(NSEventType::NSLeftMouseUp, to, 1);
        pump(0.1);
    }

    /// Scrolls the wheel with the pointer at `panel`, `lines` upward.
    fn scroll(&self, panel: (f64, f64), lines: i32) {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGEventCreateScrollWheelEvent(
                source: *const std::ffi::c_void,
                units: u32,
                count: u32,
                first: i32,
                ...
            ) -> *mut std::ffi::c_void;
            fn CGEventSetLocation(event: *mut std::ffi::c_void, at: NSPoint);
        }
        unsafe {
            let event = CGEventCreateScrollWheelEvent(std::ptr::null(), 1, 1, lines);
            let screen: id = msg_send![self.window, screen];
            let screen_frame: NSRect = msg_send![screen, frame];
            let at = self.at(panel);
            // A wheel event made here belongs to no window, so AppKit gives its
            // screen position as its place in the window. Global coordinates
            // count down from the top of the main screen.
            CGEventSetLocation(event, NSPoint::new(at.x, screen_frame.size.height - at.y));
            let event: id = msg_send![class!(NSEvent), eventWithCGEvent: event];
            let () = msg_send![self.window, sendEvent: event];
        }
        pump(0.1);
    }

    fn key(&self, text: &str, code: u16) {
        unsafe {
            let number: i64 = msg_send![self.window, windowNumber];
            let characters = NSString::alloc(nil).init_str(text);
            for down in [true, false] {
                let kind = if down { NSEventType::NSKeyDown } else { NSEventType::NSKeyUp };
                let event: id = msg_send![class!(NSEvent), keyEventWithType: kind location: NSPoint::new(0., 0.) modifierFlags: NSEventModifierFlags::empty() timestamp: 0f64 windowNumber: number context: nil characters: characters charactersIgnoringModifiers: characters isARepeat: NO keyCode: code];
                let () = msg_send![self.window, sendEvent: event];
                pump(0.02);
            }
        }
    }

    fn picture(&self, out: &Path) {
        let number: i64 = unsafe { msg_send![self.window, windowNumber] };
        let status =
            std::process::Command::new("screencapture").args(["-o", "-x", &format!("-l{number}")]).arg(out).status();
        println!(
            "  picture {} ({})",
            out.display(),
            if status.is_ok_and(|s| s.success()) { "saved" } else { "failed" }
        );
    }

    fn close(self) {
        unsafe {
            let () = msg_send![self.window, orderOut: nil];
        }
    }
}

/// One instance of the plugin, with its editor when open.
struct Instance {
    instance: PluginInstance<TestHost>,
    open: bool,
}

impl Instance {
    fn new(entry: &PluginEntry) -> Self {
        let info = HostInfo::new("embed_host", "Omnicoustic", "", "0").expect("host info");
        Instance {
            instance: PluginInstance::<TestHost>::new(|_| TestShared, |_| TestMainThread, entry, PLUGIN_ID, &info)
                .expect("the plugin instantiates"),
            open: false,
        }
    }

    fn open(&mut self, parent: &HostWindow) {
        let start = Instant::now();
        let gui: PluginGui = self.instance.plugin_handle().get_extension().expect("the plugin has a GUI");
        let handle = self.instance.plugin_handle();
        gui.create(
            &handle,
            GuiConfiguration {
                api_type: GuiApiType::default_for_current_platform().expect("an API"),
                is_floating: false,
            },
        )
        .expect("create");
        // Safety: the view outlives the editor, which is destroyed first.
        unsafe { gui.set_parent(&handle, ClapWindow::from_cocoa_nsview(parent.view as *mut _)).expect("set_parent") };
        gui.show(&handle).expect("show");
        self.open = true;
        println!("  editor open in {:?}", start.elapsed());
    }

    fn close(&mut self) {
        let gui: PluginGui = self.instance.plugin_handle().get_extension().expect("the plugin has a GUI");
        let handle = self.instance.plugin_handle();
        gui.hide(&handle).expect("hide");
        gui.destroy(&handle);
        self.open = false;
    }

    fn param(&mut self, id: ClapId) -> f64 {
        let params: PluginParams = self.instance.plugin_handle().get_extension().expect("the plugin has parameters");
        params.get_value(&self.instance.plugin_handle(), id).expect("a value")
    }
}

/// `getrusage`'s times as seconds, with the rest of its fields skipped over.
#[repr(C)]
struct Rusage {
    user_s: i64,
    user_us: i32,
    system_s: i64,
    system_us: i32,
    max_rss: i64,
    rest: [i64; 13],
}

#[expect(non_camel_case_types, reason = "the C struct's own name")]
struct libc_rusage {
    user: f64,
    system: f64,
    max_rss: i64,
}

unsafe fn getrusage(who: i32, out: &mut libc_rusage) {
    unsafe {
        unsafe extern "C" {
            #[link_name = "getrusage"]
            fn c_getrusage(who: i32, usage: *mut Rusage) -> i32;
        }
        let mut usage: Rusage = std::mem::zeroed();
        c_getrusage(who, &mut usage);
        *out = libc_rusage {
            user: usage.user_s as f64 + usage.user_us as f64 / 1e6,
            system: usage.system_s as f64 + usage.system_us as f64 / 1e6,
            max_rss: usage.max_rss,
        };
    }
}

/// The newest frame rate logged, with the window above every other app's:
/// macOS slows the drawing of a window other windows cover.
/// What the panel costs with nothing happening, on top of everything.
fn cost_at_rest(window: &HostWindow) {
    unsafe {
        // NSFloatingWindowLevel, then back to normal.
        let () = msg_send![window.window, setLevel: 3i64];
        // CPU time over the wait, by the kernel's count, and memory in use.
        let usage = || {
            let mut info: libc_rusage = std::mem::zeroed();
            getrusage(0, &mut info);
            (info.user + info.system, info.max_rss)
        };
        let (before, _) = usage();
        pump(3.2);
        let (after, rss) = usage();
        println!("  CPU {:.1}% of one core, {} MB at most", (after - before) / 3.2 * 100., rss / (1024 * 1024));
        let () = msg_send![window.window, setLevel: 0i64];
    }
}

/// Waits for the panel to place a control whose name starts with `name`, as
/// it does once the preset has come. Needs an unlocked screen: frames don't
/// come otherwise.
fn wait_for(log: &Path, number: u32, name: &str) -> bool {
    let start = Instant::now();
    let prefix = format!("panel {number}: place {name}");
    while start.elapsed() < Duration::from_secs(30) {
        if std::fs::read_to_string(log).unwrap_or_default().lines().any(|l| l.starts_with(&prefix)) {
            return true;
        }
        pump(0.1);
    }
    false
}

fn check(name: &str, passed: bool, failures: &mut Vec<String>) {
    println!("  {} {name}", if passed { "pass:" } else { "FAIL:" });
    if !passed {
        failures.push(name.to_string());
    }
}

fn load(path: &Path) -> PluginEntry {
    // Safety: our own plugin binary.
    unsafe { PluginEntry::load(path) }.unwrap_or_else(|e| panic!("{} loads: {e}", path.display()))
}

fn binary(format: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/plugin");
    root.join(format!("Omnicoustic.{format}/Contents/MacOS/Omnicoustic"))
}

/// A chord from the host with no window to picture it: the loudest block.
fn play_chord_closed(instance: &mut Instance) -> f32 {
    let scratch = HostWindow::new("embed_host, nothing open in it", 0., 0.);
    let peak = play_chord(instance, &scratch, &std::env::temp_dir().join("omnicoustic-closed.png"));
    scratch.close();
    peak
}

/// Holds a chord on a started instance for a while, so the panel lights its
/// keys; returns the loudest block.
fn play_chord(instance: &mut Instance, parent: &HostWindow, out: &Path) -> f32 {
    let config = PluginAudioConfiguration { sample_rate: 48_000., min_frames_count: 1, max_frames_count: BLOCK };
    let mut processor =
        instance.instance.activate(|_, _| (), config).expect("activate").start_processing().expect("start processing");
    let (mut left, mut right) = (vec![0f32; BLOCK as usize], vec![0f32; BLOCK as usize]);
    let mut ports = AudioPorts::with_capacity(2, 1);
    let inputs = InputAudioBuffers::empty();
    let mut block = |events: &EventBuffer, frames: u64, left: &mut [f32], right: &mut [f32]| {
        let mut outputs = ports.with_output_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_output_only([&mut *left, &mut *right].into_iter()),
        }]);
        processor
            .process(&inputs, &mut outputs, &events.as_input(), &mut OutputEvents::void(), Some(frames), None)
            .expect("process");
        left.iter().chain(right.iter()).fold(0f32, |m, v| m.max(v.abs()))
    };
    let chord = [48u16, 55, 60, 64, 67];
    let mut frames = 0;
    let mut peak = 0f32;
    let start = Instant::now();
    let mut pressed = false;
    let mut pictured = false;
    // The worker prepares the instrument meanwhile; keep pressing until it sounds.
    while start.elapsed() < Duration::from_secs(45) && !pictured {
        let mut events = EventBuffer::new();
        let beat = start.elapsed().as_secs_f32() % 2.;
        if !pressed && beat < 1. {
            for key in chord {
                events.push(&NoteOnEvent::new(0, Pckn::new(0u16, 0u16, key, Match::All), 0.8));
            }
            pressed = true;
        } else if pressed && beat >= 1. && peak < 0.01 {
            for key in chord {
                events.push(&NoteOffEvent::new(0, Pckn::new(0u16, 0u16, key, Match::All), 0.));
            }
            pressed = false;
        }
        peak = peak.max(block(&events, frames, &mut left, &mut right));
        frames += BLOCK as u64;
        pump(0.008);
        if peak > 0.01 && pressed {
            let held = Instant::now();
            while held.elapsed() < Duration::from_millis(300) {
                peak = peak.max(block(&EventBuffer::new(), frames, &mut left, &mut right));
                frames += BLOCK as u64;
                pump(0.008);
            }
            parent.picture(out);
            pictured = true;
        }
    }
    let mut events = EventBuffer::new();
    for key in chord {
        events.push(&NoteOffEvent::new(0, Pckn::new(0u16, 0u16, key, Match::All), 0.));
    }
    block(&events, frames, &mut left, &mut right);
    instance.instance.deactivate(processor.stop_processing());
    peak
}

/// Renders for `seconds` of wall time while `during` runs at the start; returns the loudest block.
fn listen(instance: &mut Instance, seconds: f32, mut during: impl FnMut()) -> f32 {
    let config = PluginAudioConfiguration { sample_rate: 48_000., min_frames_count: 1, max_frames_count: BLOCK };
    let mut processor =
        instance.instance.activate(|_, _| (), config).expect("activate").start_processing().expect("start processing");
    let (mut left, mut right) = (vec![0f32; BLOCK as usize], vec![0f32; BLOCK as usize]);
    let mut ports = AudioPorts::with_capacity(2, 1);
    let inputs = InputAudioBuffers::empty();
    let events = EventBuffer::new();
    let (mut frames, mut peak) = (0u64, 0f32);
    let start = Instant::now();
    let mut played = false;
    // Until an engine has been prepared there is nothing to hear yet.
    let mut sounding = None;
    while sounding.is_none_or(|at: Instant| at.elapsed().as_secs_f32() < seconds)
        && start.elapsed() < Duration::from_secs(45)
    {
        let mut outputs = ports.with_output_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_output_only(
                [&mut left[..], &mut right[..]].into_iter().map(|c| c as &mut [f32]),
            ),
        }]);
        processor
            .process(&inputs, &mut outputs, &events.as_input(), &mut OutputEvents::void(), Some(frames), None)
            .expect("process");
        frames += BLOCK as u64;
        pump(0.008);
        if !played && start.elapsed() > Duration::from_secs(3) {
            during();
            played = true;
            sounding = Some(Instant::now());
        }
        peak = peak.max(left.iter().chain(right.iter()).fold(0f32, |m, v| m.max(v.abs())));
    }
    instance.instance.deactivate(processor.stop_processing());
    peak
}

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    std::fs::create_dir_all(&out).expect("the output folder");
    let log = out.join("panel.log");
    let _ = std::fs::remove_file(&log);
    // SAFETY: `main` has started no thread yet, so nothing reads the
    // environment while these two variables are set.
    unsafe { std::env::set_var("OMNICOUSTIC_PANEL_LOG", &log) };
    // What the panel saves goes here, not among the user's presets.
    unsafe { std::env::set_var("OMNICOUSTIC_PRESETS", out.join("presets")) };
    let mut failures = Vec::new();

    unsafe {
        let _pool = NSAutoreleasePool::new(nil);
        let app = NSApp();
        app.setActivationPolicy_(NSApplicationActivationPolicyRegular);
        app.finishLaunching();
        app.activateIgnoringOtherApps_(YES);
    }

    println!("one editor");
    let clap = load(&binary("clap"));
    let window_a = HostWindow::new("embed_host A", 80., 100.);
    let mut a = Instance::new(&clap);
    a.open(&window_a);
    let mut panel_a = newest_panel(&log);
    check(
        "the instrument's knobs appear once the library has opened",
        wait_for(&log, panel_a, "knob:hammer_hardness"),
        &mut failures,
    );
    pump(1.2);
    window_a.picture(&out.join("1-open.png"));
    cost_at_rest(&window_a);

    println!("the window and the host's parameters");
    let hardness = a.param(HARDNESS);
    window_a.drag_up(place(&log, panel_a, "knob:hammer_hardness"), 40.);
    pump(0.5);
    let turned = a.param(HARDNESS);
    check(
        &format!("the Hardness knob reaches the host's parameter ({hardness:.2} to {turned:.2})"),
        (turned - hardness).abs() > 0.05,
        &mut failures,
    );
    window_a.click(place(&log, panel_a, "icon:next"));
    pump(1.5);
    check("the next-instrument button reaches the host's parameter", a.param(INSTRUMENT) == 1., &mut failures);
    window_a.click(place(&log, panel_a, "icon:prev"));
    pump(1.5);
    check("and back", a.param(INSTRUMENT) == 0., &mut failures);
    window_a.click(place(&log, panel_a, "capsule:name"));
    pump(0.4);
    window_a.picture(&out.join("2-library.png"));
    check(
        "the library opens, with the presets",
        wait_for(&log, panel_a, "lib:k2") && wait_for(&log, panel_a, "lib:preset:"),
        &mut failures,
    );
    window_a.click(EMPTY_SPOT);
    pump(0.2);

    println!("the graph");
    let knob = place(&log, panel_a, "knob:hammer_hardness");
    let spot = (600., 700.);
    window_a.drag(spot, (spot.0 + 30., spot.1 + 20.));
    pump(0.2);
    let moved = place(&log, panel_a, "knob:hammer_hardness");
    check(&format!("dragging the background pans ({knob:?} to {moved:?})"), moved != knob, &mut failures);
    window_a.scroll(moved, 8);
    pump(0.2);
    check(
        "scrolling zooms",
        place(&log, panel_a, "knob:hammer_hardness") != moved || place(&log, panel_a, "label:hammer_hardness") != knob,
        &mut failures,
    );
    window_a.click(place(&log, panel_a, "icon:fit"));
    pump(0.6);
    check("Fit brings the view back", place(&log, panel_a, "knob:hammer_hardness") == knob, &mut failures);

    println!("the keyboard");
    window_a.click(EMPTY_SPOT);
    let (down, up) = (KEYS_DOWN_AT_HOST.load(Ordering::Relaxed), KEYS_UP_AT_HOST.load(Ordering::Relaxed));
    window_a.key(" ", 49);
    check(
        "the space bar reaches the host",
        KEYS_DOWN_AT_HOST.load(Ordering::Relaxed) == down + 1 && KEYS_UP_AT_HOST.load(Ordering::Relaxed) == up + 1,
        &mut failures,
    );
    window_a.key("a", 0);
    check("and so does a letter", KEYS_DOWN_AT_HOST.load(Ordering::Relaxed) == down + 2, &mut failures);
    window_a.click(place(&log, panel_a, "icon:add"));
    pump(0.2);
    let down = KEYS_DOWN_AT_HOST.load(Ordering::Relaxed);
    for (text, code) in [("d", 2), ("e", 14)] {
        window_a.key(text, code);
    }
    pump(0.2);
    window_a.picture(&out.join("3-search.png"));
    check(
        "searching the add menu keeps the keys from the host",
        KEYS_DOWN_AT_HOST.load(Ordering::Relaxed) == down,
        &mut failures,
    );
    window_a.key("\u{1b}", 53);
    pump(0.2);
    let down = KEYS_DOWN_AT_HOST.load(Ordering::Relaxed);
    window_a.key(" ", 49);
    check(
        "Escape closes it and gives the keys back",
        KEYS_DOWN_AT_HOST.load(Ordering::Relaxed) == down + 1,
        &mut failures,
    );

    println!("what is heard");
    let demo = place(&log, panel_a, "icon:demo");
    let window = &window_a;
    let peak = listen(&mut a, 2., || window.click(demo));
    window_a.click(demo);
    pump(0.2);
    check(&format!("what the window plays sounds (peak {peak:.3})"), peak > 0.01, &mut failures);
    let panic = place(&log, panel_a, "icon:panic");
    window_a.click(panic);
    let shown_before = std::fs::read_to_string(&log).unwrap_or_default().len();
    let peak = play_chord(&mut a, &window_a, &out.join("4-playing.png"));
    check(&format!("a chord from the host sounds (peak {peak:.3})"), peak > 0.01, &mut failures);
    let since = std::fs::read_to_string(&log).unwrap_or_default().split_off(shown_before);
    check("and the window shows it", since.contains("place note:C4"), &mut failures);

    println!("a second instance of the same copy");
    let window_b = HostWindow::new("embed_host B", 240., 60.);
    let mut b = Instance::new(&clap);
    b.open(&window_b);
    let panel_b = newest_panel(&log);
    check("it opens", wait_for(&log, panel_b, "knob:hammer_hardness"), &mut failures);
    let hardness_a = a.param(HARDNESS);
    let before = b.param(HARDNESS);
    window_b.drag_up(place(&log, panel_b, "knob:hammer_hardness"), 40.);
    pump(0.5);
    check("its knob turns its own parameter", b.param(HARDNESS) != before, &mut failures);
    check("and leaves the first alone", a.param(HARDNESS) == hardness_a, &mut failures);
    window_b.picture(&out.join("5-second-instance.png"));

    println!("a second copy of the plugin (the VST3 bundle's binary, beside the CLAP)");
    let vst3 = load(&binary("vst3"));
    let window_c = HostWindow::new("embed_host C", 400., 40.);
    let mut c = Instance::new(&vst3);
    c.open(&window_c);
    let panel_c = newest_panel(&log);
    check("it opens", wait_for(&log, panel_c, "knob:hammer_hardness"), &mut failures);
    window_c.picture(&out.join("6-second-copy.png"));
    let before = a.param(HARDNESS);
    window_a.drag_up(place(&log, panel_a, "knob:hammer_hardness"), 20.);
    pump(0.5);
    check("the first copy still works beside it", a.param(HARDNESS) != before, &mut failures);

    println!("a third copy (the Audio Unit bundle's binary)");
    let component = load(&binary("component"));
    let window_d = HostWindow::new("embed_host D", 560., 20.);
    let mut d = Instance::new(&component);
    d.open(&window_d);
    check("it opens", wait_for(&log, newest_panel(&log), "knob:hammer_hardness"), &mut failures);
    d.close();
    drop(d);
    window_d.close();
    drop(component);

    println!("closing and reopening");
    window_a.click(place(&log, panel_a, "icon:next"));
    pump(1.5);
    for _ in 0..5 {
        c.close();
        a.close();
        pump(0.1);
        a.open(&window_a);
        panel_a = newest_panel(&log);
        c.open(&window_c);
        pump(0.3);
    }
    check("five rounds, and the panel comes back", wait_for(&log, panel_a, "knob:hammer_hardness"), &mut failures);
    check("on the instrument it was left on", a.param(INSTRUMENT) == 1., &mut failures);
    let before = a.param(HARDNESS);
    window_a.drag_up(place(&log, panel_a, "knob:hammer_hardness"), 20.);
    pump(0.5);
    check("and its knob still turns", a.param(HARDNESS) != before, &mut failures);
    {
        let gui: PluginGui = a.instance.plugin_handle().get_extension().expect("a GUI");
        let handle = a.instance.plugin_handle();
        gui.hide(&handle).expect("hide");
        pump(0.1);
        gui.show(&handle).expect("show");
        pump(0.1);
    }

    println!("sound with the window closed");
    a.close();
    let peak = play_chord_closed(&mut a);
    check(&format!("a chord sounds with no window open (peak {peak:.3})"), peak > 0.01, &mut failures);
    a.open(&window_a);
    panel_a = newest_panel(&log);
    check("and the window opens again after", wait_for(&log, panel_a, "knob:hammer_hardness"), &mut failures);

    println!("tearing down");
    b.close();
    c.close();
    a.close();
    pump(0.3);
    drop(b);
    drop(c);
    drop(a);
    pump(0.2);
    let window_e = window_a;
    let mut again = Instance::new(&clap);
    again.open(&window_e);
    check(
        "a new instance opens after all were closed",
        wait_for(&log, newest_panel(&log), "knob:hammer_hardness"),
        &mut failures,
    );
    again.close();
    drop(again);
    pump(0.2);
    window_b.close();
    window_c.close();
    window_e.close();

    if failures.is_empty() {
        println!("\nall passed");
    } else {
        println!("\n{} failed:", failures.len());
        for failure in &failures {
            println!("  {failure}");
        }
        std::process::exit(1);
    }
}
