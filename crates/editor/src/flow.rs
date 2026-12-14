//! The geometry of a node graph, ported from React Flow's `@xyflow/system`
//! (MIT, see LICENSE-xyflow): the viewport, wire curves, fitting the view,
//! the closest pin and the minimap. Positions are "flow" units until a
//! [`Viewport`] takes them to the screen.
use gpui_kit::{Point, point};

pub type At = Point<f32>;

/// React Flow's default curvature of a wire doubling back.
const CURVATURE: f32 = 0.25;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    pub fn union(&self, other: &Rect) -> Rect {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Rect { x, y, width: self.right().max(other.right()) - x, height: self.bottom().max(other.bottom()) - y }
    }

    /// `self` moved `k` of the way to `other`.
    pub fn mix(&self, other: &Rect, k: f32) -> Rect {
        let m = |a: f32, b: f32| a + (b - a) * k;
        Rect {
            x: m(self.x, other.x),
            y: m(self.y, other.y),
            width: m(self.width, other.width),
            height: m(self.height, other.height),
        }
    }
}

/// What part of the flow the screen shows: `screen = flow * zoom + (x, y)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) zoom: f32,
}

impl Viewport {
    pub fn to_screen(&self, p: At) -> At {
        point(p.x * self.zoom + self.x, p.y * self.zoom + self.y)
    }

    pub fn to_flow(&self, p: At) -> At {
        point((p.x - self.x) / self.zoom, (p.y - self.y) / self.zoom)
    }

    /// Zoomed by `factor` within `limits`, with the point under `cursor` staying under it.
    pub fn zoomed_at(&self, cursor: At, factor: f32, limits: (f32, f32)) -> Viewport {
        let zoom = (self.zoom * factor).clamp(limits.0, limits.1);
        let held = self.to_flow(cursor);
        Viewport { x: cursor.x - held.x * zoom, y: cursor.y - held.y * zoom, zoom }
    }

    /// The view centred on `bounds` in a `width` by `height` screen. `padding`
    /// is React Flow's: 0.1 leaves a tenth of the content's size around it.
    pub fn fit(bounds: &Rect, width: f32, height: f32, padding: f32, limits: (f32, f32)) -> Viewport {
        let inner = 1. / (1. + padding);
        let zoom = (width * inner / bounds.width).min(height * inner / bounds.height).clamp(limits.0, limits.1);
        Viewport {
            x: width / 2. - (bounds.x + bounds.width / 2.) * zoom,
            y: height / 2. - (bounds.y + bounds.height / 2.) * zoom,
            zoom,
        }
    }

    /// The part of the flow on a `width` by `height` screen.
    pub fn visible(&self, width: f32, height: f32) -> Rect {
        Rect { x: -self.x / self.zoom, y: -self.y / self.zoom, width: width / self.zoom, height: height / self.zoom }
    }
}

/// `p` on the nearest points of a `grid`.
pub fn snap(p: At, grid: f32) -> At {
    point((p.x / grid).round() * grid, (p.y / grid).round() * grid)
}

/// How far a wire's control point leaves its pin, over a horizontal distance `d` it has to cover.
fn control_offset(d: f32) -> f32 {
    if d >= 0. { 0.5 * d } else { CURVATURE * 25. * (-d).sqrt() }
}

/// A wire: a cubic Bézier curve out of an output's right and into an input's left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    pub(crate) from: At,
    pub(crate) control_a: At,
    pub(crate) control_b: At,
    pub(crate) to: At,
}

impl Curve {
    pub fn between(from: At, to: At) -> Curve {
        let offset = control_offset(to.x - from.x);
        Curve { from, control_a: point(from.x + offset, from.y), control_b: point(to.x - offset, to.y), to }
    }

    /// The point a fraction `t` along.
    pub fn at(&self, t: f32) -> At {
        let u = 1. - t;
        let (a, b, c, d) = (u * u * u, 3. * u * u * t, 3. * u * t * t, t * t * t);
        point(
            a * self.from.x + b * self.control_a.x + c * self.control_b.x + d * self.to.x,
            a * self.from.y + b * self.control_a.y + c * self.control_b.y + d * self.to.y,
        )
    }

    pub fn mapped(&self, view: &Viewport) -> Curve {
        Curve {
            from: view.to_screen(self.from),
            control_a: view.to_screen(self.control_a),
            control_b: view.to_screen(self.control_b),
            to: view.to_screen(self.to),
        }
    }
}

/// Of `handles`, the one nearest `pointer` and no further than `radius`; the first of any tied.
pub fn closest<T>(pointer: At, radius: f32, handles: impl IntoIterator<Item = (At, T)>) -> Option<T> {
    let mut best = None;
    let mut nearest = radius;
    for (at, handle) in handles {
        let distance = (at.x - pointer.x).hypot(at.y - pointer.y);
        if distance < nearest || (best.is_none() && distance == nearest) {
            nearest = distance;
            best = Some(handle);
        }
    }
    best
}

/// A small view of the whole flow: the nodes and what the screen shows, scaled into a box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Minimap {
    /// The flow's corner at the box's top left.
    corner: At,
    /// Box points per flow unit.
    scale: f32,
}

impl Minimap {
    /// Spaces the map five box points in from the edges, as React Flow's does.
    const MARGIN: f32 = 5.;

    pub fn new(content: &Rect, visible: &Rect, width: f32, height: f32) -> Minimap {
        let all = content.union(visible);
        let scale = ((width - 2. * Self::MARGIN) / all.width).min((height - 2. * Self::MARGIN) / all.height);
        Minimap {
            corner: point(all.x + all.width / 2. - width / 2. / scale, all.y + all.height / 2. - height / 2. / scale),
            scale,
        }
    }

    pub fn to_map(&self, r: &Rect) -> Rect {
        Rect {
            x: (r.x - self.corner.x) * self.scale,
            y: (r.y - self.corner.y) * self.scale,
            width: r.width * self.scale,
            height: r.height * self.scale,
        }
    }

    pub fn to_flow(&self, p: At) -> At {
        point(p.x / self.scale + self.corner.x, p.y / self.scale + self.corner.y)
    }
}

#[cfg(test)]
mod tests {
    use super::{At, Curve, Minimap, Rect, Viewport, closest, point, snap};

    fn near(a: At, b: At) -> bool {
        (a.x - b.x).abs() < 1e-3 && (a.y - b.y).abs() < 1e-3
    }

    #[test]
    fn the_screen_and_the_flow_are_inverses() {
        let view = Viewport { x: 30., y: -12., zoom: 0.8 };
        let p = point(100., 50.);
        assert!(near(view.to_flow(view.to_screen(p)), p));
        assert!(near(view.to_screen(p), point(110., 28.)));
    }

    #[test]
    fn zooming_holds_the_point_under_the_cursor() {
        let view = Viewport { x: 30., y: -12., zoom: 0.8 };
        let cursor = point(200., 100.);
        let zoomed = view.zoomed_at(cursor, 1.5, (0.4, 2.));
        assert_eq!(zoomed.zoom, 0.8 * 1.5);
        assert!(near(zoomed.to_flow(cursor), view.to_flow(cursor)));
        assert_eq!(view.zoomed_at(cursor, 100., (0.4, 2.)).zoom, 2.);
    }

    #[test]
    fn fitting_centres_the_content_with_padding() {
        let bounds = Rect { x: 100., y: 200., width: 1000., height: 300. };
        let view = Viewport::fit(&bounds, 1100., 600., 0.1, (0.1, 2.));
        assert!((view.zoom - 1.).abs() < 1e-5, "{}", view.zoom);
        assert!(near(view.to_screen(point(600., 350.)), point(550., 300.)));
        // The zoom stays in its limits, still centred.
        let capped = Viewport::fit(&bounds, 11000., 6000., 0.1, (0.1, 1.));
        assert_eq!(capped.zoom, 1.);
        assert!(near(capped.to_screen(point(600., 350.)), point(5500., 3000.)));
    }

    #[test]
    fn wires_follow_react_flows_curve() {
        // Forward: the controls go half way.
        let forward = Curve::between(point(0., 0.), point(100., 40.));
        assert_eq!((forward.control_a, forward.control_b), (point(50., 0.), point(50., 40.)));
        // Doubling back: 0.25 * 25 * sqrt(distance), out of each pin.
        let back = Curve::between(point(100., 0.), point(0., 40.));
        assert_eq!((back.control_a, back.control_b), (point(162.5, 0.), point(-62.5, 40.)));
        assert_eq!(forward.at(0.), forward.from);
        assert_eq!(forward.at(1.), forward.to);
        assert!(near(forward.at(0.5), point(50., 20.)));
    }

    #[test]
    fn the_closest_handle_within_the_radius_wins() {
        let handles = || [(point(0., 0.), "a"), (point(10., 0.), "b"), (point(10., 0.), "c")];
        assert_eq!(closest(point(8., 0.), 20., handles()), Some("b"));
        assert_eq!(closest(point(1., 0.), 20., handles()), Some("a"));
        assert_eq!(closest(point(100., 0.), 20., handles()), None);
    }

    #[test]
    fn snapping_goes_to_the_nearest_grid_point() {
        assert_eq!(snap(point(29., -31.), 20.), point(20., -40.));
    }

    #[test]
    fn the_minimap_holds_the_nodes_and_the_view() {
        let content = Rect { x: 0., y: 0., width: 1000., height: 400. };
        let visible = Rect { x: -100., y: -100., width: 500., height: 300. };
        let map = Minimap::new(&content, &visible, 160., 100.);
        for r in [content, visible] {
            let shown = map.to_map(&r);
            assert!(shown.x >= 4.9 && shown.y >= 0. && shown.right() <= 155.1 && shown.bottom() <= 100., "{shown:?}");
        }
        assert!(near(map.to_flow(point(map.to_map(&content).x, map.to_map(&content).y)), point(0., 0.)));
    }
}
