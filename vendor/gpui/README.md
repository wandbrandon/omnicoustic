# GPUI fork

Omnicoustic's fork of [GPUI](https://github.com/zed-industries/gpui) (Apache-2.0), at 0.3.0 (the release `gpui-kit` =1.0.0 pins), so its editor can live inside a DAW's window. The crates here are `gpui_platform_macos` and `gpui_platform_apple`, the macOS and Apple-shared platform backends. The root `Cargo.toml` swaps them in with `[patch.crates-io]`. Everything else comes from crates.io at the same version.

To see every change:

```sh
cargo fetch   # puts the pristine crates in the registry
diff -ru ~/.cargo/registry/src/*/gpui_platform_macos-0.3.0 vendor/gpui/gpui_platform_macos
diff -ru ~/.cargo/registry/src/*/gpui_platform_apple-0.3.0 vendor/gpui/gpui_platform_apple
```

(The registry copies exist only once something builds them unpatched, for example a scratch crate that depends on `gpui_platform_macos =0.3.0`; `cargo fetch` in this workspace skips patched crates.)

## What changed

`gpui_platform_macos`:

- **Embedded mode.** `MacPlatform::new_embedded` leaves the host's `NSApplication` and run loop alone: start it with `Application::run_embedded`. `embed_next_window` opens the next window's view inside a host's `NSView`. GPUI's own `NSWindow` still exists but is never shown. GPUI opens windows on its executor, after the call that asked for them, so `embed_next_window` queues the parents and each window takes the first one waiting.
- **The view in a host's window.** The view has the requested size at the top left of the host's view. Display link, scale, activity and pointer position follow the host's window; event positions are converted to the view. The view's own display link (macOS 14 and later) is made again once the host puts the view in a window.
- **Keyboard.** A click gives the view the keyboard. With no text input handler, a key GPUI doesn't handle goes on to the host, so the transport and shortcuts keep working.
- **Several copies in one process.** Objective-C classes get a name unique to each loaded copy, since a DAW can load the VST3, AU and CLAP together. Run with `Application::new_inaccessible`, because AccessKit's class names can't be made unique from here.
- **Closing.** The view leaves the host's view after the window state is unlocked, since AppKit calls back into it as it leaves.
- `src/window/native_views.rs` (upstream's embedding of native views in a GPUI window) passes no host view to `platform_input_from_native`; the fork's added parameter is for the embedded view only.

`gpui_platform_apple`:

- **BGRA surfaces.** Upstream's `surface` element shows only biplanar YCbCr video. It now also shows a 32BGRA `CVPixelBuffer`, with a fragment shader of its own. Nothing in the workspace uses it.
- **Shader bindings.** Upstream's `build.rs` finds the `gpui` crate with `cargo metadata`, which fails inside this workspace. The five `gpui` sources it reads (`scene`, `geometry`, `color`, `window`, `platform`) are copied from gpui 0.3.0 into `vendor/gpui/src`, and `build.rs` reads them from there, as the 0.3.12 snapshot did.

Upstream behaviour is unchanged unless `new_embedded`, `embed_next_window` or a BGRA buffer is used.

## Updating GPUI

Bump the versions together with `gpui-kit` (its `Cargo.toml` names the `gpui` version), copy the new upstream crates over these, and reapply the changes above; refresh the five `gpui` sources under `gpui_platform_apple/vendor/gpui/src`.

Upstream is on `objc2`. The fork's classes are built with `ClassBuilder` and C-string names (`class_name` returns a `CString`), and the window state lives in an `Rc<Mutex<…>>`. On macOS 14 and later frames come from the view's own `CADisplayLink`, so an embedded view needs no screen of its own; on older systems the `CVDisplayLink` follows the host window's screen.
