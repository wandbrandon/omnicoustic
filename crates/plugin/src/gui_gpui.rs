//! The plugin's window: the editor's ([`Omni`]) inside the host's.
//! Setting `OMNICOUSTIC_PANEL_LOG` to a path logs where its controls are, for
//! `examples/embed_host.rs`.
use crate::OmniMainThread;
use clack_extensions::gui::{GuiApiType, GuiConfiguration, GuiSize, PluginGuiImpl, Window as ClapWindow};
use clack_plugin::prelude::*;
use editor::Omni;
use editor::embedded::Embedded;
use gpui_kit::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// The editor: asked for, then open once the host gives it a window.
#[derive(Default)]
pub(crate) enum Open {
    #[default]
    Closed,
    Created,
    In(Embedded),
}

/// The smallest the app's window can be and still hold everything.
const WIDTH: u32 = 1200;
const HEIGHT: u32 = 820;

/// Why the editor could not be opened, sized or shown.
#[derive(Debug, thiserror::Error)]
enum GuiError {
    #[error("the editor is not open")]
    NotOpen,
    #[error("the editor opens embedded in the host's window")]
    EmbeddedOnly,
    #[error("the editor has a fixed size for now")]
    FixedSize,
    #[error("the editor was not created")]
    NotCreated,
    #[error("the host's window is not an NSView")]
    NotAnNsView,
    #[error("the editor did not open: {0}")]
    Open(#[source] editor::embedded::OpenError),
}

fn wanted(configuration: &GuiConfiguration) -> bool {
    !configuration.is_floating
        && GuiApiType::default_for_current_platform().is_some_and(|api| api == configuration.api_type)
}

impl PluginGuiImpl for OmniMainThread<'_> {
    fn is_api_supported(&self, configuration: GuiConfiguration) -> bool {
        wanted(&configuration)
    }

    fn get_preferred_api(&self) -> Option<GuiConfiguration<'_>> {
        Some(GuiConfiguration { api_type: GuiApiType::default_for_current_platform()?, is_floating: false })
    }

    fn create(&self, configuration: GuiConfiguration) -> Result<(), PluginError> {
        if !wanted(&configuration) {
            return Err(GuiError::EmbeddedOnly.into());
        }
        // Asked for again while open, it starts over.
        if let Open::In(window) = self.window.replace(Open::Created) {
            window.close();
        }
        Ok(())
    }

    fn destroy(&self) {
        if let Open::In(window) = self.window.take() {
            window.close();
        }
    }

    fn set_scale(&self, _scale: f64) -> Result<(), PluginError> {
        Ok(())
    }

    fn get_size(&self) -> Option<GuiSize> {
        Some(GuiSize { width: WIDTH, height: HEIGHT })
    }

    fn set_size(&self, _size: GuiSize) -> Result<(), PluginError> {
        Err(GuiError::FixedSize.into())
    }

    fn set_parent(&self, parent: ClapWindow) -> Result<(), PluginError> {
        if matches!(*self.window.borrow(), Open::Closed) {
            return Err(GuiError::NotCreated.into());
        }
        let view = parent.as_cocoa_nsview().ok_or(GuiError::NotAnNsView)?;
        let (session, heard) = (self.shared.session.clone(), self.shared.host.heard.clone());
        let window = Embedded::open(view, WIDTH as f32, HEIGHT as f32, move |_, cx| {
            let omni = cx.new(|cx| Omni::hosted(session, heard, cx));
            log_places(&omni, cx);
            omni
        })
        .map_err(|e| {
            eprintln!("Omnicoustic: the editor did not open: {e}");
            GuiError::Open(e)
        })?;
        // A window it had already is closed, not left open behind the new one.
        if let Open::In(old) = self.window.replace(Open::In(window)) {
            old.close();
        }
        Ok(())
    }

    fn set_transient(&self, _window: ClapWindow) -> Result<(), PluginError> {
        Err(GuiError::EmbeddedOnly.into())
    }

    fn show(&self) -> Result<(), PluginError> {
        match &*self.window.borrow() {
            Open::In(window) => window.set_hidden(false),
            _ => return Err(GuiError::NotOpen.into()),
        }
        Ok(())
    }

    fn hide(&self) -> Result<(), PluginError> {
        match &*self.window.borrow() {
            Open::In(window) => window.set_hidden(true),
            _ => return Err(GuiError::NotOpen.into()),
        }
        Ok(())
    }
}

/// Logs where each control is when that changes, while `OMNICOUSTIC_PANEL_LOG` is set.
fn log_places(omni: &Entity<Omni>, cx: &mut App) {
    use std::io::Write as _;
    let Some(path) = std::env::var_os("OMNICOUSTIC_PANEL_LOG") else { return };
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let write = move |text: String| {
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(file, "panel {number}: {text}");
        }
    };
    write("open".into());
    let omni = omni.downgrade();
    cx.spawn(async move |cx| {
        let mut logged = HashMap::new();
        loop {
            cx.background_executor().timer(Duration::from_millis(16)).await;
            let Ok(places) = omni.read_with(cx, |omni, _| omni.places()) else { return };
            for (name, place) in places {
                if logged.insert(name.clone(), place) != Some(place) {
                    write(format!("place {name} = {}, {}", place.0, place.1));
                }
            }
        }
    })
    .detach();
}
