//! Omnicoustic's window ([`Omni`]): the instrument as a node graph, played
//! live, with no idea which host it runs in. The standalone app opens it on
//! the audio device and the MIDI devices; the plugin opens it inside a
//! host's window ([`embedded`]), on what the host sends. Here too: the
//! colours, the knob and the graph itself ([`flow`], [`graph`]).
#![forbid(unsafe_code)]
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

mod catalog;
#[cfg(feature = "check")]
pub mod check;
mod console;
#[cfg(target_os = "macos")]
pub mod embedded;
pub mod flow;
pub mod graph;
mod mics;
mod midi;
mod model;
mod paint;
mod sound;
mod stage;
mod window;

pub use window::Omni;

pub const GROUND: u32 = 0x1F1D1B;
pub const TEXT: u32 = 0xEDE9E3;
pub const MUTED: u32 = 0xB8B1A8;
pub const YELLOW: u32 = 0xE6C24A;
/// The body of a popover: warm gray, nearly opaque ([`glass`] is the translucent one).
pub const PANEL: u32 = 0x35312D;
const KNOB_CAP: u32 = 0x1C1A18;

/// Starts GPUI and the Kit's components, and gives them the window's look: dark,
/// warm gray ground and panels, light warm text and a yellow accent, made from
/// the colours above. Both the app and the plug-in's embedded window call it
/// when GPUI starts, so every Kit component in either looks like our own
/// drawing.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        let white = |a: f32| hex(0xFFFFFF, a);
        let yellow = |a: f32| hex(YELLOW, a);
        let c = &mut theme.colors;
        c.background = hex(GROUND, 1.);
        c.foreground = hex(TEXT, 1.);
        c.muted = white(0.05);
        c.muted_foreground = hex(MUTED, 1.);
        c.border = white(0.09);
        c.input = white(0.09);
        c.popover = hex(PANEL, 0.97);
        c.popover_foreground = hex(TEXT, 1.);
        c.primary = hex(YELLOW, 1.);
        c.primary_hover = yellow(0.85);
        c.primary_active = yellow(0.7);
        c.primary_foreground = hex(KNOB_CAP, 1.);
        c.secondary = white(0.05);
        c.secondary_hover = white(0.09);
        c.secondary_active = white(0.12);
        c.secondary_foreground = hex(TEXT, 1.);
        c.accent = white(0.09);
        c.accent_foreground = hex(TEXT, 1.);
        c.ring = yellow(0.6);
        c.caret = hex(YELLOW, 1.);
        c.selection = yellow(0.3);
        c.list = white(0.);
        c.list_even = white(0.);
        c.list_head = white(0.);
        c.list_hover = white(0.07);
        c.list_active = yellow(0.1);
        c.list_active_border = yellow(0.6);
        c.scrollbar = white(0.);
        c.scrollbar_thumb = white(0.22);
        c.scrollbar_thumb_hover = white(0.4);
        c.overlay = hex(0, 0.3);
        theme.radius = px(8.);
        theme.radius_lg = px(16.);
        theme.shadow = false;
    });
}

/// A 0xRRGGBB colour with an alpha of 0..1.
pub fn hex(rgb: u32, a: f32) -> Hsla {
    Rgba { r: (rgb >> 16 & 255) as f32 / 255., g: (rgb >> 8 & 255) as f32 / 255., b: (rgb & 255) as f32 / 255., a }
        .into()
}

/// A panel of glass: translucent warm gray, a hairline edge and a soft shadow.
pub fn glass<T: Styled>(element: T, radius: f32) -> T {
    element.bg(hex(0x3B3733, 0.84)).border_1().border_color(hex(0xFFFFFF, 0.09)).rounded(px(radius)).shadow(vec![
        BoxShadow {
            color: hex(0, 0.36),
            offset: point(px(0.), px(14.)),
            blur_radius: px(36.),
            spread_radius: px(0.),
            inset: false,
        },
        BoxShadow {
            color: hex(0xFFFFFF, 0.1),
            offset: point(px(0.), px(1.)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        },
    ])
}

/// A level on the way it sounds: silence at 0, full scale at 1, over 60 dB.
pub fn loudness(level: f32) -> f32 {
    if level <= 0. { 0. } else { (1. + 20. * level.log10() / 60.).clamp(0., 1.) }
}

/// A knob: a 270° track, the value arc in `accent`, the cap and its pointer.
/// `from` and `to` are 0..1 along the track (a centred knob arcs from 0.5).
pub fn knob(bounds: Bounds<Pixels>, from: f32, to: f32, accent: Hsla, window: &mut Window) {
    let s = f32::from(bounds.size.width).min(f32::from(bounds.size.height)) / 84.;
    let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let at = |a: f32, r: f32| point(px(ox + (42. + r * a.sin()) * s), px(oy + (42. - r * a.cos()) * s));
    let angle = |u: f32| (-135. + 270. * u).to_radians();
    let arc = |u0: f32, u1: f32, c: Hsla, w: f32, window: &mut Window| {
        if (u1 - u0).abs() < 1e-3 {
            return;
        }
        let (a0, a1) = (angle(u0.min(u1)), angle(u0.max(u1)));
        let mut b = PathBuilder::stroke(px(w * s));
        b.move_to(at(a0, 36.));
        b.arc_to(point(px(36. * s), px(36. * s)), px(0.), a1 - a0 > std::f32::consts::PI, true, at(a1, 36.));
        if let Ok(p) = b.build() {
            window.paint_path(p, c);
        }
    };
    arc(0., 1., hex(0xFFFFFF, 0.1), 3., window);
    arc(from, to, accent, 3., window);
    let cap = Bounds::new(point(px(ox + 14. * s), px(oy + 14. * s)), size(px(56. * s), px(56. * s)));
    window.paint_quad(quad(cap, px(28. * s), hex(KNOB_CAP, 1.), px(1.), hex(0xFFFFFF, 0.16), BorderStyle::Solid));
    let mut b = PathBuilder::stroke(px(2.5 * s));
    b.move_to(at(angle(to), 9.));
    b.line_to(at(angle(to), 21.));
    if let Ok(p) = b.build() {
        window.paint_path(p, hex(0xECEDEF, 1.));
    }
}
