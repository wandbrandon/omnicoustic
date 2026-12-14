//! GPUI inside a window another program owns: a plugin editor in a DAW. One
//! GPUI application serves every editor this copy of the plugin opens. It
//! starts with the first, on the host's main thread and run loop, and stays
//! for as long as the process does.
use gpui_kit::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::cell::{OnceCell, RefCell};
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
                Application::new_inaccessible(Rc::new(gpui_platform_macos::MacPlatform::new_embedded()))
                    .with_assets(gpui_kit::assets::Assets)
                    .run_embedded(crate::init),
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
///
/// GPUI opens a window on its foreground executor, not inside the call: the
/// window is there a moment after [`Embedded::open`] returns, on the host's
/// run loop. [`Embedded::set_hidden`] and [`Embedded::close`] called before
/// that apply as soon as it is.
#[derive(Debug)]
pub struct Embedded {
    slot: Rc<RefCell<Slot>>,
}

/// What the opening window has become so far.
#[derive(Debug, Default)]
struct Slot {
    opened: Option<Opened>,
    /// Asked for before the window was there.
    hidden: bool,
    closed: bool,
}

#[derive(Debug)]
struct Opened {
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
    /// Both are known once GPUI has opened the window, a moment after this
    /// returns; they are then printed to standard error.
    pub fn open<V: Render + 'static>(
        parent: *mut c_void,
        width: f32,
        height: f32,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
    ) -> Result<Self, OpenError> {
        let slot = Rc::new(RefCell::new(Slot::default()));
        with_app(|cx| {
            gpui_platform_macos::embed_next_window(parent);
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
            let opening = gpui_kit::open_window(options, cx, build);
            let slot = slot.clone();
            cx.spawn(async move |cx| {
                let opened = async {
                    let (window, _) = opening.await?;
                    let view = cx.update(|cx| {
                        window.update(cx, |_, window, _| match window.window_handle().map(|h| h.as_raw()) {
                            Ok(RawWindowHandle::AppKit(handle)) => Ok(handle.ns_view.as_ptr()),
                            _ => Err(OpenError::NoView),
                        })
                    });
                    Ok::<_, OpenError>(Opened { window, view: view?? })
                }
                .await;
                match opened {
                    Ok(opened) => {
                        let mut slot = slot.borrow_mut();
                        if slot.closed {
                            cx.update(|cx| remove(&opened, cx));
                        } else {
                            if slot.hidden {
                                gpui_platform_macos::set_embedded_view_hidden(opened.view, true);
                            }
                            slot.opened = Some(opened);
                        }
                    }
                    Err(e) => eprintln!("Omnicoustic: the editor's window did not open: {e}"),
                }
            })
            .detach();
        });
        Ok(Embedded { slot })
    }

    pub fn set_hidden(&self, hidden: bool) {
        let mut slot = self.slot.borrow_mut();
        slot.hidden = hidden;
        if let Some(opened) = &slot.opened {
            gpui_platform_macos::set_embedded_view_hidden(opened.view, hidden);
        }
    }

    pub fn close(self) {
        let mut slot = self.slot.borrow_mut();
        slot.closed = true;
        if let Some(opened) = slot.opened.take() {
            with_app(|cx| remove(&opened, cx));
        }
    }
}

fn remove(opened: &Opened, cx: &mut App) {
    opened.window.update(cx, |_, window, _| window.remove_window()).ok();
}
