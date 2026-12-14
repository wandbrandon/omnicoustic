//! GPUI inside a window another program owns: a plugin editor in a DAW. One
//! GPUI application serves every editor this copy of the plugin opens. It
//! starts with the first, on the host's main thread and run loop, and stays
//! for as long as the process does.
use gpui_kit::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::cell::OnceCell;
use std::ffi::c_void;
use std::rc::Rc;

thread_local! {
    static APP: OnceCell<&'static ApplicationHandle> = const { OnceCell::new() };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> R {
    APP.with(|app| {
        // Leaked: hosts tear down threads in an order GPUI's teardown can't rely on.
        let app = app.get_or_init(|| {
            Box::leak(Box::new(
                Application::new_inaccessible(Rc::new(gpui_macos::MacPlatform::new_embedded()))
                    .run_embedded(gpui_kit::init),
            ))
        });
        app.update(f)
    })
}

/// Why [`Embedded::open`] could not open its window.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error(transparent)]
    Window(#[from] anyhow::Error),
    #[error("no AppKit view")]
    NoView,
}

/// A GPUI window whose view sits inside a host's `NSView`.
#[derive(Debug)]
pub struct Embedded {
    window: AnyWindowHandle,
    view: *mut c_void,
}

impl Embedded {
    /// Opens `build`'s view in `parent` (an `NSView`), `width` by `height` points.
    ///
    /// # Errors
    ///
    /// [`OpenError::Window`] when the window cannot be made, and
    /// [`OpenError::NoView`] when it has no AppKit view to put in `parent`.
    pub fn open<V: Render + 'static>(
        parent: *mut c_void,
        width: f32,
        height: f32,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
    ) -> Result<Self, OpenError> {
        with_app(|cx| {
            gpui_macos::embed_next_window(parent);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(width), px(height)),
                ))),
                titlebar: None,
                focus: false,
                show: false,
                // A host's window isn't "active" in GPUI's sense even while
                // in use, and what sounds keeps moving: no slower inactive rate.
                inactive_frame_interval: None,
                ..Default::default()
            };
            let (window, _) = gpui_kit::open_window(options, cx, build)?;
            let view = window.update(cx, |_, window, _| match window.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::AppKit(handle)) => Ok(handle.ns_view.as_ptr()),
                _ => Err(OpenError::NoView),
            });
            Ok(Embedded { window, view: view?? })
        })
    }

    pub fn set_hidden(&self, hidden: bool) {
        gpui_macos::set_embedded_view_hidden(self.view, hidden);
    }

    pub fn close(self) {
        with_app(|cx| {
            self.window.update(cx, |_, window, _| window.remove_window()).ok();
        });
    }
}
