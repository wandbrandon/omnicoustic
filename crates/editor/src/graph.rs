//! A node graph in GPUI: nodes on a pannable, zoomable flow with wires between
//! typed pins, a minimap, and a node that can open to fill the view. Its owner
//! keeps the document: it sets the wires each frame and hears what the hand
//! asks for through [`GraphHost`]. What a node shows comes from the owner too.
use crate::flow::{At, Curve, Minimap, Rect, Viewport, closest, snap};
use crate::{GROUND, MUTED, TEXT, YELLOW, glass, hex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

const ZOOM: (f32, f32) = (0.35, 2.);
const GRID: f32 = 20.;
const HEADER: f32 = 34.;
/// A side's first pin sits in the header; the next ones come this far apart.
const PIN_ROW: f32 = 24.;
const PIN_SIZE: f32 = 9.;
const CORNER: f32 = 16.;
/// An open node stands this far in from the edges of the view.
const OPEN_MARGIN: f32 = 12.;
/// How near a dragged wire's end must come to a pin, in screen points.
const PIN_REACH: f32 = 24.;
const OPENING_SECONDS: f32 = 0.22;
const FIT_PADDING: f32 = 0.08;
const MAP: (f32, f32) = (160., 100.);
const MAP_MARGIN: f32 = 12.;
const PULSES: usize = 3;
const PULSE_SECONDS: f32 = 1.4;

/// What a wire carries. Only the same kind connects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carries {
    Gestures,
    SoundField,
    Audio,
}

impl Carries {
    fn colour(self) -> u32 {
        match self {
            Carries::Gestures => TEXT,
            Carries::SoundField => 0xD3CCC2,
            Carries::Audio => YELLOW,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Pin {
    pub(crate) carries: Carries,
}

#[derive(Debug)]
pub struct Node {
    pub(crate) title: SharedString,
    pub(crate) at: At,
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) inputs: &'static [Pin],
    pub(crate) outputs: &'static [Pin],
    /// Whether it can open to fill the view.
    pub(crate) opens: bool,
    /// Out of the signal's path: drawn fainter.
    pub(crate) resting: bool,
    /// Whether it is in the graph at the moment.
    pub(crate) present: bool,
    /// Whether the hand may remove it: it gets a × and Delete takes it.
    pub(crate) removable: bool,
}

impl Node {
    fn rect(&self) -> Rect {
        Rect { x: self.at.x, y: self.at.y, width: self.width, height: self.height }
    }

    /// A pin's height in the node.
    fn pin_y(pin: usize) -> f32 {
        HEADER / 2. + PIN_ROW * pin as f32
    }
}

/// One of a node's pins, by their places in the graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinId {
    pub(crate) node: usize,
    pub(crate) pin: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wire {
    pub(crate) from: PinId,
    pub(crate) to: PinId,
    /// The signal's strength, 0..1, shown by the pulses travelling along it.
    pub(crate) level: f32,
}

/// What a node's body has to fill, in screen points.
#[derive(Clone, Copy, Debug)]
pub struct Space {
    pub(crate) width: f32,
    pub(crate) height: f32,
    /// Screen points per flow unit: what its contents scale by.
    pub(crate) scale: f32,
    /// How open it is, 0..1.
    pub(crate) open: f32,
    /// Its corner in the window.
    pub(crate) x: f32,
    pub(crate) y: f32,
}

impl Space {
    /// Whether its body lays out as open: once it is more than half way there.
    pub fn shows_open(&self) -> bool {
        self.open > 0.5
    }
}

/// What the owner of a graph is asked.
pub trait GraphHost: Sized + 'static {
    fn graph(&mut self) -> &mut Graph;
    /// The hand joined two pins, already checked by [`connectable`].
    fn connect(&mut self, from: PinId, to: PinId);
    /// The hand pulled a wire off and let go of it.
    fn disconnect(&mut self, from: PinId, to: PinId);
    /// The hand asked to remove a node.
    fn remove_node(&mut self, _node: usize) {}
    /// The hand dropped a new wire on empty canvas.
    fn dropped_wire(&mut self, _from: PinId, _at: Point<Pixels>) {}
    /// The hand right-clicked the canvas.
    fn context_menu(&mut self, _at: Point<Pixels>) {}
}

/// The end a wire being dragged is held by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    Output(PinId),
    Input(PinId),
}

/// The node that fills the view, and how far along it is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Opened {
    None,
    /// On its way open, `t` of the way there (0..1).
    Opening {
        node: usize,
        t: f32,
    },
    Open {
        node: usize,
    },
    /// On its way back, `t` still open.
    Closing {
        node: usize,
        t: f32,
    },
}

impl Opened {
    /// The node drawn over the rest, open or on its way, and how far open it is.
    fn node(self) -> Option<(usize, f32)> {
        match self {
            Opened::None => None,
            Opened::Opening { node, t } | Opened::Closing { node, t } => Some((node, t)),
            Opened::Open { node } => Some((node, 1.)),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Gesture {
    Pan { from: At, start: Viewport },
    Move { node: usize, from: At, start: At },
    Wire { held: Held, pulled_off: Option<PinId>, pointer: At, over: Option<PinId> },
    Map,
}

pub struct Graph {
    pub(crate) nodes: Vec<Node>,
    pub(crate) wires: Vec<Wire>,
    pub(crate) viewport: Viewport,
    /// Where it sits in the window.
    region: Rect,
    gesture: Option<Gesture>,
    /// The nodes from back to front: the last grabbed is on top.
    order: Vec<usize>,
    opened: Opened,
    /// Whether the view still shows everything, the hand not having moved it.
    pub(crate) fitted: bool,
    /// The node last pressed.
    pub(crate) selected: Option<usize>,
    /// Tags a control for the owner's tests, if it wants them.
    pub(crate) mark: Option<Box<dyn Fn(String) -> AnyElement>>,
    /// Which wires the owner accepts, in place of "no circles".
    pub(crate) rule: Option<Box<dyn Fn(PinId, PinId) -> bool>>,
}

impl std::fmt::Debug for Graph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Graph").finish_non_exhaustive()
    }
}

/// Whether a wire may join `from`, an output, to `to`, an input, among `wires`
/// (not counting `ignoring`): the same kind, and no cycle.
pub fn connectable(nodes: &[Node], wires: &[Wire], from: PinId, to: PinId, ignoring: Option<PinId>) -> bool {
    let kinds = (nodes[from.node].outputs.get(from.pin), nodes[to.node].inputs.get(to.pin));
    let (Some(output), Some(input)) = kinds else { return false };
    if output.carries != input.carries {
        return false;
    }
    let mut seen = vec![false; nodes.len()];
    let mut ahead = vec![to.node];
    while let Some(node) = ahead.pop() {
        if node == from.node {
            return false;
        }
        if !std::mem::replace(&mut seen[node], true) {
            ahead.extend(wires.iter().filter(|w| w.from.node == node && Some(w.to) != ignoring).map(|w| w.to.node));
        }
    }
    true
}

impl Graph {
    /// `nodes` fitted into `region`, a place in the window.
    pub fn new(nodes: Vec<Node>, region: Rect) -> Self {
        let order = (0..nodes.len()).collect();
        let mut graph = Graph {
            nodes,
            wires: Vec::new(),
            viewport: Viewport { x: 0., y: 0., zoom: 1. },
            region,
            gesture: None,
            order,
            opened: Opened::None,
            fitted: true,
            selected: None,
            mark: None,
            rule: None,
        };
        graph.fit();
        graph
    }

    /// Moves the graph to another place in the window, as the window resizes.
    pub fn set_region(&mut self, region: Rect) {
        if region != self.region {
            self.region = region;
            if self.fitted {
                self.fit();
            }
        }
    }

    /// Shows every node, at no more than full size.
    pub fn fit(&mut self) {
        self.fitted = true;
        if let Some(content) = self.content() {
            self.viewport = Viewport::fit(&content, self.region.width, self.region.height, FIT_PADDING, (ZOOM.0, 1.));
        }
    }

    fn content(&self) -> Option<Rect> {
        self.nodes.iter().filter(|n| n.present).map(Node::rect).reduce(|a, b| a.union(&b))
    }

    /// The window's point `p`, from the graph's corner.
    fn local(&self, p: Point<Pixels>) -> At {
        point(f32::from(p.x) - self.region.x, f32::from(p.y) - self.region.y)
    }

    /// How open `index` is, eased: 0 for every node but the one opened.
    fn openness(&self, index: usize) -> f32 {
        match self.opened.node() {
            Some((node, t)) if node == index => t * t * (3. - 2. * t),
            _ => 0.,
        }
    }

    /// Where a node is, from the graph's corner, and its scale.
    fn placed(&self, index: usize) -> (Rect, f32) {
        let r = self.nodes[index].rect();
        let corner = self.viewport.to_screen(point(r.x, r.y));
        let z = self.viewport.zoom;
        let rest = Rect { x: corner.x, y: corner.y, width: r.width * z, height: r.height * z };
        let k = self.openness(index);
        if k > 0. {
            let view = Rect {
                x: OPEN_MARGIN,
                y: OPEN_MARGIN,
                width: self.region.width - 2. * OPEN_MARGIN,
                height: self.region.height - 2. * OPEN_MARGIN,
            };
            (rest.mix(&view, k), z + (1. - z) * k)
        } else {
            (rest, z)
        }
    }

    fn input_at(&self, pin: PinId) -> At {
        let node = &self.nodes[pin.node];
        point(node.at.x, node.at.y + Node::pin_y(pin.pin))
    }

    fn output_at(&self, pin: PinId) -> At {
        let node = &self.nodes[pin.node];
        point(node.at.x + node.width, node.at.y + Node::pin_y(pin.pin))
    }

    /// Where an input or output pin is in the window, for tests and logs.
    pub fn pin_place(&self, pin: PinId, input: bool) -> At {
        let flow = if input { self.input_at(pin) } else { self.output_at(pin) };
        let screen = self.viewport.to_screen(flow);
        point(screen.x + self.region.x, screen.y + self.region.y)
    }

    /// The node open or opening.
    pub fn open_node(&self) -> Option<usize> {
        match self.opened {
            Opened::Opening { node, .. } | Opened::Open { node } => Some(node),
            Opened::None | Opened::Closing { .. } => None,
        }
    }

    /// Opens a node, or closes the one open, at once.
    pub fn show_open(&mut self, node: Option<usize>) {
        self.opened = match node {
            Some(node) => {
                self.bring_to_front(node);
                Opened::Open { node }
            }
            None => Opened::None,
        };
    }

    /// Whether the nodes are moving towards open or closed.
    pub fn is_moving(&self) -> bool {
        matches!(self.opened, Opened::Opening { .. } | Opened::Closing { .. })
    }

    /// Opens a node to fill the view, or closes the one that is (turning
    /// back from where it is, if it is on its way).
    pub fn toggle_open(&mut self, node: usize) {
        self.opened = match self.opened {
            Opened::Open { node: open } if open == node => Opened::Closing { node, t: 1. },
            Opened::Opening { node: open, t } if open == node => Opened::Closing { node, t },
            Opened::Closing { node: open, t } if open == node => Opened::Opening { node, t },
            _ => {
                self.bring_to_front(node);
                Opened::Opening { node, t: 0. }
            }
        };
    }

    /// A frame's clock. Returns whether the picture changes with it.
    pub fn step(&mut self, dt: f32) -> bool {
        let step = dt / OPENING_SECONDS;
        self.opened = match self.opened {
            Opened::None | Opened::Open { .. } => return false,
            Opened::Opening { node, t } if t + step >= 1. => Opened::Open { node },
            Opened::Opening { node, t } => Opened::Opening { node, t: t + step },
            Opened::Closing { t, .. } if t - step <= 0. => Opened::None,
            Opened::Closing { node, t } => Opened::Closing { node, t: t - step },
        };
        true
    }

    fn bring_to_front(&mut self, node: usize) {
        self.order.retain(|n| *n != node);
        self.order.push(node);
    }

    fn press_background(&mut self, p: Point<Pixels>) {
        if self.gesture.is_none() {
            self.selected = None;
            self.gesture = Some(Gesture::Pan { from: self.local(p), start: self.viewport });
        }
    }

    fn press_node(&mut self, node: usize, p: Point<Pixels>) {
        if self.gesture.is_none() && self.opened == Opened::None {
            self.selected = Some(node);
            self.bring_to_front(node);
            self.gesture = Some(Gesture::Move { node, from: self.local(p), start: self.nodes[node].at });
        }
    }

    /// A pressed output starts a wire. A pressed input pulls off what feeds it, or starts one.
    fn press_pin(&mut self, pin: PinId, input: bool, p: Point<Pixels>) {
        let pointer = self.local(p);
        let feeding = if input { self.wires.iter().find(|w| w.to == pin) } else { None };
        self.gesture = Some(match (input, feeding) {
            (_, Some(wire)) => {
                Gesture::Wire { held: Held::Output(wire.from), pulled_off: Some(pin), pointer, over: None }
            }
            (true, None) => Gesture::Wire { held: Held::Input(pin), pulled_off: None, pointer, over: None },
            (false, None) => Gesture::Wire { held: Held::Output(pin), pulled_off: None, pointer, over: None },
        });
    }

    fn press_map(&mut self, p: Point<Pixels>) {
        self.gesture = Some(Gesture::Map);
        self.centre_on_map(p);
    }

    fn map(&self) -> Option<Minimap> {
        Some(Minimap::new(
            &self.content()?,
            &self.viewport.visible(self.region.width, self.region.height),
            MAP.0,
            MAP.1,
        ))
    }

    fn centre_on_map(&mut self, p: Point<Pixels>) {
        let Some(map) = self.map() else { return };
        self.fitted = false;
        let local = self.local(p);
        let flow = map.to_flow(point(
            local.x - (self.region.width - MAP.0 - MAP_MARGIN),
            local.y - (self.region.height - MAP.1 - MAP_MARGIN),
        ));
        self.viewport.x = self.region.width / 2. - flow.x * self.viewport.zoom;
        self.viewport.y = self.region.height / 2. - flow.y * self.viewport.zoom;
    }

    /// Whether a wire may join these pins: of a kind, and what the owner accepts.
    fn allows(&self, from: PinId, to: PinId, pulled_off: Option<PinId>) -> bool {
        match &self.rule {
            Some(rule) => {
                let same = |a: Option<&Pin>, b: Option<&Pin>| a.zip(b).is_some_and(|(a, b)| a.carries == b.carries);
                same(self.nodes[from.node].outputs.get(from.pin), self.nodes[to.node].inputs.get(to.pin))
                    && (pulled_off == Some(to) || rule(from, to))
            }
            None => connectable(&self.nodes, &self.wires, from, to, pulled_off),
        }
    }

    /// The pins a wire held by `held` could join, each with where it is.
    fn candidates(&self, held: Held, pulled_off: Option<PinId>) -> Vec<(At, PinId)> {
        let mut found = Vec::new();
        for (node, n) in self.nodes.iter().enumerate().filter(|(_, n)| n.present) {
            match held {
                Held::Output(from) => found.extend(
                    (0..n.inputs.len())
                        .map(|pin| PinId { node, pin })
                        .filter(|to| self.allows(from, *to, pulled_off))
                        .map(|to| (self.input_at(to), to)),
                ),
                Held::Input(to) => found.extend(
                    (0..n.outputs.len())
                        .map(|pin| PinId { node, pin })
                        .filter(|from| self.allows(*from, to, pulled_off))
                        .map(|from| (self.output_at(from), from)),
                ),
            }
        }
        found
    }

    /// The wire under a window point, if any is within reach of it.
    pub fn wire_at(&self, p: Point<Pixels>) -> Option<Wire> {
        let local = self.local(p);
        let flow = self.viewport.to_flow(local);
        let reach = PIN_REACH / self.viewport.zoom;
        let samples = self.wires.iter().flat_map(|wire| {
            let curve = Curve::between(self.output_at(wire.from), self.input_at(wire.to));
            (0..=24).map(move |i| (curve.at(i as f32 / 24.), *wire))
        });
        closest(flow, reach, samples)
    }

    /// The pointer moved. Returns whether anything changes on screen.
    pub fn moved(&mut self, p: Point<Pixels>) -> bool {
        let local = self.local(p);
        match self.gesture {
            None => return false,
            Some(Gesture::Pan { from, start }) => {
                self.fitted = false;
                self.viewport.x = start.x + local.x - from.x;
                self.viewport.y = start.y + local.y - from.y;
            }
            Some(Gesture::Move { node, from, start }) => {
                let z = self.viewport.zoom;
                self.nodes[node].at =
                    snap(point(start.x + (local.x - from.x) / z, start.y + (local.y - from.y) / z), GRID);
            }
            Some(Gesture::Wire { held, pulled_off, .. }) => {
                let reach = PIN_REACH / self.viewport.zoom;
                let over = closest(self.viewport.to_flow(local), reach, self.candidates(held, pulled_off));
                self.gesture = Some(Gesture::Wire { held, pulled_off, pointer: local, over });
            }
            Some(Gesture::Map) => self.centre_on_map(p),
        }
        true
    }

    fn scrolled(&mut self, p: Point<Pixels>, delta: ScrollDelta) {
        if self.opened == Opened::None {
            // d3-zoom's rate, as React Flow has it: 2^(0.002 per point scrolled).
            self.fitted = false;
            let points = f32::from(delta.pixel_delta(px(16.)).y);
            self.viewport = self.viewport.zoomed_at(self.local(p), 2f32.powf(0.002 * points), ZOOM);
        }
    }

    /// The pointer let go: tells the owner what the hand asked for.
    pub fn released<H: GraphHost>(host: &mut H) {
        let region = host.graph().region;
        if let Some(Gesture::Wire { held, pulled_off, over, pointer }) = host.graph().gesture.take() {
            match (held, over, pulled_off) {
                (Held::Output(from), Some(to), _) | (Held::Input(to), Some(from), _) => host.connect(from, to),
                (Held::Output(from), None, Some(to)) => host.disconnect(from, to),
                (Held::Output(from), None, None) => {
                    host.dropped_wire(from, point(px(pointer.x + region.x), px(pointer.y + region.y)));
                }
                _ => {}
            }
        }
    }

    /// The wires as they stand mid-gesture, in screen points, with their colours and levels.
    fn wire_curves(&self) -> Vec<(Curve, u32, f32)> {
        let pulled_off = match self.gesture {
            Some(Gesture::Wire { pulled_off, .. }) => pulled_off,
            _ => None,
        };
        let colour = |w: &Wire| self.nodes[w.from.node].outputs.get(w.from.pin).map_or(MUTED, |p| p.carries.colour());
        self.wires
            .iter()
            .filter(|w| Some(w.to) != pulled_off)
            .map(|w| {
                (Curve::between(self.output_at(w.from), self.input_at(w.to)).mapped(&self.viewport), colour(w), w.level)
            })
            .collect()
    }

    /// The wire being dragged, in screen points.
    fn held_curve(&self) -> Option<(Curve, u32)> {
        let Some(Gesture::Wire { held, pointer, over, .. }) = self.gesture else { return None };
        let flow = self.viewport.to_flow(pointer);
        Some(match held {
            Held::Output(from) => (
                Curve::between(self.output_at(from), over.map_or(flow, |to| self.input_at(to))).mapped(&self.viewport),
                self.nodes[from.node].outputs[from.pin].carries.colour(),
            ),
            Held::Input(to) => (
                Curve::between(over.map_or(flow, |from| self.output_at(from)), self.input_at(to))
                    .mapped(&self.viewport),
                self.nodes[to.node].inputs[to.pin].carries.colour(),
            ),
        })
    }

    /// The graph, each node's body from `body`, with `time` moving what travels on the wires.
    pub fn view<H: GraphHost, F: FnMut(usize, Space, &mut Context<H>) -> AnyElement>(
        &self,
        time: f32,
        mut body: F,
        cx: &mut Context<H>,
    ) -> impl IntoElement + use<H, F> {
        let view = self.viewport;
        let curves = self.wire_curves();
        let opened = self.opened.node().map(|(node, _)| node);
        let open = opened.map_or(0., |node| self.openness(node));
        let lit: Vec<PinId> = match self.gesture {
            Some(Gesture::Wire { held, pulled_off, .. }) => {
                self.candidates(held, pulled_off).into_iter().map(|(_, pin)| pin).collect()
            }
            _ => Vec::new(),
        };
        let held = self.held_curve();

        let backdrop = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let origin = bounds.origin;
                let step = if view.zoom < 0.6 { 2. * GRID * 2. } else { 2. * GRID } * view.zoom;
                let dot = hex(0xFFFFFF, 0.1);
                let (mut x, width, height) =
                    (view.x.rem_euclid(step), f32::from(bounds.size.width), f32::from(bounds.size.height));
                while x < width {
                    let mut y = view.y.rem_euclid(step);
                    while y < height {
                        window.paint_quad(fill(Bounds::new(origin + point(px(x), px(y)), size(px(1.5), px(1.5))), dot));
                        y += step;
                    }
                    x += step;
                }
                for (curve, colour, level) in &curves {
                    paint_wire(curve, hex(*colour, 0.55 + 0.45 * level.min(1.)), view.zoom, origin, window);
                    paint_pulses(curve, *colour, *level, time, view.zoom, origin, window);
                }
            },
        )
        .absolute()
        .size_full();

        // A node fully open covers the rest.
        let covered = matches!(self.opened, Opened::Open { .. });
        let nodes: Vec<AnyElement> = self
            .order
            .iter()
            .filter(|index| !covered && opened != Some(**index) && self.nodes[**index].present)
            .map(|&index| self.node_view(index, &lit, &mut body, cx).into_any_element())
            .collect();
        let scrim = (open > 0.).then(|| div().absolute().size_full().bg(hex(GROUND, 0.6 * open)));
        let open_node = opened.map(|index| self.node_view(index, &lit, &mut body, cx).into_any_element());
        let held = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                if let Some((curve, colour)) = &held {
                    paint_wire(curve, hex(*colour, 1.), view.zoom, bounds.origin, window);
                }
            },
        )
        .absolute()
        .size_full();

        div()
            .id("graph")
            .absolute()
            .left(px(self.region.x))
            .top(px(self.region.y))
            .w(px(self.region.width))
            .h(px(self.region.height))
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|host: &mut H, e: &MouseDownEvent, _, cx| {
                    host.graph().press_background(e.position);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|host: &mut H, e: &MouseDownEvent, _, cx| {
                    host.context_menu(e.position);
                    cx.notify();
                }),
            )
            .on_scroll(cx.listener(|host: &mut H, e: &ScrollEvent, _, cx| {
                host.graph().scrolled(e.position, e.delta);
                cx.notify();
            }))
            .child(backdrop)
            .children(nodes)
            .child(held)
            .children(self.map_view(cx))
            .children(scrim)
            .children(open_node)
    }

    fn map_view<H: GraphHost>(&self, cx: &mut Context<H>) -> Option<impl IntoElement + use<H>> {
        let map = self.map().filter(|_| self.opened == Opened::None)?;
        let visible = map.to_map(&self.viewport.visible(self.region.width, self.region.height));
        let nodes: Vec<Rect> = self.nodes.iter().filter(|n| n.present).map(|n| map.to_map(&n.rect())).collect();
        Some(
            glass(div().id("minimap"), 14.)
                .absolute()
                .right(px(MAP_MARGIN))
                .bottom(px(MAP_MARGIN))
                .w(px(MAP.0))
                .h(px(MAP.1))
                .overflow_hidden()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|host: &mut H, e: &MouseDownEvent, _, cx| {
                        host.graph().press_map(e.position);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let place = |r: &Rect| {
                                Bounds::new(bounds.origin + point(px(r.x), px(r.y)), size(px(r.width), px(r.height)))
                            };
                            for node in &nodes {
                                window.paint_quad(fill(place(node), hex(0xFFFFFF, 0.2)).corner_radii(px(3.)));
                            }
                            window.paint_quad(outline(place(&visible), hex(YELLOW, 0.9), BorderStyle::Solid));
                        },
                    )
                    .size_full(),
                ),
        )
    }

    /// What a node's body has to fill, this frame.
    pub fn space(&self, index: usize) -> Space {
        let (r, z) = self.placed(index);
        let open = self.openness(index);
        Space {
            width: r.width,
            height: (r.height - HEADER * z).max(0.),
            scale: z,
            open,
            x: self.region.x + r.x,
            y: self.region.y + r.y + HEADER * z,
        }
    }

    fn node_view<H: GraphHost>(
        &self,
        index: usize,
        lit: &[PinId],
        body: &mut impl FnMut(usize, Space, &mut Context<H>) -> AnyElement,
        cx: &mut Context<H>,
    ) -> impl IntoElement {
        let node = &self.nodes[index];
        let (r, z) = self.placed(index);
        let moving = matches!(self.gesture, Some(Gesture::Move { node, .. }) if node == index);
        let space = self.space(index);
        let open = space.open;
        let header = div()
            .id(("title", index))
            .absolute()
            .left_0()
            .top_0()
            .w_full()
            .h(px(HEADER * z))
            .flex()
            .items_center()
            .justify_between()
            .pl(px(14. * z))
            .pr(px(8. * z))
            .border_b_1()
            .border_color(hex(0xFFFFFF, 0.07))
            .text_size(px(13. * z))
            .font_weight(FontWeight::MEDIUM)
            .text_color(hex(if node.resting { MUTED } else { TEXT }, 1.))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().whitespace_nowrap().child(node.title.clone()))
            .children(node.removable.then(|| {
                div()
                    .id(("remove", index))
                    .relative()
                    .size(px(24. * z))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8. * z))
                    .text_size(px(14. * z))
                    .text_color(hex(MUTED, 1.))
                    .cursor_pointer()
                    .hover(|s| s.bg(hex(0xFFFFFF, 0.09)).text_color(hex(TEXT, 1.)))
                    .child("×")
                    .children(self.mark.as_ref().map(|mark| mark(format!("remove:{index}"))))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |host: &mut H, _: &ClickEvent, _, cx| {
                        host.remove_node(index);
                        cx.notify();
                    }))
            }))
            .children(node.opens.then(|| {
                div()
                    .id(("open", index))
                    .relative()
                    .h(px(26. * z))
                    .px(px(10. * z))
                    .flex()
                    .items_center()
                    .rounded(px(9. * z))
                    .text_size(px(12. * z))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(hex(MUTED, 1.))
                    .cursor_pointer()
                    .hover(|s| s.bg(hex(0xFFFFFF, 0.09)).text_color(hex(TEXT, 1.)))
                    .child(if self.open_node() == Some(index) { "Close" } else { "Open" })
                    .children(self.mark.as_ref().map(|mark| mark(format!("open:{index}"))))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |host: &mut H, _: &ClickEvent, _, cx| {
                        host.graph().toggle_open(index);
                        cx.notify();
                    }))
            }));

        let pins = (open == 0.).then(|| {
            let pin = |id: PinId, spec: &Pin, input: bool, cx: &mut Context<H>| {
                let x = if input { 0. } else { node.width };
                let y = Node::pin_y(id.pin);
                let dot = PIN_SIZE * z;
                let reach = 2. * dot;
                let is_lit = lit.contains(&id);
                div()
                    .id((if input { "in" } else { "out" }, index * 16 + id.pin))
                    .absolute()
                    .left(px(x * z - reach / 2.))
                    .top(px(y * z - reach / 2.))
                    .size(px(reach))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |host: &mut H, e: &MouseDownEvent, _, cx| {
                            host.graph().press_pin(id, input, e.position);
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .size(px(dot))
                            .rounded_full()
                            .bg(hex(spec.carries.colour(), if is_lit { 1. } else { 0.85 }))
                            .border_1()
                            .border_color(hex(if is_lit { TEXT } else { GROUND }, 1.)),
                    )
                    .into_any_element()
            };
            let mut all: Vec<AnyElement> = Vec::new();
            for (at, spec) in node.inputs.iter().enumerate() {
                all.push(pin(PinId { node: index, pin: at }, spec, true, cx));
            }
            for (at, spec) in node.outputs.iter().enumerate() {
                all.push(pin(PinId { node: index, pin: at }, spec, false, cx));
            }
            all
        });

        let chrome = glass(div().id(("node", index)), CORNER * z)
            .absolute()
            .left(px(r.x))
            .top(px(r.y))
            .w(px(r.width))
            .h(px(r.height))
            .when(moving || self.selected == Some(index), |d| d.border_color(hex(YELLOW, 0.8)))
            .opacity(if node.resting { 0.72 } else { 1. })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |host: &mut H, e: &MouseDownEvent, _, cx| {
                    host.graph().press_node(index, e.position);
                    cx.notify();
                }),
            )
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(HEADER * z))
                    .w_full()
                    .h(px(space.height))
                    .overflow_hidden()
                    .child(body(index, space, cx)),
            );
        div().child(chrome).children(
            pins.into_iter()
                .flatten()
                .map(|pin| div().absolute().left(px(r.x)).top(px(r.y)).child(pin).into_any_element()),
        )
    }
}

fn paint_wire(curve: &Curve, colour: Hsla, zoom: f32, origin: Point<Pixels>, window: &mut Window) {
    let on = |p: At| origin + point(px(p.x), px(p.y));
    let mut path = PathBuilder::stroke(px((1.5 * zoom).max(1.)));
    path.move_to(on(curve.from));
    path.cubic_bezier_to(on(curve.to), on(curve.control_a), on(curve.control_b));
    if let Ok(path) = path.build() {
        window.paint_path(path, colour);
    }
}

/// Dots travelling down a wire, as bright and as big as its signal is strong.
fn paint_pulses(
    curve: &Curve,
    colour: u32,
    level: f32,
    time: f32,
    zoom: f32,
    origin: Point<Pixels>,
    window: &mut Window,
) {
    if level <= 0. {
        return;
    }
    let radius = (1.5 + 3. * level.min(1.)) * zoom;
    for pulse in 0..PULSES {
        let t = (time / PULSE_SECONDS + pulse as f32 / PULSES as f32).fract();
        let p = curve.at(t);
        let box_at =
            Bounds::new(origin + point(px(p.x - radius), px(p.y - radius)), size(px(2. * radius), px(2. * radius)));
        window.paint_quad(fill(box_at, hex(colour, 0.35 + 0.65 * level.min(1.))).corner_radii(px(radius)));
    }
}

#[cfg(test)]
mod tests {
    use super::{Carries, Graph, Node, Opened, Pin, PinId, Wire, connectable};
    use crate::flow::Rect;
    use gpui_kit::point;

    const AUDIO_IN: &[Pin] = &[Pin { carries: Carries::Audio }];
    const AUDIO_OUT: &[Pin] = &[Pin { carries: Carries::Audio }];
    const GESTURES_OUT: &[Pin] = &[Pin { carries: Carries::Gestures }];

    fn node(inputs: &'static [Pin], outputs: &'static [Pin]) -> Node {
        Node {
            title: "".into(),
            at: point(0., 0.),
            width: 100.,
            height: 100.,
            inputs,
            outputs,
            opens: false,
            resting: false,
            present: true,
            removable: false,
        }
    }

    const fn pin(node: usize) -> PinId {
        PinId { node, pin: 0 }
    }

    #[test]
    fn a_node_opens_and_closes_and_then_holds_still() {
        let mut graph = Graph::new(vec![node(&[], &[])], Rect { x: 0., y: 0., width: 800., height: 600. });
        graph.toggle_open(0);
        assert!(graph.step(0.1));
        for _ in 0..10 {
            graph.step(0.1);
        }
        assert_eq!(graph.opened, Opened::Open { node: 0 });
        assert!(!graph.step(0.1), "still moving once open");
        graph.toggle_open(0);
        assert_eq!(graph.open_node(), None);
        for _ in 0..10 {
            graph.step(0.1);
        }
        assert_eq!(graph.opened, Opened::None);
        assert!(!graph.step(0.1), "still moving once closed");
    }

    #[test]
    fn only_the_same_kind_connects_and_never_in_a_circle() {
        let nodes = [node(AUDIO_IN, AUDIO_OUT), node(AUDIO_IN, AUDIO_OUT), node(&[], GESTURES_OUT)];
        let a_to_b = [Wire { from: pin(0), to: pin(1), level: 0. }];
        assert!(connectable(&nodes, &[], pin(0), pin(1), None));
        assert!(!connectable(&nodes, &[], pin(2), pin(1), None), "gestures into audio");
        assert!(!connectable(&nodes, &[], pin(0), pin(0), None), "a node into itself");
        assert!(!connectable(&nodes, &a_to_b, pin(1), pin(0), None), "closes a circle");
        assert!(connectable(&nodes, &a_to_b, pin(1), pin(0), Some(pin(1))), "not with the wire pulled off");
    }
}
