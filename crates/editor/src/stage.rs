//! The 3D view: what is ringing ([`Rings`]), the three camera angles (the
//! keys and the inside for playing, the tilted stage for the microphones),
//! the microphones, and the projection of a [`Model`] into flat shapes in
//! window pixels, back to front ([`Shot`]).
use crate::mics;
use crate::model::{Face, Line, Mat, Model, Pedal, Tag, V3, Wire};
use omnicoustic::{Microphones, mic_setup};

/// A colour as 0..255 RGB and 0..1 alpha.
pub(crate) type Rgba = [f32; 4];
/// The accent ([`crate::YELLOW`]) as 0..255 RGB.
pub(crate) const YELLOW: [f32; 3] = rgb(crate::YELLOW);

/// A 0xRRGGBB colour as 0..255 RGB.
const fn rgb(hex: u32) -> [f32; 3] {
    [(hex >> 16 & 255) as f32, (hex >> 8 & 255) as f32, (hex & 255) as f32]
}

/// Pedals as the view shows them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Pedals {
    pub(crate) sustain: bool,
    /// While it is down, the strings it holds: those of the keys held as it went down.
    pub(crate) sostenuto: Option<[bool; 128]>,
    pub(crate) soft: bool,
}

impl Pedals {
    pub(crate) fn get(&self, p: Pedal) -> bool {
        match p {
            Pedal::Sustain => self.sustain,
            Pedal::Sostenuto => self.sostenuto.is_some(),
            Pedal::Soft => self.soft,
            Pedal::Harp(_) => false,
        }
    }
}

/// How strongly each string or note rings, for drawing it moving. This
/// mirrors the keys and pedals sent to the engine; it does not read audio.
pub(crate) struct Rings {
    pub(crate) energy: [f32; 128],
    pub(crate) down: [bool; 128],
    pub(crate) t: f32,
}

impl Default for Rings {
    fn default() -> Self {
        Rings { energy: [0.; 128], down: [false; 128], t: 0. }
    }
}

impl Rings {
    pub(crate) fn strike(&mut self, m: &Model, key: u8, velocity: f32) {
        let k = m.sounding(key) as usize;
        self.energy[k] = self.energy[k].max(velocity);
        self.down[key as usize] = true;
    }

    pub(crate) fn release(&mut self, key: u8) {
        self.down[key as usize] = false;
    }

    /// Whether the string `k` is free to ring: undamped instrument, pedal, a
    /// key held on it, or caught by the sostenuto.
    pub(crate) fn held(&self, m: &Model, k: u8, ped: &Pedals) -> bool {
        !m.damped
            || ped.sustain
            || (0..128u8).any(|n| self.down[n as usize] && m.sounding(n) == k)
            || ped.sostenuto.is_some_and(|held| held[k as usize])
    }

    pub(crate) fn step(&mut self, m: &Model, dt: f32, ped: &Pedals) {
        self.t += dt;
        for k in 0..128u8 {
            let e = self.energy[k as usize];
            if e == 0. {
                continue;
            }
            let tau = if self.held(m, k, ped) { (m.tau)(k) * if ped.soft { 0.8 } else { 1. } } else { 0.09 };
            let e = e * (-dt / tau).exp();
            // With the dampers up, octave, twelfth and double octave ring in sympathy.
            if ped.sustain && m.damped && e > 0.2 {
                for d in [12, 19, 24] {
                    let j = k as usize + d;
                    if j < 128 && m.notes[j] {
                        self.energy[j] = (e * 0.25).min(self.energy[j] + dt * 0.3 * e);
                    }
                }
            }
            self.energy[k as usize] = if e < 0.002 { 0. } else { e };
        }
    }

    /// Notes ringing above `floor`, low to high.
    pub(crate) fn ringing(&self, floor: f32) -> Vec<u8> {
        (0..128u8).filter(|k| self.energy[*k as usize] > floor).collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Angle {
    /// Playing: close on the keys.
    Keys,
    /// Playing: over the keys, looking in through the open case.
    Inside,
    /// The microphones: the whole instrument, tilted.
    Stage,
}

/// A camera pose: yaw and pitch (radians), distance, x-ray amount, how
/// tightly the view frames the keys rather than the whole instrument, and target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pose {
    pub(crate) yaw: f32,
    pub(crate) pitch: f32,
    pub(crate) distance: f32,
    pub(crate) xray: f32,
    pub(crate) tight: f32,
    pub(crate) target: V3,
}

impl Pose {
    fn values(&self) -> [f32; 8] {
        [self.yaw, self.pitch, self.distance, self.xray, self.tight, self.target[0], self.target[1], self.target[2]]
    }

    fn from_values(v: [f32; 8]) -> Self {
        Pose { yaw: v[0], pitch: v[1], distance: v[2], xray: v[3], tight: v[4], target: [v[5], v[6], v[7]] }
    }
}

/// What an angle shows and the label on its button.
pub(crate) struct View {
    pub(crate) angle: Angle,
    pub(crate) label: &'static str,
    focus: Option<(V3, f32)>,
    yaw: f32,
    pitch: f32,
    xray: f32,
    tight: f32,
}

/// The boxes the playing angles fit to the window: what is played, and what
/// is played together with what it sets ringing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fit {
    pub(crate) played: [V3; 2],
    pub(crate) inside: [V3; 2],
    /// Instruments played from a keyboard close their case over the keys.
    pub(crate) keyed: bool,
}

fn bounds_of<'a>(pts: impl Iterator<Item = &'a V3>) -> Option<[V3; 2]> {
    let (mut lo, mut hi, mut any) = ([f32::MAX; 3], [f32::MIN; 3], false);
    for p in pts {
        any = true;
        (0..3).for_each(|i| {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        });
    }
    any.then_some([lo, hi])
}

fn box_of<'a>(pts: impl Iterator<Item = &'a V3>) -> Option<(V3, f32)> {
    bounds_of(pts).map(|[lo, hi]| {
        (
            [(lo[0] + hi[0]) / 2., (lo[1] + hi[1]) / 2., (lo[2] + hi[2]) / 2.],
            (hi[0] - lo[0]).max(hi[1] - lo[1]).max(hi[2] - lo[2]),
        )
    })
}

fn played_faces(m: &Model) -> impl Iterator<Item = &V3> {
    m.faces.iter().filter(|f| matches!(f.tag, Some(Tag::Key(_) | Tag::Note(_)))).flat_map(|f| f.p.iter())
}

fn strings(m: &Model) -> impl Iterator<Item = &V3> {
    m.strings.iter().flat_map(|s| [&s.a, &s.b])
}

pub(crate) fn fit(m: &Model) -> Fit {
    let keys = bounds_of(m.faces.iter().filter(|f| matches!(f.tag, Some(Tag::Key(_)))).flat_map(|f| f.p.iter()));
    // Without a keyboard the whole instrument is what is played.
    let whole = [m.bounds.lo, m.bounds.hi];
    let inside = keys.and_then(|_| bounds_of(played_faces(m).chain(strings(m)))).unwrap_or(whole);
    Fit { played: keys.unwrap_or(whole), inside, keyed: keys.is_some() }
}

/// The three angles of a model: the playing surface close up, the inside
/// over it (strings, dampers and hammers through the case), and the stage
/// view the microphones are placed in.
pub(crate) fn views(m: &Model) -> [View; 3] {
    let keys = box_of(m.faces.iter().filter(|f| matches!(f.tag, Some(Tag::Key(_)))).flat_map(|f| f.p.iter()));
    let notes = box_of(played_faces(m).chain(strings(m)));
    let standing =
        m.strings.iter().filter(|s| (s.b[1] - s.a[1]).abs() > (s.b[0] - s.a[0]).hypot(s.b[2] - s.a[2])).count() * 2
            > m.strings.len();
    let (yaw, pitch) = m.view;
    let (close, inside) = match keys {
        Some((c, size)) => (
            View {
                angle: Angle::Keys,
                label: "Keys",
                focus: Some(([c[0], c[1], c[2]], size * 1.9)),
                yaw: 0.,
                pitch: 0.6,
                xray: 0.,
                tight: 1.,
            },
            // What sounds in the open is looked at from the front, with
            // the keys: an organ's pipes over its console.
            View {
                angle: Angle::Inside,
                label: if m.exposed { "Pipes" } else { "Inside" },
                focus: match notes.filter(|_| m.exposed) {
                    Some((all, reach)) => Some((all, reach * 1.3)),
                    None => Some(([c[0], c[1] + 0.1, c[2] + (m.bounds.c[2] - c[2]) * 0.55], size * 1.6)),
                },
                yaw: 0.,
                pitch: if m.exposed {
                    0.14
                } else if standing {
                    0.3
                } else {
                    0.82
                },
                xray: 1.,
                tight: 1.,
            },
        ),
        None => (
            View {
                angle: Angle::Keys,
                label: if m.strings.is_empty() { "Notes" } else { "Strings" },
                focus: notes.map(|(c, s)| (c, s * 1.35)),
                yaw: yaw * 0.5,
                pitch,
                xray: 0.,
                tight: 1.,
            },
            View {
                angle: Angle::Inside,
                label: "Inside",
                focus: notes.map(|(c, s)| (c, s * 1.5)),
                yaw: yaw * 0.25,
                pitch: pitch + 0.2,
                xray: 1.,
                tight: 1.,
            },
        ),
    };
    [
        close,
        inside,
        View {
            angle: Angle::Stage,
            label: "Stage",
            focus: None,
            yaw,
            pitch: if m.side_right { pitch } else { pitch.max(0.34) },
            xray: 0.,
            tight: 0.,
        },
    ]
}

/// A microphone as the 3D view draws it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Mic {
    /// Its strip in the mixer, from 0.
    pub slot: usize,
    pub ear: bool,
    pub muted: bool,
    pub p: V3,
    /// The direction it points in.
    pub aim: V3,
}

/// The switched-on microphones of a setup in the 3D model's frame.
pub(crate) fn mics_of(m: &Model, setup: &Microphones) -> Vec<Mic> {
    setup
        .mics
        .iter()
        .enumerate()
        .filter(|(_, r)| r.on)
        .map(|(slot, r)| {
            let ear = mics::is_ear(r);
            // The ears look where the head looks.
            let aim = if ear { mics::axis(setup.head.angle_deg, 0.) } else { mics::axis(r.azimuth, r.elevation) };
            Mic {
                slot,
                ear,
                muted: mics::send(r).is_some_and(|s| s.mute),
                p: mics::to_model(m, mic_setup::position(setup, slot)),
                aim,
            }
        })
        .collect()
}

/// The pose that frames the model (and the mics, on angles that show them).
pub(crate) fn frame(m: &Model, view: &View, mics: &[Mic]) -> Pose {
    let pose = |target: V3, distance: f32| Pose {
        yaw: view.yaw,
        pitch: view.pitch,
        distance,
        xray: view.xray,
        tight: view.tight,
        target,
    };
    if let Some((c, d)) = view.focus {
        return pose(c, d);
    }
    let (mut lo, mut hi) = (m.bounds.lo, m.bounds.hi);
    for mc in mics {
        (0..3).for_each(|i| {
            lo[i] = lo[i].min(mc.p[i]);
            hi[i] = hi[i].max(mc.p[i]);
        });
    }
    let c = [(lo[0] + hi[0]) / 2., (lo[1] + hi[1]) / 2., (lo[2] + hi[2]) / 2.];
    let size = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(hi[2] - lo[2]);
    let bc = m.bounds.c;
    let t = [bc[0] + (c[0] - bc[0]) * 0.45, bc[1], bc[2] + (c[2] - bc[2]) * 0.45];
    let reach = mics.iter().map(|mc| (mc.p[0] - t[0]).hypot(mc.p[2] - t[2])).fold(0., f32::max);
    // Stand well behind mics placed in front of the instrument, so they never sit in the lens.
    pose(t, (m.bounds.size * 1.55).max(size * 1.25).max(if m.side_right { 0. } else { reach * 3.1 }))
}

/// How far the hand has turned a camera from its usual pose, and brought it nearer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Orbit {
    pub(crate) yaw: f32,
    pub(crate) pitch: f32,
    pub(crate) zoom: f32,
}

impl Default for Orbit {
    fn default() -> Self {
        Orbit { yaw: 0., pitch: 0., zoom: 1. }
    }
}

impl Orbit {
    /// Below the floor and upside down are no use for placing mics.
    const PITCHES: (f32, f32) = (0.08, 1.5);
    const ZOOMS: (f32, f32) = (0.45, 2.);

    /// Turned further: dragging right swings the instrument right, dragging down looks from higher up.
    pub(crate) fn turned(self, yaw: f32, pitch: f32) -> Self {
        Orbit { yaw: self.yaw + yaw, pitch: self.pitch + pitch, ..self }
    }

    /// Nearer or further, by a scroll of `pixels`.
    pub(crate) fn zoom_by(&mut self, pixels: f32) {
        self.zoom = (self.zoom * (-pixels * 0.003).exp()).clamp(Self::ZOOMS.0, Self::ZOOMS.1);
    }

    /// `pose`, turned. Once turned, mics can come between the camera and the
    /// instrument from any side, so it stands well behind them all.
    pub(crate) fn apply(self, pose: Pose, mics: &[Mic]) -> Pose {
        if self == Orbit::default() {
            return pose;
        }
        let reach = mics.iter().map(|m| (m.p[0] - pose.target[0]).hypot(m.p[2] - pose.target[2])).fold(0., f32::max);
        let distance = pose.distance.max(reach * 3.1) * self.zoom;
        Pose {
            yaw: pose.yaw + self.yaw,
            pitch: (pose.pitch + self.pitch).clamp(Self::PITCHES.0, Self::PITCHES.1),
            distance: distance.max(reach * 1.4),
            ..pose
        }
    }
}

/// A camera that follows its target pose on a critically damped spring, so
/// angle changes glide and settle without overshoot.
pub(crate) struct Camera {
    x: [f32; 8],
    v: [f32; 8],
}

const SPRING: f32 = 70.;

impl Camera {
    pub(crate) fn at(p: Pose) -> Self {
        Camera { x: p.values(), v: [0.; 8] }
    }

    pub(crate) fn follow(&mut self, goal: Pose, dt: f32) {
        let (g, damp) = (goal.values(), 2. * SPRING.sqrt());
        for i in 0..8 {
            self.v[i] += (SPRING * (g[i] - self.x[i]) - damp * self.v[i]) * dt;
            self.x[i] += self.v[i] * dt;
        }
    }

    pub(crate) fn pose(&self) -> Pose {
        Pose::from_values(self.x)
    }

    /// Whether the camera has come to rest.
    pub(crate) fn settled(&self, goal: Pose) -> bool {
        let g = goal.values();
        (0..8).all(|i| (g[i] - self.x[i]).abs() < 1e-4 && self.v[i].abs() < 1e-3)
    }
}

/// A flat shape in window pixels.
pub(crate) enum Prim {
    Fill {
        pts: Vec<[f32; 2]>,
        colour: Rgba,
        outline: Option<Rgba>,
    },
    Stroke {
        pts: Vec<[f32; 2]>,
        colour: Rgba,
        width: f32,
        dashed: bool,
    },
    Circle {
        c: [f32; 2],
        r: f32,
        fill: Option<Rgba>,
        stroke: Option<(Rgba, f32)>,
    },
    Ellipse {
        c: [f32; 2],
        rx: f32,
        ry: f32,
        stroke: Rgba,
    },
    /// A rounded label with text, centred at `c`.
    Label {
        c: [f32; 2],
        scale: f32,
        text: String,
        colour: Rgba,
        border: Rgba,
    },
    /// A leader line from a sounding string to its label.
    Leader {
        pts: Vec<[f32; 2]>,
        colour: Rgba,
    },
}

/// Something under the pointer that plays a note: a key or bar face, or a string.
pub(crate) enum Hit {
    Face(Vec<[f32; 2]>, u8),
    String(Vec<[f32; 2]>, u8),
}

/// One projected frame: the shapes to paint, what each pointer position
/// plays, and where each mic landed.
pub(crate) struct Shot {
    pub(crate) prims: Vec<Prim>,
    pub(crate) hits: Vec<Hit>,
    pub(crate) mics: Vec<Option<([f32; 2], f32)>>,
    /// Where each mic's aim handle landed.
    pub(crate) aims: Vec<Option<[f32; 2]>>,
    pub(crate) projection: Projection,
    /// The instrument's extent on screen: x, y, width, height (for the self-check).
    #[cfg(feature = "check")]
    pub(crate) extent: [f32; 4],
    /// Labels and mic capsules drawn over the view: what, and x, y, width, height.
    #[cfg(feature = "check")]
    pub(crate) overlays: Vec<(String, [f32; 4])>,
    /// The instrument's faces, strings and lines as drawn, for the self-check.
    #[cfg(feature = "check")]
    pub(crate) outline: Vec<Vec<[f32; 2]>>,
}

pub(crate) struct Look<'a> {
    /// The part of the window the instrument is framed in: x, y, w, h.
    pub(crate) viewport: [f32; 4],
    pub(crate) accent: [f32; 3],
    pub(crate) body: [f32; 3],
    pub(crate) mics: &'a [Mic],
    /// The mixer strip of the selected mic.
    pub(crate) selected_mic: Option<usize>,
    pub(crate) fit: Fit,
    /// Scroll zoom over the fitted keys, and its sideways pan in pixels.
    pub(crate) zoom: f32,
    pub(crate) pan: f32,
    /// Lid Position: 0 closed, 1 as far as the model's lid is built.
    pub(crate) lid: f32,
    /// How large the mics' marks draw: smaller as the view zooms out.
    pub(crate) marks: f32,
}

/// How a frame maps the model to window pixels, and back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Projection {
    pose: Pose,
    lens: f32,
    origin: [f32; 2],
    centre: [f32; 2],
    extent_centre: [f32; 2],
    scale: f32,
    pan: f32,
}

impl Projection {
    /// Window x, y and depth of a point.
    fn project(&self, p: V3) -> [f32; 3] {
        let [qx, qy, dd] = unframed(self.pose, self.lens, self.origin)(p);
        [
            self.centre[0] + (qx - self.extent_centre[0]) * self.scale + self.pan,
            self.centre[1] + (qy - self.extent_centre[1]) * self.scale,
            dd,
        ]
    }

    /// The point at height `y` under a window position, if the pointer's ray reaches it.
    pub(crate) fn at_height(&self, sx: f32, sy: f32, y: f32) -> Option<V3> {
        let (a, b) = (
            ((sx - self.pan - self.centre[0]) / self.scale + self.extent_centre[0] - self.origin[0]) / self.lens,
            (self.origin[1] - ((sy - self.centre[1]) / self.scale + self.extent_centre[1])) / self.lens,
        );
        let (cy, s_y, cp, sp) =
            (self.pose.yaw.cos(), self.pose.yaw.sin(), self.pose.pitch.cos(), self.pose.pitch.sin());
        let (t, d) = (self.pose.target, self.pose.distance);
        // Along the ray, camera depth dd: x1 = a·dd, y2 = b·dd, z2 = d − dd.
        let slope = b * cp - sp;
        if slope.abs() < 1e-5 {
            return None;
        }
        let dd = (y - t[1] - d * sp) / slope;
        if dd <= 0.2 {
            return None;
        }
        let (x1, y2, z2) = (a * dd, b * dd, d - dd);
        let z1 = -y2 * sp + z2 * cp;
        Some([x1 * cy + z1 * s_y + t[0], y, -x1 * s_y + z1 * cy + t[2]])
    }

    /// Metres per pixel at a point, for dragging a mic up and down.
    pub(crate) fn metres_per_pixel(&self, p: V3) -> f32 {
        self.project(p)[2] / (self.lens * self.scale).max(1e-3)
    }
}

fn mix(a: [f32; 3], b: [f32; 3], u: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u, a[2] + (b[2] - a[2]) * u]
}

fn rgba(c: [f32; 3], a: f32) -> Rgba {
    [c[0], c[1], c[2], a]
}

pub(crate) fn note_name(n: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B"];
    format!("{}{}", NAMES[n as usize % 12], n as i32 / 12 - 1)
}

/// A microphone's capsule in metres, the ring round the selected one, the room
/// its number takes above it, and its aim handle's reach and dot.
const MIC_SIZE: f32 = 0.035;
const MIC_RING: f32 = 5.;
const MIC_NAME: f32 = 28.;
const AIM_REACH: f32 = 0.42;
const AIM_DOT: f32 = 5.;
/// Where the light comes from, in camera space.
const LIGHT: V3 = [-0.35, 0.78, 0.52];
/// Nearer than this to the lens, a point is not drawn.
const NEAR: f32 = 0.15;

/// `v` seen from the camera: turned by yaw about the vertical, then by pitch
/// about the horizontal. x1 = x cos(yaw) - z sin(yaw), z1 = x sin(yaw) + z cos(yaw);
/// y2 = y cos(pitch) - z1 sin(pitch), z2 = y sin(pitch) + z1 cos(pitch); returns (x1, y2, z2).
fn turn(pose: &Pose, v: V3) -> V3 {
    let (cy, sy, cp, sp) = (pose.yaw.cos(), pose.yaw.sin(), pose.pitch.cos(), pose.pitch.sin());
    let (x1, z1) = (v[0] * cy - v[2] * sy, v[0] * sy + v[2] * cy);
    [x1, v[1] * cp - z1 * sp, v[1] * sp + z1 * cp]
}

/// Perspective about `origin` with focal length `lens`, before the instrument
/// is framed: a point at camera depth dd = distance - z2 lands at
/// (ox + lens x1 / dd, oy - lens y2 / dd), and dd is returned with it.
fn unframed(pose: Pose, lens: f32, origin: [f32; 2]) -> impl Fn(V3) -> [f32; 3] + Copy {
    move |p| {
        let t = pose.target;
        let [x1, y2, z2] = turn(&pose, [p[0] - t[0], p[1] - t[1], p[2] - t[2]]);
        let dd = pose.distance - z2;
        [origin[0] + lens * x1 / dd, origin[1] - lens * y2 / dd, dd]
    }
}

/// The scale (at most `most`) that fits the extent `lo..hi` into `rect` (x, y, w, h), and the extent's centre.
fn framing(rect: [f32; 4], lo: [f32; 2], hi: [f32; 2], most: f32) -> (f32, f32, f32) {
    let (ew, eh) = ((hi[0] - lo[0]).max(1.), (hi[1] - lo[1]).max(1.));
    ((rect[2] / ew).min(rect[3] / eh).min(most), (lo[0] + hi[0]) / 2., (lo[1] + hi[1]) / 2.)
}

/// The scale and centre that fit the whole instrument, and the mics shown with
/// their names and aim handles, into `rect`.
fn fit_whole(m: &Model, look: &Look, raw: impl Fn(V3) -> [f32; 3], lens: f32, rect: [f32; 4]) -> (f32, f32, f32) {
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    let mut grow = |q: [f32; 3], up: f32| {
        if q[2] > NEAR {
            lo = [lo[0].min(q[0]), lo[1].min(q[1] - up)];
            hi = [hi[0].max(q[0]), hi[1].max(q[1])];
        }
    };
    m.faces.iter().flat_map(|fc| fc.p.iter()).for_each(|p| grow(raw(*p), 0.));
    m.strings.iter().for_each(|w| {
        grow(raw(w.a), 0.);
        grow(raw(w.b), 0.);
    });
    m.lines.iter().for_each(|l| {
        grow(raw(l.a), 0.);
        grow(raw(l.b), 0.);
    });
    for p in &m.hull {
        grow(raw([p[0], 0., p[1]]), 0.);
    }
    // Mics with room for the capsule all round, its name above and its aim handle.
    for mc in look.mics {
        let q = raw(mc.p);
        let r = lens * MIC_SIZE / q[2].max(NEAR) + MIC_RING;
        grow([q[0] - r, q[1] + r, q[2]], 2. * r);
        grow([q[0] + r, q[1] + r, q[2]], 2. * r);
        grow(raw([mc.p[0], 0., mc.p[2]]), 0.);
        let end =
            raw([mc.p[0] + mc.aim[0] * AIM_REACH, mc.p[1] + mc.aim[1] * AIM_REACH, mc.p[2] + mc.aim[2] * AIM_REACH]);
        grow([end[0] - AIM_DOT, end[1] + AIM_DOT, end[2]], 2. * AIM_DOT);
        grow([end[0] + AIM_DOT, end[1] + AIM_DOT, end[2]], 2. * AIM_DOT);
    }
    if lo[0] <= hi[0] { framing(rect, lo, hi, 1.6) } else { (1., lo[0], lo[1]) }
}

/// The playing angles fit what is played to `rect` instead: the keys, opening
/// out to the strings as the case goes transparent. `None` if none of it is in front of the lens.
fn fit_played(pose: Pose, look: &Look, raw: impl Fn(V3) -> [f32; 3], rect: [f32; 4]) -> Option<(f32, f32, f32)> {
    let inside = pose.xray.clamp(0., 1.);
    let [played, reach] = [look.fit.played, look.fit.inside];
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for corner in 0..8 {
        let at = |axis: usize, bit: usize| {
            let (a, b) = if corner >> bit & 1 == 0 {
                (played[0][axis], reach[0][axis])
            } else {
                (played[1][axis], reach[1][axis])
            };
            a + (b - a) * inside
        };
        let q = raw([at(0, 0), at(1, 1), at(2, 2)]);
        if q[2] > NEAR {
            lo = [lo[0].min(q[0]), lo[1].min(q[1])];
            hi = [hi[0].max(q[0]), hi[1].max(q[1])];
        }
    }
    (lo[0] <= hi[0]).then(|| framing(rect, lo, hi, 8.))
}

/// The camera: perspective from `pose`, then the instrument scaled about its
/// middle and centred in the viewport below a row kept for note labels, so
/// nothing runs under the bars or the deck. The tight angles blend towards the played fit.
fn camera_projection(m: &Model, pose: Pose, look: &Look) -> Projection {
    let [vx, vy, vw, vh] = look.viewport;
    let lens = vw.min(vh * 1.6) * 0.95;
    let origin = [vx + vw / 2., vy + vh * 0.52];
    let raw = unframed(pose, lens, origin);
    const LABEL_ROW: f32 = 34.;
    // A mic's number stays its size however far the view zooms out, so its row is kept outside the fit.
    let top = LABEL_ROW + if look.mics.is_empty() { 0. } else { MIC_NAME * look.marks };
    let rect = [vx + 8., vy + top, vw - 16., vh - top - 4.];
    let whole = fit_whole(m, look, raw, lens, rect);
    let tight = fit_played(pose, look, raw, rect).unwrap_or(whole);
    let u = pose.tight.clamp(0., 1.);
    Projection {
        pose,
        lens,
        origin,
        centre: [rect[0] + rect[2] / 2., rect[1] + rect[3] / 2.],
        extent_centre: [whole.1 + (tight.1 - whole.1) * u, whole.2 + (tight.2 - whole.2) * u],
        scale: (whole.0 + (tight.0 - whole.0) * u) * (1. + (look.zoom - 1.) * u),
        pan: look.pan * u,
    }
}

/// What a key, damper, hammer, pedal or note face does while played: how far
/// it moves, and the colour it is tinted towards and by how much.
#[derive(Default)]
struct Reaction {
    offset: Option<V3>,
    tint: f32,
    tint_colour: Option<[f32; 3]>,
    /// The note a click on this face plays.
    hit: Option<u8>,
}

/// What a face drawn in the painter's order is.
enum Item {
    Face { pts: Vec<[f32; 2]>, colour: Rgba, outline: bool, hit: Option<u8> },
    String { pts: Vec<[f32; 2]>, energy: f32, width: f32, colour: Option<Rgba>, note: u8 },
    Line { pts: Vec<[f32; 2]>, colour: Rgba, width: f32 },
}

/// A note named in the row above the instrument, spread so the names don't overlap.
struct Callout {
    note: u8,
    at: [f32; 2],
    energy: f32,
    width: f32,
    x: f32,
}

/// Everything one frame draws with: the model and what rings in it, the camera,
/// and how far the case is open and the view looks inside.
struct Scene<'a> {
    m: &'a Model,
    look: &'a Look<'a>,
    rings: &'a Rings,
    ped: &'a Pedals,
    projection: Projection,
    /// The lens in window pixels: the focal length scaled by the framing.
    lens: f32,
    accent: [f32; 3],
    accent_light: [f32; 3],
    /// 1 looking inside the case, 0 outside it.
    inside: f32,
    /// Shell opacity: 1 outside, 0.22 inside.
    xray: f32,
    /// Close on the keys the case is solid; looking inside it goes transparent.
    solid: f32,
    /// With the case closed, the action inside it and what stands under the keyboard are out of the picture.
    closed: f32,
}

impl<'a> Scene<'a> {
    fn new(m: &'a Model, pose: Pose, rings: &'a Rings, ped: &'a Pedals, look: &'a Look<'a>) -> Self {
        let projection = camera_projection(m, pose, look);
        let inside = pose.xray.clamp(0., 1.);
        let solid = if look.fit.keyed { pose.tight.clamp(0., 1.) * (1. - inside) } else { 0. };
        Scene {
            m,
            look,
            rings,
            ped,
            lens: projection.lens * projection.scale,
            projection,
            accent: look.accent,
            accent_light: mix(look.accent, [255.; 3], 0.45),
            inside,
            xray: 1. + (0.22 - 1.) * inside,
            solid,
            closed: 1. - solid,
        }
    }

    fn tr(&self, p: V3) -> [f32; 3] {
        self.projection.project(p)
    }

    /// The floor grid.
    fn floor_grid(&self, prims: &mut Vec<Prim>) {
        let (m, t) = (self.m, self.projection.pose.target);
        let g0 = -m.bounds.size.ceil();
        let g1 = m.bounds.size.ceil() + if m.side_right { 2. } else { 1. };
        let mut g = g0;
        while g <= g1 {
            let (a, b, c, e) = (
                self.tr([g, 0., g0 + t[2]]),
                self.tr([g, 0., g1 + t[2]]),
                self.tr([g0 + t[0], 0., g]),
                self.tr([g1 + t[0], 0., g]),
            );
            if a[2].min(b[2]).min(c[2]).min(e[2]) >= 0.3 {
                prims.push(Prim::Stroke {
                    pts: vec![[a[0], a[1]], [b[0], b[1]]],
                    colour: [208., 202., 192., 0.06],
                    width: 1.,
                    dashed: false,
                });
                prims.push(Prim::Stroke {
                    pts: vec![[c[0], c[1]], [e[0], e[1]]],
                    colour: [208., 202., 192., 0.06],
                    width: 1.,
                    dashed: false,
                });
            }
            g += 0.5;
        }
    }

    /// The instrument's shadow: its hull on the floor.
    fn shadow(&self, prims: &mut Vec<Prim>) {
        let shadow: Vec<[f32; 3]> = self.m.hull.iter().map(|p| self.tr([p[0], 0., p[1]])).collect();
        if shadow.iter().all(|q| q[2] > 0.3) {
            prims.push(Prim::Fill {
                pts: shadow.iter().map(|q| [q[0], q[1]]).collect(),
                colour: [0., 0., 0., 0.35],
                outline: None,
            });
        }
    }

    /// How a face moves and tints with the keys, dampers, hammers, pedals and notes that are down or ringing.
    fn reaction(&self, fc: &Face) -> Reaction {
        let (m, rings, ped) = (self.m, self.rings, self.ped);
        let mut r = Reaction::default();
        match fc.tag {
            Some(Tag::Key(k)) => {
                r.hit = Some(k);
                if rings.down[k as usize] {
                    r.offset = Some([0., -0.012, 0.]);
                    r.tint = 0.85;
                    r.tint_colour = Some(self.accent);
                }
            }
            Some(Tag::Damper(k)) if m.damped && rings.held(m, k, ped) => r.offset = Some(m.damper_lift),
            Some(Tag::Hammer(k)) if rings.down[k as usize] => {
                r.offset = Some([0., 0.018, 0.]);
                r.tint = 0.7;
                r.tint_colour = Some(self.accent);
            }
            Some(Tag::Pedal(p)) if ped.get(p) => {
                r.offset = Some([0., -0.02, 0.]);
                r.tint = 0.9;
                r.tint_colour = Some(YELLOW);
            }
            Some(Tag::Note(n)) => {
                r.hit = Some(n);
                let e = rings.energy[n as usize];
                if e > 0. {
                    r.tint = (e * 1.1).min(1.);
                    r.tint_colour = Some(self.accent);
                }
            }
            _ => {}
        }
        r
    }

    /// Lambert shading: the face normal in camera space, turned to face the camera, against the light.
    fn brightness(&self, fc: &Face) -> f32 {
        let (e1, e2) = (sub(fc.p[1], fc.p[0]), sub(fc.p[2], fc.p[0]));
        let n = turn(
            &self.projection.pose,
            [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]],
        );
        let mut l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-9);
        if n[2] < 0. {
            l = -l;
        }
        let lambert = ((n[0] * LIGHT[0] + n[1] * LIGHT[1] + n[2] * LIGHT[2]) / l).max(0.);
        0.38 + 0.8 * lambert
    }

    /// The face's material colour (shells blended towards the body colour), shaded, then tinted by its reaction.
    fn face_colour(&self, fc: &Face, react: &Reaction) -> [f32; 3] {
        let base = fc.mat.rgba();
        let mut col = if fc.mat.is_shell() {
            mix([base[0], base[1], base[2]], self.look.body, 0.6)
        } else {
            [base[0], base[1], base[2]]
        };
        let bright = self.brightness(fc);
        col = col.map(|v| v * bright);
        if let Some(tc) = react.tint_colour {
            col = mix(col, tc, react.tint);
        }
        col
    }

    /// The face's opacity, and how much of it is left once the parts out of the way are hidden.
    fn face_opacity(&self, fc: &Face) -> (f32, f32) {
        let look = self.look;
        let base = fc.mat.rgba();
        let under_keys = look.fit.played[0][1] - 0.09;
        // Looking inside, the lid and the pedals under the keyboard get out of the way.
        let hidden_inside = fc.mat == Mat::Lid || matches!(fc.tag, Some(Tag::Pedal(_)));
        // (A keyboard's bars, in the celesta, are inside its case too.)
        let hidden_closed = fc.mat == Mat::Plate
            || matches!(fc.tag, Some(Tag::Damper(_) | Tag::Hammer(_)))
            || (look.fit.keyed
                && ((matches!(fc.tag, Some(Tag::Note(_))) && !self.m.exposed)
                    || fc.p.iter().all(|q| q[1] < under_keys)));
        let gone = (if hidden_inside { 1. - self.inside } else { 1. }) * if hidden_closed { self.closed } else { 1. };
        let alpha =
            if fc.mat.is_shell() { (base[3] + (1. - base[3]) * self.solid) * self.xray } else { base[3] } * gone;
        (alpha, gone)
    }

    /// A face in the painter's order, or none if it is behind the lens or invisible.
    fn face_item(&self, fc: &Face) -> Option<(f32, Item)> {
        let (m, look) = (self.m, self.look);
        let react = self.reaction(fc);
        let hinge = m.lid.filter(|_| fc.tag == Some(Tag::Lid));
        let p: Vec<[f32; 3]> =
            fc.p.iter()
                .map(|q| match hinge {
                    Some(h) => self.tr(h.turned(*q, look.lid)),
                    None => self.tr(react.offset.map_or(*q, |o: V3| [q[0] + o[0], q[1] + o[1], q[2] + o[2]])),
                })
                .collect();
        if p.iter().any(|q| q[2] <= NEAR) {
            return None;
        }
        let col = self.face_colour(fc, &react);
        // Keys, pedals, bars and tone fields sit on the case or shell: draw them after the larger faces they rest on.
        // Black keys stand on the white keys, whose quads run under them: they go after the
        // white keys by more than a key's length, whatever the angle.
        let lift = match fc.tag {
            Some(Tag::Key(k)) if crate::model::is_black(k) => 0.65,
            Some(Tag::Key(_)) | Some(Tag::Pedal(_)) | Some(Tag::Note(_)) => 0.25,
            _ => 0.,
        };
        let depth = p.iter().map(|q| q[2]).sum::<f32>() / p.len() as f32 - lift;
        let (alpha, gone) = self.face_opacity(fc);
        if alpha < 0.02 {
            return None;
        }
        Some((
            depth,
            Item::Face {
                pts: p.iter().map(|q| [q[0], q[1]]).collect(),
                colour: rgba(col, alpha),
                outline: !fc.soft && gone > 0.5,
                hit: react.hit,
            },
        ))
    }

    /// A string at `u` of its length, swung sideways by its first three standing-wave modes at time `t`.
    fn string_point(s: &Wire, amp: f32, f1: f32, t: f32, u: f32) -> V3 {
        let pi = std::f32::consts::PI;
        let disp = if amp > 0. {
            amp * ((pi * u).sin() * (2. * pi * f1 * t).cos()
                + 0.35 * (2. * pi * u).sin() * (4. * pi * f1 * t + 1.).cos()
                + 0.18 * (3. * pi * u).sin() * (6. * pi * f1 * t + 2.).cos())
        } else {
            0.
        };
        [
            s.a[0] + (s.b[0] - s.a[0]) * u + s.dir[0] * disp,
            s.a[1] + (s.b[1] - s.a[1]) * u + s.dir[1] * disp,
            s.a[2] + (s.b[2] - s.a[2]) * u + s.dir[2] * disp,
        ]
    }

    /// A ringing string as a polyline in the painter's order; a sounding one also adds its label candidate.
    fn string_item(&self, s: &Wire, labels: &mut Vec<(u8, [f32; 2], f32)>) -> Option<(f32, Item)> {
        const SEG: usize = 18;
        let e = self.rings.energy[s.note as usize];
        let amp = e * self.m.amp;
        let f1 = 0.9 + 4. * (s.note as f32 - 21.) / 87.;
        let mut pts = Vec::with_capacity(SEG + 1);
        let mut depth = 0.;
        for k in 0..=SEG {
            let q = self.tr(Self::string_point(s, amp, f1, self.rings.t, k as f32 / SEG as f32));
            depth += q[2];
            pts.push(q);
        }
        if pts.iter().any(|q| q[2] <= NEAR) {
            return None;
        }
        depth /= pts.len() as f32;
        if self.closed < 0.05 {
            return None;
        }
        // Close on the keys the strings are out of sight: the row above the view names the notes.
        if e > 0.12 && self.solid < 0.5 {
            labels.push((s.note, [pts[SEG / 2][0], pts[SEG / 2][1]], e));
        }
        let width = (self.lens * 0.0022 * s.width / depth).max(0.6);
        Some((
            depth - 0.02,
            Item::String {
                pts: pts.iter().map(|q| [q[0], q[1]]).collect(),
                energy: e,
                width,
                colour: s.colour,
                note: s.note,
            },
        ))
    }

    /// A line (a prop follows the lid) in the painter's order, or none if behind the lens.
    fn line_item(&self, ln: &Line) -> Option<(f32, Item)> {
        let far = match self.m.lid.filter(|_| ln.prop) {
            Some(h) => h.turned(ln.b, self.look.lid),
            None => ln.b,
        };
        let (a, b) = (self.tr(ln.a), self.tr(far));
        if a[2] > NEAR && b[2] > NEAR {
            let mut colour = ln.colour;
            colour[3] *= if ln.prop {
                1. - self.inside
            } else if self.look.fit.keyed {
                self.closed
            } else {
                1.
            };
            return Some((
                (a[2] + b[2]) / 2.,
                Item::Line { pts: vec![[a[0], a[1]], [b[0], b[1]]], colour, width: ln.width },
            ));
        }
        None
    }

    /// Paints the items back to front, recording what each click plays.
    fn paint(&self, items: Vec<(f32, Item)>, prims: &mut Vec<Prim>, hits: &mut Vec<Hit>) {
        let (ac, al, closed) = (self.accent, self.accent_light, self.closed);
        // What lies outside the view cannot be clicked: a close view of an
        // organ's keys leaves its pipes above the frame.
        let [vx, vy, vw, vh] = self.look.viewport;
        let in_view =
            |pts: &[[f32; 2]]| pts.iter().any(|p| p[0] >= vx && p[0] <= vx + vw && p[1] >= vy && p[1] <= vy + vh);
        for (_, it) in items {
            match it {
                Item::Face { pts, colour, outline, hit } => {
                    if let Some(h) = hit.filter(|_| in_view(&pts)) {
                        hits.push(Hit::Face(pts.clone(), h));
                    }
                    prims.push(Prim::Fill { pts, colour, outline: outline.then_some([218., 212., 202., 0.18]) });
                }
                Item::String { pts, energy, width, colour, note } => {
                    hits.push(Hit::String(pts.clone(), note));
                    if energy > 0.02 {
                        prims.push(Prim::Stroke {
                            pts: pts.clone(),
                            colour: rgba(ac, 0.12 * energy + 0.05),
                            width: width + 5.,
                            dashed: false,
                        });
                        prims.push(Prim::Stroke {
                            pts,
                            colour: rgba(al, 0.55 + 0.45 * energy),
                            width: width + 0.6,
                            dashed: false,
                        });
                    } else {
                        let c = colour.unwrap_or([178., 172., 162., 0.5]);
                        prims.push(Prim::Stroke {
                            pts,
                            colour: [c[0], c[1], c[2], c[3] * closed],
                            width,
                            dashed: false,
                        });
                    }
                }
                Item::Line { pts, colour, width } => prims.push(Prim::Stroke { pts, colour, width, dashed: false }),
            }
        }
    }

    /// Instruments without strings label the ringing notes at their first face corner.
    fn note_face_labels(&self, labels: &mut Vec<(u8, [f32; 2], f32)>) {
        let mut seen = [false; 128];
        for fc in &self.m.faces {
            if let Some(Tag::Note(n)) = fc.tag {
                let e = self.rings.energy[n as usize];
                if !seen[n as usize] && e > 0.12 && self.solid < 0.5 {
                    seen[n as usize] = true;
                    let q = self.tr(fc.p[0]);
                    labels.push((n, [q[0], q[1]], e));
                }
            }
        }
    }

    /// The height of the label row: above the instrument's bounding box, and below the viewport's top.
    fn label_row(&self) -> f32 {
        let (b, mut top) = (&self.m.bounds, f32::MAX);
        for x in [b.lo[0], b.hi[0]] {
            for z in [b.lo[2], b.hi[2]] {
                top = top.min(self.tr([x, b.hi[1], z])[1]);
            }
        }
        (self.look.viewport[1] + 14.).max(top - 26.)
    }

    /// Labels for the loudest notes, in a row above the instrument, each led by a line from its string.
    fn note_labels(
        &self,
        mut labels: Vec<(u8, [f32; 2], f32)>,
        prims: &mut Vec<Prim>,
        overlays: &mut Vec<(String, [f32; 4])>,
    ) {
        let (ac, al) = (self.accent, self.accent_light);
        labels.sort_by(|a, b| b.2.total_cmp(&a.2));
        let mut chosen: Vec<Callout> = Vec::new();
        for (note, at, energy) in labels {
            if chosen.len() < 8 && !chosen.iter().any(|c| c.note == note) {
                let width = note_name(note).chars().count() as f32 * 7.5 + 16.;
                chosen.push(Callout { note, at, energy, width, x: at[0] });
            }
        }
        let row = self.label_row();
        chosen.sort_by(|a, b| a.x.total_cmp(&b.x));
        // Neighbours closer than their widths push each other apart.
        for _ in 0..8 {
            for j in 1..chosen.len() {
                let gap = (chosen[j - 1].width + chosen[j].width) / 2. + 6. - (chosen[j].x - chosen[j - 1].x);
                if gap > 0. {
                    chosen[j - 1].x -= gap / 2.;
                    chosen[j].x += gap / 2.;
                }
            }
        }
        for Callout { note, at, energy, width, x } in chosen {
            prims.push(Prim::Leader { pts: vec![at, [at[0], row + 18.], [x, row + 10.]], colour: rgba(ac, 0.55) });
            overlays.push((format!("3d:label:{}", note_name(note)), [x - width / 2., row - 10., width, 20.]));
            prims.push(Prim::Label {
                scale: 1.,
                c: [x, row],
                text: note_name(note),
                colour: rgba(al, 1.),
                border: rgba(ac, 0.4 + 0.6 * energy.min(1.)),
            });
        }
    }

    /// Where each mic's capsule (centre, radius) and aim handle land; none if behind the lens.
    fn mic_marks(&self) -> (Vec<Option<([f32; 2], f32)>>, Vec<Option<[f32; 2]>>) {
        let look = self.look;
        let mut mic_at = Vec::with_capacity(look.mics.len());
        let mut aims = Vec::with_capacity(look.mics.len());
        for mc in look.mics {
            let (p, f0) = (self.tr(mc.p), self.tr([mc.p[0], 0., mc.p[2]]));
            mic_at.push(
                (p[2] >= 0.3 && f0[2] >= 0.3)
                    .then(|| ([p[0], p[1]], (self.lens * MIC_SIZE / p[2]).max(6. * look.marks))),
            );
            let end = self.tr([
                mc.p[0] + mc.aim[0] * AIM_REACH,
                mc.p[1] + mc.aim[1] * AIM_REACH,
                mc.p[2] + mc.aim[2] * AIM_REACH,
            ]);
            aims.push((end[2] >= 0.3).then_some([end[0], end[1]]));
        }
        (mic_at, aims)
    }

    /// The two ears are one head: a dummy head between them.
    fn dummy_head(&self, mic_at: &[Option<([f32; 2], f32)>], prims: &mut Vec<Prim>) {
        let ears: Vec<&([f32; 2], f32)> =
            self.look.mics.iter().zip(mic_at).filter(|(mc, _)| mc.ear).filter_map(|(_, at)| at.as_ref()).collect();
        if let [a, b] = ears[..] {
            let c = [(a.0[0] + b.0[0]) / 2., (a.0[1] + b.0[1]) / 2.];
            let r = ((a.0[0] - b.0[0]).hypot(a.0[1] - b.0[1]) / 2.).max(10.);
            prims.push(Prim::Circle {
                c,
                r,
                fill: Some([64., 60., 56., 0.8]),
                stroke: Some(([237., 233., 227., 0.5], 1.2)),
            });
        }
    }

    /// Microphones: a stand down to the floor, a dashed aim line to its handle, the capsule and its number.
    fn microphones(
        &self,
        mic_at: &[Option<([f32; 2], f32)>],
        aims: &[Option<[f32; 2]>],
        prims: &mut Vec<Prim>,
        overlays: &mut Vec<(String, [f32; 4])>,
    ) {
        let (look, ac) = (self.look, self.accent);
        self.dummy_head(mic_at, prims);
        let dots: Vec<[f32; 4]> = mic_at.iter().flatten().map(|(c, r)| [c[0] - r, c[1] - r, 2. * r, 2. * r]).collect();
        for (i, mc) in look.mics.iter().enumerate() {
            let Some(([x, y], r)) = mic_at[i] else { continue };
            let f0 = self.tr([mc.p[0], 0., mc.p[2]]);
            let number = mc.slot + 1;
            overlays.push((format!("3d:mic:{number}"), [x - r, y - r, 2. * r, 2. * r]));
            let pale = [237., 233., 227., 0.35];
            prims.push(Prim::Stroke { pts: vec![[x, y], [f0[0], f0[1]]], colour: pale, width: 1.2, dashed: false });
            prims.push(Prim::Ellipse { c: [f0[0], f0[1]], rx: r * 1.6, ry: r * 0.5, stroke: pale });
            let selected = look.selected_mic == Some(mc.slot);
            if let Some(end) = aims[i] {
                prims.push(Prim::Stroke {
                    pts: vec![[x, y], end],
                    colour: rgba(ac, if selected { 0.9 } else { 0.5 }),
                    width: 1.,
                    dashed: true,
                });
                if selected {
                    let dot = AIM_DOT * look.marks;
                    overlays.push((format!("3d:aim:{number}"), [end[0] - dot, end[1] - dot, 2. * dot, 2. * dot]));
                    prims.push(Prim::Circle { c: end, r: dot, fill: Some(rgba(ac, 1.)), stroke: None });
                }
            }
            prims.push(Prim::Circle {
                c: [x, y],
                r,
                fill: Some(if mc.muted { [100., 95., 88., 1.] } else { [237., 233., 227., 1.] }),
                stroke: None,
            });
            if selected {
                prims.push(Prim::Circle {
                    c: [x, y],
                    r: r + MIC_RING * look.marks,
                    fill: None,
                    stroke: Some((rgba(ac, 0.9), 2.)),
                });
            }
            let text =
                if mc.ear { if mc.slot == 0 { "L".to_string() } else { "R".to_string() } } else { number.to_string() };
            let marks = look.marks;
            let w = (text.chars().count() as f32 * 7.5 + 16.) * marks;
            let taken: Vec<[f32; 4]> = dots
                .iter()
                .copied()
                .chain(overlays.iter().filter(|o| !o.0.starts_with("3d:mic:")).map(|o| o.1))
                .collect();
            let c = number_spot([x, y], r, w, marks, &taken);
            overlays.push((format!("3d:miclabel:{number}"), [c[0] - w / 2., c[1] - 10. * marks, w, 20. * marks]));
            prims.push(Prim::Label {
                c,
                scale: marks,
                text,
                colour: [237., 233., 227., 1.],
                border: [237., 233., 227., 0.5],
            });
        }
    }
}

/// Whether two boxes (x, y, w, h) do not overlap.
fn apart(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] + a[2] <= b[0] || b[0] + b[2] <= a[0] || a[1] + a[3] <= b[1] || b[1] + b[3] <= a[1]
}

/// Where a capsule's number of width `w` goes: above it, else below, right or
/// left, wherever it covers none of the `taken` boxes.
fn number_spot([x, y]: [f32; 2], r: f32, w: f32, marks: f32, taken: &[[f32; 4]]) -> [f32; 2] {
    let spots = [
        [x, y - r - 18. * marks],
        [x, y + r + 18. * marks],
        [x + r + 8. * marks + w / 2., y],
        [x - r - 8. * marks - w / 2., y],
    ];
    spots
        .into_iter()
        .find(|c| taken.iter().all(|t| apart([c[0] - w / 2., c[1] - 10. * marks, w, 20. * marks], *t)))
        .unwrap_or([x, y - r - 18. * marks])
}

/// The extent on screen of the drawn items (x, y, width, height), and each item's outline, for the self-check.
#[cfg(feature = "check")]
fn drawn_extent(items: &[(f32, Item)]) -> ([f32; 4], Vec<Vec<[f32; 2]>>) {
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    let outline: Vec<Vec<[f32; 2]>> = items
        .iter()
        .map(|(_, it)| match it {
            Item::Face { pts, .. } | Item::String { pts, .. } | Item::Line { pts, .. } => pts.clone(),
        })
        .collect();
    for p in outline.iter().flatten() {
        lo[0] = lo[0].min(p[0]);
        lo[1] = lo[1].min(p[1]);
        hi[0] = hi[0].max(p[0]);
        hi[1] = hi[1].max(p[1]);
    }
    (if lo[0] <= hi[0] { [lo[0], lo[1], hi[0] - lo[0], hi[1] - lo[1]] } else { [0.; 4] }, outline)
}

/// Projects the model from `pose` into the viewport, painter-sorted, with
/// pressed keys sunk, lifted dampers, pedals down in amber, ringing strings
/// swinging and glowing, note labels and the microphones.
pub(crate) fn shoot(m: &Model, pose: Pose, rings: &Rings, ped: &Pedals, look: &Look) -> Shot {
    let scene = Scene::new(m, pose, rings, ped, look);
    let mut prims = Vec::new();
    scene.floor_grid(&mut prims);
    scene.shadow(&mut prims);

    let mut labels: Vec<(u8, [f32; 2], f32)> = Vec::new();
    let mut items: Vec<(f32, Item)> = m.faces.iter().filter_map(|fc| scene.face_item(fc)).collect();
    items.extend(m.strings.iter().filter_map(|s| scene.string_item(s, &mut labels)));
    items.extend(m.lines.iter().filter_map(|ln| scene.line_item(ln)));
    items.sort_by(|a, b| b.0.total_cmp(&a.0));
    #[cfg(feature = "check")]
    let (extent, outline) = drawn_extent(&items);
    let mut hits = Vec::new();
    scene.paint(items, &mut prims, &mut hits);

    let mut overlays = Vec::new();
    if m.strings.is_empty() {
        scene.note_face_labels(&mut labels);
    }
    scene.note_labels(labels, &mut prims, &mut overlays);
    let (mic_at, aims) = scene.mic_marks();
    scene.microphones(&mic_at, &aims, &mut prims, &mut overlays);
    Shot {
        prims,
        hits,
        mics: mic_at,
        aims,
        projection: scene.projection,
        #[cfg(feature = "check")]
        extent,
        #[cfg(feature = "check")]
        overlays,
        #[cfg(feature = "check")]
        outline,
    }
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

impl Shot {
    /// The note under the window point, topmost first: strings within 5 px, faces by containment.
    pub(crate) fn note_at(&self, x: f32, y: f32) -> Option<u8> {
        self.hits.iter().rev().find_map(|h| match h {
            Hit::String(p, n) => near_line(p, x, y, 5.).then_some(*n),
            Hit::Face(p, n) => in_poly(p, x, y).then_some(*n),
        })
    }

    pub(crate) fn mic_at(&self, x: f32, y: f32) -> Option<usize> {
        // The nearest, for mics placed almost together.
        let reach = |m: &Option<([f32; 2], f32)>| m.map(|(c, r)| ((c[0] - x).hypot(c[1] - y), r));
        (0..self.mics.len()).filter(|i| reach(&self.mics[*i]).is_some_and(|(d, r)| d < r + 6.)).min_by(|a, b| {
            reach(&self.mics[*a])
                .map(|m| m.0)
                .partial_cmp(&reach(&self.mics[*b]).map(|m| m.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    }

    pub(crate) fn aim_at(&self, x: f32, y: f32) -> Option<usize> {
        self.aims.iter().position(|a| a.is_some_and(|c| (c[0] - x).hypot(c[1] - y) < 10.))
    }
}

fn in_poly(p: &[[f32; 2]], x: f32, y: f32) -> bool {
    let mut inside = false;
    let mut j = p.len() - 1;
    for i in 0..p.len() {
        if (p[i][1] > y) != (p[j][1] > y) && x < (p[j][0] - p[i][0]) * (y - p[i][1]) / (p[j][1] - p[i][1]) + p[i][0] {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn near_line(p: &[[f32; 2]], x: f32, y: f32, r: f32) -> bool {
    p.windows(2).any(|w| {
        let (a, b) = (w[0], w[1]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let u = (((x - a[0]) * dx + (y - a[1]) * dy) / (dx * dx + dy * dy).max(1e-9)).clamp(0., 1.);
        (a[0] + u * dx - x).hypot(a[1] + u * dy - y) < r
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;
    use crate::model::build;

    fn look_at(m: &Model) -> Look<'static> {
        Look {
            viewport: [0., 0., 1200., 700.],
            accent: YELLOW,
            body: [62., 58., 54.],
            mics: &[],
            selected_mic: None,
            fit: fit(m),
            zoom: 1.,
            pan: 0.,
            lid: 1.,
            marks: 1.,
        }
    }

    /// A point on the floor comes back from where it lands in the window.
    #[test]
    fn the_projection_inverts_at_a_height() {
        let m = build(Catalog::load().get("steinwayny").unwrap());
        let v = views(&m);
        let shot = shoot(&m, frame(&m, &v[2], &[]), &Rings::default(), &Pedals::default(), &look_at(&m));
        let p = [1.5, 1.2, -0.4];
        let q = shot.projection.project(p);
        let back = shot.projection.at_height(q[0], q[1], p[1]).unwrap();
        (0..3).for_each(|k| assert!((p[k] - back[k]).abs() < 1e-3, "{back:?}"));
    }

    #[test]
    fn pressed_key_is_found_under_the_pointer() {
        let c = Catalog::load();
        let m = build(c.get("steinwayny").unwrap());
        let v = views(&m);
        let pose = frame(&m, &v[2], &[]);
        let look = look_at(&m);
        let shot = shoot(&m, pose, &Rings::default(), &Pedals::default(), &look);
        // Some key is under the middle of the keyboard view.
        let hits = (300..900)
            .step_by(20)
            .filter_map(|x| (200..600).step_by(20).find_map(|y| shot.note_at(x as f32, y as f32)))
            .count();
        assert!(hits > 10);
    }

    /// Black keys stand on the white keys: from any angle the keyboard is seen
    /// from, each black key face is drawn after every white key face under it.
    #[test]
    fn black_keys_are_never_hidden_by_white_keys() {
        let c = Catalog::load();
        let centre = |p: &[[f32; 2]]| {
            [p.iter().map(|q| q[0]).sum::<f32>() / p.len() as f32, p.iter().map(|q| q[1]).sum::<f32>() / p.len() as f32]
        };
        for id in ["steinwayny", "su118", "ruckers", "mkii", "pschmidt"] {
            let m = build(c.get(id).unwrap());
            let v = views(&m);
            let look = look_at(&m);
            for yaw in [-1.2f32, -0.8, -0.4, 0., 0.4, 0.62, 0.8, 1.2] {
                for pitch in [0.15f32, 0.35, 0.55, 0.72, 0.9, 1.1, 1.32] {
                    let pose = Pose { yaw, pitch, ..frame(&m, &v[2], &[]) };
                    let shot = shoot(&m, pose, &Rings::default(), &Pedals::default(), &look);
                    let faces: Vec<(usize, &Vec<[f32; 2]>, u8)> = shot
                        .hits
                        .iter()
                        .enumerate()
                        .filter_map(|(i, h)| match h {
                            Hit::Face(p, n) => Some((i, p, *n)),
                            _ => None,
                        })
                        .collect();
                    for (bi, bp, bn) in faces.iter().filter(|f| crate::model::is_black(f.2)) {
                        let at = centre(bp);
                        if let Some((wi, _, wn)) = faces
                            .iter()
                            .find(|(wi, wp, wn)| !crate::model::is_black(*wn) && wi > bi && in_poly(wp, at[0], at[1]))
                        {
                            panic!(
                                "{id} yaw {yaw} pitch {pitch}: white key {wn} (draw #{wi}) covers black key {bn} (draw #{bi})"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rings_fade_after_release() {
        let c = Catalog::load();
        let m = build(c.get("steinwayny").unwrap());
        let mut r = Rings::default();
        r.strike(&m, 60, 0.9);
        r.release(60);
        for _ in 0..60 {
            r.step(&m, 1. / 60., &Pedals::default());
        }
        assert!(r.energy[60] < 0.01);
    }
}
