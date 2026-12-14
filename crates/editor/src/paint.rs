//! Painting in GPUI: the 3D view's shapes, outline icons from SVG path
//! data, knob arcs and short text.
use crate::stage::{Prim, Rgba};
pub(crate) use crate::{hex, knob};
use gpui_kit::*;

/// A 0..255 RGB, 0..1 alpha colour as GPUI's.
pub(crate) fn colour(c: Rgba) -> Hsla {
    gpui_kit::Rgba { r: c[0] / 255., g: c[1] / 255., b: c[2] / 255., a: c[3] }.into()
}

fn pt(p: [f32; 2]) -> Point<Pixels> {
    point(px(p[0]), px(p[1]))
}

fn fill_poly(window: &mut Window, pts: &[[f32; 2]], c: Hsla) {
    if pts.len() < 3 {
        return;
    }
    let mut b = PathBuilder::fill();
    b.add_polygon(&pts.iter().map(|p| pt(*p)).collect::<Vec<_>>(), true);
    if let Ok(path) = b.build() {
        window.paint_path(path, c);
    }
}

fn stroke_poly(window: &mut Window, pts: &[[f32; 2]], c: Hsla, width: f32, closed: bool, dashed: bool) {
    if pts.len() < 2 {
        return;
    }
    let mut b = PathBuilder::stroke(px(width));
    if dashed {
        b = b.dash_array(&[px(3.), px(4.)]);
    }
    b.add_polygon(&pts.iter().map(|p| pt(*p)).collect::<Vec<_>>(), closed);
    if let Ok(path) = b.build() {
        window.paint_path(path, c);
    }
}

fn ellipse_pts(c: [f32; 2], rx: f32, ry: f32) -> Vec<[f32; 2]> {
    (0..32)
        .map(|i| {
            let a = i as f32 / 32. * std::f32::consts::TAU;
            [c[0] + rx * a.cos(), c[1] + ry * a.sin()]
        })
        .collect()
}

pub(crate) fn text_line(
    text: &str,
    size: f32,
    c: Hsla,
    family: Option<&'static str>,
    weight: FontWeight,
    window: &mut Window,
) -> ShapedLine {
    let mut font = window.text_style().font();
    if let Some(f) = family {
        font.family = f.into();
    }
    font.weight = weight;
    let run = TextRun { len: text.len(), font, color: c, background_color: None, underline: None, strikethrough: None };
    window.text_system().shape_line(SharedString::from(text.to_string()), px(size), &[run], None)
}

/// Paints the 3D view's shapes in order.
pub(crate) fn prims(prims: &[Prim], window: &mut Window, cx: &mut App) {
    for p in prims {
        match p {
            Prim::Fill { pts, colour: c, outline } => {
                fill_poly(window, pts, colour(*c));
                if let Some(o) = outline {
                    stroke_poly(window, pts, colour(*o), 0.8, true, false);
                }
            }
            Prim::Stroke { pts, colour: c, width, dashed } => {
                stroke_poly(window, pts, colour(*c), *width, false, *dashed);
            }
            Prim::Circle { c, r, fill, stroke } => {
                let pts = ellipse_pts(*c, *r, *r);
                if let Some(f) = fill {
                    fill_poly(window, &pts, colour(*f));
                }
                if let Some((s, w)) = stroke {
                    stroke_poly(window, &pts, colour(*s), *w, true, false);
                }
            }
            Prim::Ellipse { c, rx, ry, stroke } => {
                stroke_poly(window, &ellipse_pts(*c, *rx, *ry), colour(*stroke), 1.2, true, false);
            }
            Prim::Leader { pts, colour: c } => stroke_poly(window, pts, colour(*c), 1., false, false),
            Prim::Label { c, scale, text, colour: fg, border } => {
                let line = text_line(text, 12. * scale, colour(*fg), None, FontWeight::MEDIUM, window);
                let (w, h) = (f32::from(line.width) + 16. * scale, 20. * scale);
                let b = Bounds::new(point(px(c[0] - w / 2.), px(c[1] - h / 2.)), size(px(w), px(h)));
                window.paint_quad(quad(
                    b,
                    px(h / 2.),
                    hex(0x141210, 0.78),
                    px(1.),
                    colour(*border),
                    BorderStyle::Solid,
                ));
                line.paint(
                    point(px(c[0] - f32::from(line.width) / 2.), px(c[1] - 7.5 * scale)),
                    px(15. * scale),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .ok();
            }
        }
    }
}

/// An outline icon from SVG path data (M, L, H, V, Q, C, A, Z; absolute,
/// in a `view` × `view` box) stroked into `bounds`.
pub(crate) fn icon(d: &str, view: f32, bounds: Bounds<Pixels>, c: Hsla, width: f32, filled: bool, window: &mut Window) {
    let s = f32::from(bounds.size.width).min(f32::from(bounds.size.height)) / view;
    let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let at = |x: f32, y: f32| point(px(ox + x * s), px(oy + y * s));
    let mut b = if filled { PathBuilder::fill() } else { PathBuilder::stroke(px(width)) };
    let mut tokens = tokens(d).into_iter().peekable();
    let (mut cmd, mut cur) = ('M', (0f32, 0f32));
    let num = |t: &mut std::iter::Peekable<std::vec::IntoIter<Token>>| match t.next() {
        Some(Token::Num(v)) => v,
        _ => 0.,
    };
    while let Some(t) = tokens.peek().cloned() {
        if let Token::Cmd(c) = t {
            cmd = c;
            tokens.next();
            if c == 'Z' {
                b.close();
                continue;
            }
        }
        match cmd {
            'M' => {
                cur = (num(&mut tokens), num(&mut tokens));
                b.move_to(at(cur.0, cur.1));
                cmd = 'L';
            }
            'L' => {
                cur = (num(&mut tokens), num(&mut tokens));
                b.line_to(at(cur.0, cur.1));
            }
            'H' => {
                cur.0 = num(&mut tokens);
                b.line_to(at(cur.0, cur.1));
            }
            'V' => {
                cur.1 = num(&mut tokens);
                b.line_to(at(cur.0, cur.1));
            }
            'Q' => {
                let (cx_, cy_) = (num(&mut tokens), num(&mut tokens));
                cur = (num(&mut tokens), num(&mut tokens));
                b.curve_to(at(cur.0, cur.1), at(cx_, cy_));
            }
            'C' => {
                let (a1, a2, b1, b2) = (num(&mut tokens), num(&mut tokens), num(&mut tokens), num(&mut tokens));
                cur = (num(&mut tokens), num(&mut tokens));
                b.cubic_bezier_to(at(cur.0, cur.1), at(a1, a2), at(b1, b2));
            }
            'A' => {
                let (rx, ry, rot, large, sweep) =
                    (num(&mut tokens), num(&mut tokens), num(&mut tokens), num(&mut tokens), num(&mut tokens));
                cur = (num(&mut tokens), num(&mut tokens));
                b.arc_to(point(px(rx * s), px(ry * s)), px(rot), large != 0., sweep != 0., at(cur.0, cur.1));
            }
            _ => {
                tokens.next();
            }
        }
    }
    if let Ok(path) = b.build() {
        window.paint_path(path, c);
    }
}

#[derive(Clone, Copy)]
enum Token {
    Cmd(char),
    Num(f32),
}

fn tokens(d: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut num = String::new();
    let flush = |num: &mut String, out: &mut Vec<Token>| {
        if !num.is_empty() {
            out.push(Token::Num(num.parse().unwrap_or(0.)));
            num.clear();
        }
    };
    for ch in d.chars() {
        if ch.is_ascii_alphabetic() {
            flush(&mut num, &mut out);
            out.push(Token::Cmd(ch));
        } else if ch == ' ' || ch == ',' {
            flush(&mut num, &mut out);
        } else if ch == '-' && !num.is_empty() {
            flush(&mut num, &mut out);
            num.push(ch);
        } else {
            num.push(ch);
        }
    }
    flush(&mut num, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::{Token, tokens};

    #[test]
    fn path_tokens() {
        let t = tokens("M5 3 L5 16 L8.5 12.5 Z");
        assert_eq!(t.len(), 10);
        assert!(matches!(t[0], Token::Cmd('M')));
        assert!(matches!(t[5], Token::Num(v) if v == 16.));
        assert_eq!(tokens("M-1-2").len(), 3);
    }
}
