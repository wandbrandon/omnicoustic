# GPUI fork

Omnicoustic's fork of [GPUI](https://github.com/zed-industries/zed) (Apache-2.0), at gpui-pre 0.3.12 (the snapshot `gpui-kit` =0.9.1 pins), so its editor can live inside a DAW's window. The root `Cargo.toml` swaps the crates here in with `[patch.crates-io]`. Everything else comes from crates.io at the same version.

To see every change:

```sh
diff -ru ~/.cargo/registry/src/*/gpui-pre-macos-0.3.12 vendor/gpui/gpui-pre-macos
diff -ru ~/.cargo/registry/src/*/gpui-pre-apple-0.3.12 vendor/gpui/gpui-pre-apple
```

## What changed

`gpui-pre-macos`:

- **Embedded mode.** `MacPlatform::new_embedded` leaves the host's `NSApplication` and run loop alone: start it with `Application::run_embedded`. `embed_next_window` opens the next window's view inside a host's `NSView`. GPUI's own `NSWindow` still exists but is never shown.
- **The view in a host's window.** The view has the requested size at the top left of the host's view. Display link, scale, activity and pointer position follow the host's window; event positions are converted to the view.
- **Keyboard.** A click gives the view the keyboard. With no text input handler, a key GPUI doesn't handle goes on to the host, so the transport and shortcuts keep working.
- **Several copies in one process.** Objective-C classes get a name unique to each loaded copy, since a DAW can load the VST3, AU and CLAP together. Run with `Application::new_inaccessible`, because AccessKit's class names can't be made unique from here.
- **Closing.** The view leaves the host's view after the window state is unlocked, since AppKit calls back into it as it leaves.

`gpui-pre-apple`:

- **BGRA surfaces.** Upstream's `surface` element shows only biplanar YCbCr video. It now also shows a 32BGRA `CVPixelBuffer`, with a fragment shader of its own. Nothing in the workspace uses it.

Upstream behaviour is unchanged unless `new_embedded`, `embed_next_window` or a BGRA buffer is used.

## Updating GPUI

Bump the versions together with `gpui-kit`, copy the new upstream crate over this one, and reapply the changes above.

Upstream's `gpui-pre-macos` is on `objc2`. The fork's classes are built with `ClassBuilder` and C-string names (`class_name` returns a `CString`), and the window state lives in an `Rc<Mutex<…>>` that `start_display_link` takes. On systems with `CAMetalDisplayLink` (macOS 14 and later) frames come from the layer, so an embedded view needs no screen of its own; on older ones the `CVDisplayLink` follows the host window's screen.
