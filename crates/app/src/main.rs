//! Omnicoustic: pick an instrument, see it in 3D, play it live.
//!
//!   cargo run -p omnicoustic-app [-- INSTRUMENT]
//!   cargo run -p omnicoustic-app --features check -- `INSTRUMENT` --snapshot out.png [--angle keys|inside|mics] [--tab voicing] [--chord]
//!   cargo run -p omnicoustic-app --features check -- --check OUTDIR [--smoke | --quick]     (scripts/ui/check.sh)
//!
//! INSTRUMENT is a catalogue id such as `steinwayny` (the default) or `harp`.
//! Sound comes from Omnicoustic's own instrument library
//! ([`omnicoustic::library`]); without it the window still works, silently.
//! The window is the editor's; this host gives it the audio device.
#![forbid(unsafe_code)]
mod audio;

use editor::Omni;
use gpui_kit::*;
use std::sync::Arc;

actions!(omnicoustic, [Quit]);

struct Args {
    instrument: String,
    snapshot: Option<std::path::PathBuf>,
    angle: Option<String>,
    tab: Option<String>,
    chord: bool,
    check: Option<std::path::PathBuf>,
    #[cfg(feature = "check")]
    depth: editor::check::Depth,
}

fn parse_args() -> Args {
    let mut args = Args {
        instrument: "steinwayny".into(),
        snapshot: None,
        angle: None,
        tab: None,
        chord: false,
        check: None,
        #[cfg(feature = "check")]
        depth: editor::check::Depth::Full,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--snapshot" => args.snapshot = it.next().map(Into::into),
            "--angle" => args.angle = it.next(),
            "--tab" => args.tab = it.next(),
            "--chord" => args.chord = true,
            "--check" => args.check = it.next().map(Into::into),
            #[cfg(feature = "check")]
            "--quick" => args.depth = editor::check::Depth::Quick,
            #[cfg(feature = "check")]
            "--smoke" => args.depth = editor::check::Depth::Smoke,
            _ if !a.starts_with('-') => args.instrument = a,
            other => eprintln!("omnicoustic-app: ignoring argument {other:?}"),
        }
    }
    args
}

fn main() {
    let args = parse_args();
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        editor::init(cx);
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1440.), px(1040.)), cx))),
            titlebar: Some(TitlebarOptions {
                title: Some("Omnicoustic".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(18.), px(19.))),
            }),
            window_min_size: Some(size(px(1200.), px(820.))),
            // The self-check drives its own events: a hidden window can't take a stray mouse.
            show: args.check.is_none(),
            ..Default::default()
        };
        let instrument = args.instrument.clone();
        // A check plays to the device, so its blocks are timed, but muted; a snapshot's chord is only to be seen.
        let sounding = if args.check.is_some() || args.snapshot.is_some() {
            audio::Sounding::Muted
        } else {
            audio::Sounding::Heard
        };
        // GPUI opens the window on its executor; the rest follows once it is open.
        let opening = gpui_kit::open_window(options, cx, move |window, cx| {
            let view = cx.new(|cx| Omni::new(&instrument, |midi| Arc::new(audio::Device::new(midi, sounding)), cx));
            view.read(cx).focus().clone().focus(window, cx);
            view
        });
        cx.spawn(async move |cx| {
            let (window, view) = match opening.await {
                Ok(opened) => opened,
                Err(e) => {
                    eprintln!("omnicoustic-app: failed to open the window: {e}");
                    cx.update(|cx| cx.quit());
                    return;
                }
            };
            cx.update(|cx| {
                cx.activate(true);
                view.update(cx, |v, _| v.set_start(args.angle.as_deref(), args.tab.as_deref(), args.chord));
                if let Some(dir) = args.check {
                    #[cfg(feature = "check")]
                    editor::check::schedule(window, view.clone(), dir, args.depth, cx);
                    #[cfg(not(feature = "check"))]
                    eprintln!("omnicoustic-app: --check {} needs `--features check`", dir.display());
                } else if let Some(path) = args.snapshot {
                    snapshot::schedule(window, view, path, cx);
                }
            });
        })
        .detach();
    });
}

#[cfg(feature = "check")]
mod snapshot {
    use super::*;
    use std::time::Duration;

    /// Renders the window offscreen once the instrument is ready (or after
    /// 20 s) and the camera has settled, writes a PNG and quits.
    pub(crate) fn schedule(window: AnyWindowHandle, view: Entity<Omni>, path: std::path::PathBuf, cx: &mut App) {
        cx.spawn(async move |cx| {
            let start = std::time::Instant::now();
            while start.elapsed() < Duration::from_secs(20) && !cx.update(|cx| view.read(cx).ready()) {
                cx.background_executor().timer(Duration::from_millis(100)).await;
            }
            println!("engine ready after {:.1} s", start.elapsed().as_secs_f32());
            // An offscreen window gets no display-link frames: draw them here
            // so the camera, rings and controls advance as they would on screen.
            for _ in 0..90 {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                cx.update_window(window, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .ok();
            }
            let saved = cx
                .update_window(window, |_, window, _| window.render_to_image())
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| e.to_string()))
                .and_then(|img| img.save(&path).map_err(|e| e.to_string()));
            match saved {
                Ok(()) => println!("snapshot -> {}", path.display()),
                Err(e) => eprintln!("omnicoustic-app: snapshot failed: {e}"),
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    }
}

#[cfg(not(feature = "check"))]
mod snapshot {
    use super::*;

    pub(crate) fn schedule(_: AnyWindowHandle, _: Entity<Omni>, _: std::path::PathBuf, _: &mut App) {
        eprintln!("omnicoustic-app: --snapshot needs `--features check`");
    }
}
