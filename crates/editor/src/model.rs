//! Low-poly 3D models of the instruments, in metres: x to the right as the
//! player sits, y up from the floor, z towards the player (the keyboard's
//! front edge is near z = 0). Faces are flat polygons with a material and an
//! optional tag (a key, a damper, a pedal or a sounding note); strings are
//! segments that vibrate when their note rings.
use crate::catalog::{Entry, Shape};

pub(crate) type V3 = [f32; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mat {
    Case,
    Wood,
    Lid,
    Plate,
    Felt,
    White,
    Black,
    Metal,
    Brass,
    Dark,
}

impl Mat {
    /// Base colour (0..255) and opacity.
    pub(crate) fn rgba(self) -> [f32; 4] {
        match self {
            Mat::Case => [46., 43., 40., 0.8],
            Mat::Wood => [58., 50., 44., 0.82],
            Mat::Lid => [54., 51., 47., 0.42],
            Mat::Plate => [82., 78., 72., 0.95],
            Mat::Felt => [92., 84., 80., 1.],
            Mat::White => [216., 211., 202., 1.],
            Mat::Black => [27., 25., 23., 1.],
            Mat::Metal => [146., 140., 130., 1.],
            Mat::Brass => [150., 128., 92., 1.],
            Mat::Dark => [19., 18., 16., 1.],
        }
    }

    /// The case, wood and lid take the instrument's body tint.
    pub(crate) fn is_shell(self) -> bool {
        matches!(self, Mat::Case | Mat::Wood | Mat::Lid)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pedal {
    Soft,
    Sostenuto,
    Sustain,
    /// A pedal harp's pedal, by position (D C B | E F G A).
    Harp(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tag {
    Key(u8),
    Damper(u8),
    Pedal(Pedal),
    Note(u8),
    /// A hammer head, rising when its key goes down.
    Hammer(u8),
    /// The lid, turning about its hinge with the Lid Position.
    Lid,
}

pub(crate) struct Face {
    pub(crate) p: Vec<V3>,
    pub(crate) mat: Mat,
    pub(crate) tag: Option<Tag>,
    /// Hidden faces (undersides, extrusion sides) get no outline.
    pub(crate) soft: bool,
}

pub(crate) struct Wire {
    pub(crate) a: V3,
    pub(crate) b: V3,
    pub(crate) note: u8,
    /// The direction the string swings in.
    pub(crate) dir: V3,
    pub(crate) width: f32,
    /// Harp C and F strings are coloured.
    pub(crate) colour: Option<[f32; 4]>,
}

pub(crate) struct Line {
    pub(crate) a: V3,
    pub(crate) b: V3,
    pub(crate) colour: [f32; 4],
    pub(crate) width: f32,
    /// A prop whose far end follows the lid.
    pub(crate) prop: bool,
}

/// A lid: the hinge's x and height, and the angle it is built at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LidHinge {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) angle: f32,
}

impl LidHinge {
    /// `p` of the lid as built, with the lid open at `open` (0 closed, 1 as built).
    pub(crate) fn turned(&self, p: V3, open: f32) -> V3 {
        let reach = (p[0] - self.x) / self.angle.cos();
        let a = self.angle * open;
        [self.x + reach * a.cos(), self.y + reach * a.sin(), p[2]]
    }
}

/// How a played key maps to the string or note that sounds.
pub(crate) enum KeyMap {
    Same,
    /// Diatonic harps: a black key plays the white string below it.
    White,
    /// The highest of these at or below the key (the guitar's string for a fretted note).
    Below(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Bounds3 {
    pub(crate) lo: V3,
    pub(crate) hi: V3,
    pub(crate) c: V3,
    pub(crate) size: f32,
}

pub(crate) struct Model {
    pub faces: Vec<Face>,
    pub strings: Vec<Wire>,
    pub lines: Vec<Line>,
    pub pedals: Vec<Pedal>,
    pub lid: Option<LidHinge>,
    /// Seconds a held note takes to fade by 1/e.
    pub tau: Box<dyn Fn(u8) -> f32>,
    /// Whether releasing a key damps it.
    pub damped: bool,
    /// String swing at full energy, in metres.
    pub amp: f32,
    pub map: KeyMap,
    /// The keys it answers to, past what a key map would stretch to.
    pub range: (u8, u8),
    /// Grands face the camera with their right (treble) side.
    pub side_right: bool,
    pub damper_lift: V3,
    /// The stage angle: yaw and pitch in radians.
    pub view: (f32, f32),
    pub bounds: Bounds3,
    /// The floor outline, for the shadow.
    pub hull: Vec<[f32; 2]>,
    pub notes: [bool; 128],
    /// Whether what sounds stands in the open beside the keys (an organ's
    /// pipes), not inside a case that hides it until one looks in.
    pub exposed: bool,
}

const GREY: [f32; 4] = [120., 126., 138., 0.8];

impl Model {
    fn new() -> Self {
        Model {
            faces: Vec::new(),
            strings: Vec::new(),
            lines: Vec::new(),
            pedals: Vec::new(),
            lid: None,
            tau: Box::new(|_| 3.),
            damped: true,
            amp: 0.025,
            map: KeyMap::Same,
            range: (0, 127),
            side_right: false,
            damper_lift: [0., 0.025, 0.],
            view: (0.5, 0.5),
            bounds: Bounds3 { lo: [0.; 3], hi: [0.; 3], c: [0.; 3], size: 1. },
            hull: Vec::new(),
            notes: [false; 128],
            exposed: false,
        }
    }

    fn face(&mut self, p: Vec<V3>, mat: Mat, tag: Option<Tag>, soft: bool) {
        self.faces.push(Face { p, mat, tag, soft });
    }

    fn quad(&mut self, p: [V3; 4], mat: Mat, tag: Option<Tag>) {
        self.face(p.to_vec(), mat, tag, false);
    }

    /// An axis-aligned box.
    fn cube(&mut self, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32, mat: Mat, tag: Option<Tag>) {
        let (a, b, c, d) = ([x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0]);
        let (e, f, g, h) = ([x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]);
        for q in [[a, b, c, d], [f, e, h, g], [e, a, d, h], [b, f, g, c], [d, c, g, h], [e, f, b, a]] {
            self.quad(q, mat, tag);
        }
    }

    /// A floor-plan polygon (x, z) extruded between heights y0 and y1.
    fn extrude(&mut self, poly: &[[f32; 2]], y0: f32, y1: f32, mat: Mat) {
        self.face(poly.iter().map(|p| [p[0], y1, p[1]]).collect(), mat, None, false);
        self.face(poly.iter().rev().map(|p| [p[0], y0, p[1]]).collect(), mat, None, true);
        for i in 0..poly.len() {
            let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
            self.face(vec![[p[0], y0, p[1]], [q[0], y0, q[1]], [q[0], y1, q[1]], [p[0], y1, p[1]]], mat, None, true);
        }
    }

    /// A side-view polygon (x, y) extruded between depths z0 and z1.
    fn extrude_xy(&mut self, poly: &[[f32; 2]], z0: f32, z1: f32, mat: Mat) {
        self.face(poly.iter().map(|p| [p[0], p[1], z1]).collect(), mat, None, false);
        self.face(poly.iter().rev().map(|p| [p[0], p[1], z0]).collect(), mat, None, true);
        for i in 0..poly.len() {
            let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
            self.face(vec![[p[0], p[1], z0], [q[0], q[1], z0], [q[0], q[1], z1], [p[0], p[1], z1]], mat, None, true);
        }
    }

    /// A profile (z, y) extruded across x0..x1.
    fn extrude_x(&mut self, prof: &[[f32; 2]], x0: f32, x1: f32, mat: Mat) {
        self.face(prof.iter().map(|p| [x1, p[1], p[0]]).collect(), mat, None, false);
        self.face(prof.iter().rev().map(|p| [x0, p[1], p[0]]).collect(), mat, None, false);
        for i in 0..prof.len() {
            let (p, q) = (prof[i], prof[(i + 1) % prof.len()]);
            self.face(vec![[x0, p[1], p[0]], [x0, q[1], q[0]], [x1, q[1], q[0]], [x1, p[1], p[0]]], mat, None, false);
        }
    }

    fn cylinder(&mut self, cx: f32, cz: f32, r: f32, y0: f32, y1: f32, segments: usize, mat: Mat) {
        let p: Vec<[f32; 2]> = (0..segments).map(|i| angle_point(cx, cz, r, r, i, segments)).collect();
        self.extrude(&p, y0, y1, mat);
    }

    /// A flat ellipse at height y.
    fn disc(&mut self, cx: f32, y: f32, cz: f32, rx: f32, rz: f32, mat: Mat, tag: Option<Tag>) {
        let p = (0..14)
            .map(|i| {
                let q = angle_point(cx, cz, rx, rz, i, 14);
                [q[0], y, q[1]]
            })
            .collect();
        self.face(p, mat, tag, false);
    }

    fn string(&mut self, a: V3, b: V3, note: u8, dir: V3, width: f32, colour: Option<[f32; 4]>) {
        self.strings.push(Wire { a, b, note, dir, width, colour });
    }

    fn line(&mut self, a: V3, b: V3, colour: [f32; 4], width: f32) {
        self.lines.push(Line { a, b, colour, width, prop: false });
    }

    /// White keys as flat faces with a front lip, black keys as raised boxes.
    fn keyboard(&mut self, lo: u8, hi: u8, x0: f32, x1: f32, y: f32, zb: f32, zf: f32) {
        self.keys(lo, hi, x0, x1, y, zb, zf, Mat::White, true);
    }

    /// A keyboard whose naturals are of `naturals`; `played`: its keys go
    /// down and play, where another keyboard of the same notes stays still.
    fn keys(&mut self, lo: u8, hi: u8, x0: f32, x1: f32, y: f32, zb: f32, zf: f32, naturals: Mat, played: bool) {
        let tag = |n: u8| played.then_some(Tag::Key(n));
        let whites = (lo..=hi).filter(|n| !is_black(*n)).count() as f32;
        let w = (x1 - x0) / whites;
        let mut wi = 0.;
        for n in lo..=hi {
            if is_black(n) {
                let (xc, hw) = (x0 + wi * w, w * 0.3);
                self.cube(xc - hw, y, zb, xc + hw, y + 0.014, zb + (zf - zb) * 0.62, Mat::Black, tag(n));
            } else {
                let (xa, xb) = (x0 + wi * w + 0.0015, x0 + (wi + 1.) * w - 0.0015);
                self.quad([[xa, y, zb], [xb, y, zb], [xb, y, zf], [xa, y, zf]], naturals, tag(n));
                self.face(
                    vec![[xa, y, zf], [xb, y, zf], [xb, y - 0.018, zf], [xa, y - 0.018, zf]],
                    naturals,
                    tag(n),
                    true,
                );
                wi += 1.;
            }
        }
    }

    fn pedal_set(&mut self, pedals: &[Pedal], x0: f32, y: f32, z0: f32, z1: f32, dx: f32) {
        for (k, p) in pedals.iter().enumerate() {
            let x = x0 + k as f32 * dx;
            self.cube(x - 0.022, y, z0, x + 0.022, y + 0.016, z1, Mat::Brass, Some(Tag::Pedal(*p)));
        }
        self.pedals = pedals.to_vec();
    }

    /// Bounds, floor hull and note set, once the geometry is complete.
    fn finish(mut self) -> Self {
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        let mut add = |p: &V3| {
            (0..3).for_each(|i| {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            });
        };
        self.faces.iter().flat_map(|f| f.p.iter()).for_each(&mut add);
        self.strings.iter().for_each(|s| {
            add(&s.a);
            add(&s.b);
        });
        let c = [(lo[0] + hi[0]) / 2., (lo[1] + hi[1]) / 2., (lo[2] + hi[2]) / 2.];
        self.bounds = Bounds3 { lo, hi, c, size: (hi[0] - lo[0]).max(hi[1] - lo[1]).max(hi[2] - lo[2]) };
        self.hull = convex_hull(self.faces.iter().flat_map(|f| f.p.iter().map(|p| [p[0], p[2]])).collect());
        for s in &self.strings {
            self.notes[s.note as usize] = true;
        }
        for f in &self.faces {
            if let Some(Tag::Note(n)) = f.tag {
                self.notes[n as usize] = true;
            }
        }
        self
    }

    /// The string or note a played key sounds.
    pub(crate) fn sounding(&self, key: u8) -> u8 {
        match &self.map {
            KeyMap::Same => key,
            KeyMap::White => {
                if is_black(key) {
                    key - 1
                } else {
                    key
                }
            }
            KeyMap::Below(s) => s.iter().copied().filter(|n| *n <= key).max().unwrap_or(s[0]),
        }
    }

    /// Whether the key plays anything on this model.
    pub(crate) fn plays(&self, key: u8) -> bool {
        (self.range.0..=self.range.1).contains(&key) && self.notes[self.sounding(key) as usize]
    }
}

fn angle_point(cx: f32, cz: f32, rx: f32, rz: f32, i: usize, n: usize) -> [f32; 2] {
    let a = i as f32 / n as f32 * std::f32::consts::TAU;
    [cx + rx * a.cos(), cz + rz * a.sin()]
}

pub(crate) fn is_black(n: u8) -> bool {
    matches!(n % 12, 1 | 3 | 6 | 8 | 10)
}

fn lerp(a: f32, b: f32, u: f32) -> f32 {
    a + (b - a) * u
}

fn convex_hull(mut pts: Vec<[f32; 2]>) -> Vec<[f32; 2]> {
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    let cross = |o: [f32; 2], a: [f32; 2], b: [f32; 2]| (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
    let half = |iter: &mut dyn Iterator<Item = [f32; 2]>| {
        let mut h: Vec<[f32; 2]> = Vec::new();
        for p in iter {
            while h.len() >= 2 && cross(h[h.len() - 2], h[h.len() - 1], p) <= 0. {
                h.pop();
            }
            h.push(p);
        }
        h.pop();
        h
    };
    let mut lower = half(&mut pts.iter().copied());
    let upper = half(&mut pts.iter().rev().copied());
    lower.extend(upper);
    lower
}

/// Points along an SVG path made of M, L, Q, C and Z commands.
fn sample_path(d: &str, steps: usize) -> Vec<[f32; 2]> {
    let mut tokens = Vec::new();
    let mut num = String::new();
    for ch in d.chars() {
        if ch.is_ascii_alphabetic() || ch == ' ' || ch == ',' {
            if !num.is_empty() {
                tokens.push(num.clone());
                num.clear();
            }
            if ch.is_ascii_alphabetic() {
                tokens.push(ch.to_string());
            }
        } else {
            num.push(ch);
        }
    }
    if !num.is_empty() {
        tokens.push(num);
    }
    let mut pts = Vec::new();
    let (mut i, mut cur, mut cmd) = (0, [0f32; 2], 'M');
    let n = |i: &mut usize| {
        *i += 1;
        tokens[*i - 1].parse::<f32>().unwrap_or(0.)
    };
    while i < tokens.len() {
        if let Some(c) = tokens[i].chars().next().filter(char::is_ascii_alphabetic) {
            cmd = c;
            i += 1;
            if cmd == 'Z' {
                continue;
            }
        }
        match cmd {
            'M' | 'L' => {
                cur = [n(&mut i), n(&mut i)];
                pts.push(cur);
            }
            'Q' => {
                let (c, e, s) = ([n(&mut i), n(&mut i)], [n(&mut i), n(&mut i)], cur);
                for k in 1..=steps {
                    let (u, v) = (k as f32 / steps as f32, 1. - k as f32 / steps as f32);
                    pts.push([
                        v * v * s[0] + 2. * v * u * c[0] + u * u * e[0],
                        v * v * s[1] + 2. * v * u * c[1] + u * u * e[1],
                    ]);
                }
                cur = e;
            }
            'C' => {
                let (c1, c2, e, s) = ([n(&mut i), n(&mut i)], [n(&mut i), n(&mut i)], [n(&mut i), n(&mut i)], cur);
                for k in 1..=steps {
                    let (u, v) = (k as f32 / steps as f32, 1. - k as f32 / steps as f32);
                    let b = |j: usize| {
                        v * v * v * s[j] + 3. * v * v * u * c1[j] + 3. * v * u * u * c2[j] + u * u * u * e[j]
                    };
                    pts.push([b(0), b(1)]);
                }
                cur = e;
            }
            _ => i += 1,
        }
    }
    pts
}

/// A case outline drawn sideways (keyboard on the left, tail on the right),
/// turned into a floor plan L long and W wide, keyboard edge at z = dz.
fn plan(d: &str, l: f32, w: f32, dz: f32) -> Vec<[f32; 2]> {
    let p = sample_path(d, 10);
    let (x0, x1) = p.iter().fold((f32::MAX, f32::MIN), |(a, b), q| (a.min(q[0]), b.max(q[0])));
    let (y0, y1) = p.iter().fold((f32::MAX, f32::MIN), |(a, b), q| (a.min(q[1]), b.max(q[1])));
    p.iter().map(|q| [((q[1] - y0) / (y1 - y0) - 0.5) * w, -(q[0] - x0) / (x1 - x0) * l + dz]).collect()
}

/// The front-most z where the outline crosses x (the bentside in front of the string's end).
fn depth_at(poly: &[[f32; 2]], x: f32) -> Option<f32> {
    let mut best: Option<f32> = None;
    for i in 0..poly.len() {
        let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
        if (p[0] - x) * (q[0] - x) <= 0. && p[0] != q[0] {
            let z = p[1] + (q[1] - p[1]) * (x - p[0]) / (q[0] - p[0]);
            best = Some(best.map_or(z, |b: f32| b.min(z)));
        }
    }
    best
}

const GRAND_PATH: &str =
    "M12 18 L140 18 Q154 18 154 32 L154 36 Q154 46 140 50 C118 56 100 60 86 68 C72 76 64 88 48 88 L12 88 Z";
const FORTE_PATH: &str = "M12 30 L146 30 Q152 30 152 36 C130 46 90 58 66 70 L56 76 L12 76 Z";
const HARPSI_PATH: &str = "M12 32 L150 32 L154 36 C138 42 104 52 86 60 C74 66 66 72 60 74 L12 74 Z";

struct GrandOpts {
    l: f32,
    w: f32,
    y0: f32,
    y1: f32,
    lo: u8,
    hi: u8,
    pedals: Vec<Pedal>,
    last_damper: u8,
    tau_scale: f32,
    wood: bool,
    slender: bool,
    legs4: bool,
    straight: bool,
    path: &'static str,
    manuals: u8,
    dampers: bool,
    rose: bool,
}

impl Default for GrandOpts {
    fn default() -> Self {
        GrandOpts {
            l: 2.74,
            w: 1.56,
            y0: 0.62,
            y1: 0.98,
            lo: 21,
            hi: 108,
            pedals: vec![Pedal::Soft, Pedal::Sostenuto, Pedal::Sustain],
            last_damper: 88,
            tau_scale: 1.,
            wood: false,
            slender: false,
            legs4: false,
            straight: false,
            path: GRAND_PATH,
            manuals: 1,
            dampers: true,
            rose: false,
        }
    }
}

/// Grands, fortepianos and harpsichords: the case, a fan of strings (the bass
/// crossing over unless straight-strung), dampers, keyboard, lid on its prop,
/// legs and the pedal lyre.
fn grand(o: &GrandOpts) -> Model {
    let mut m = Model::new();
    let (l, w, y0, y1) = (o.l, o.w, o.y0, o.y1);
    let mat = if o.wood { Mat::Wood } else { Mat::Case };
    let out = plan(o.path, l, w, 0.);
    let inn = plan(o.path, l - 0.08, w - 0.08, -0.04);
    m.extrude(&out, y0, y1, mat);
    m.face(
        inn.iter().map(|p| [p[0], y1 - 0.09, p[1]]).collect(),
        if o.wood { Mat::Wood } else { Mat::Plate },
        None,
        false,
    );
    let n = (o.hi - o.lo) as usize + 1;
    let (ys, kx0, kx1) = (y1 - 0.05, -w / 2. + 0.06, w / 2. - 0.06);
    for i in 0..n {
        let u = i as f32 / (n - 1) as f32;
        let xf = -w / 2. + 0.1 + (w - 0.2) * u;
        let over = if u < 0.27 && !o.straight { 0.15 * (1. - u / 0.27) } else { 0. };
        let xb = (xf + over).min(w / 2. - 0.1);
        let zf: f32 = -0.14;
        let zb = depth_at(&inn, xb).map_or(zf - 0.3, |zd| (zf - 0.08).min(zd + 0.06));
        let note = o.lo + i as u8;
        m.string([xf, ys, zf], [xb, ys + 0.012, zb], note, [0., 1., 0.], 1.6 - u, None);
        if o.dampers {
            // The action under the strings: a shank from the key's back to its hammer head.
            let hw = (w - 0.2) / n as f32 * 0.4;
            m.line([xf, y0 + 0.12, -0.02], [xf, ys - 0.03, zf - 0.11], [120., 110., 96., 0.45], 0.8);
            m.quad(
                [
                    [xf - hw, ys - 0.02, zf - 0.13],
                    [xf + hw, ys - 0.02, zf - 0.13],
                    [xf + hw, ys - 0.02, zf - 0.09],
                    [xf - hw, ys - 0.02, zf - 0.09],
                ],
                Mat::Felt,
                Some(Tag::Hammer(note)),
            );
        }
        if o.dampers && note <= o.last_damper {
            let hw = (w - 0.2) / n as f32 * 0.42;
            m.quad(
                [
                    [xf - hw, ys + 0.012, zf - 0.08],
                    [xf + hw, ys + 0.012, zf - 0.08],
                    [xf + hw, ys + 0.012, zf - 0.03],
                    [xf - hw, ys + 0.012, zf - 0.03],
                ],
                Mat::Felt,
                Some(Tag::Damper(note)),
            );
        }
    }
    m.cube(-w / 2. + 0.01, y0 - 0.02, 0., w / 2. - 0.01, y0 + 0.08, 0.19, mat, None);
    m.cube(-w / 2. + 0.01, y0 + 0.08, 0., kx0, y0 + 0.16, 0.19, mat, None);
    m.cube(kx1, y0 + 0.08, 0., w / 2. - 0.01, y0 + 0.16, 0.19, mat, None);
    // The fallboard behind the keys.
    m.cube(kx0, y0 + 0.1, -0.03, kx1, (y0 + 0.24).min(y1 - 0.02), 0., mat, None);
    m.keyboard(o.lo, o.hi, kx0, kx1, y0 + 0.1, 0., 0.17);
    if o.manuals >= 2 {
        m.keyboard(o.lo, o.hi, kx0, kx1, y0 + 0.15, -0.07, 0.07);
    }
    m.quad(
        [[-0.36, y1 + 0.01, -0.2], [0.36, y1 + 0.01, -0.2], [0.36, y1 + 0.27, -0.27], [-0.36, y1 + 0.27, -0.27]],
        Mat::Lid,
        None,
    );
    let a: f32 = 0.8;
    m.face(
        out.iter()
            .map(|p| {
                let dx = p[0] + w / 2.;
                [-w / 2. + dx * a.cos(), y1 + 0.01 + dx * a.sin(), p[1]]
            })
            .collect(),
        Mat::Lid,
        Some(Tag::Lid),
        false,
    );
    m.lid = Some(LidHinge { x: -w / 2., y: y1 + 0.01, angle: a });
    let (px, pz) = (w / 2. * 0.45, -l * 0.45);
    let dx = px + w / 2.;
    m.lines.push(Line {
        a: [px, y1, pz],
        b: [-w / 2. + dx * a.cos(), y1 + 0.01 + dx * a.sin(), pz],
        colour: [170., 176., 188., 0.7],
        width: 1.5,
        prop: true,
    });
    let lw = if o.slender { 0.03 } else { 0.05 };
    let mut legs = vec![[-w / 2. + 0.12, -0.1], [w / 2. - 0.13, -0.12], [-w / 2. + 0.3, -l + 0.3]];
    if o.legs4 {
        legs.push([w / 2. - 0.2, -l * 0.55]);
    }
    for g in legs {
        m.cube(g[0] - lw, 0., g[1] - lw, g[0] + lw, y0, g[1] + lw, mat, None);
    }
    if !o.pedals.is_empty() {
        m.cube(-0.04, 0.09, -0.32, 0.04, y0, -0.27, mat, None);
        m.cube(-0.18, 0., -0.36, 0.18, 0.09, -0.2, mat, None);
        m.pedal_set(&o.pedals, -(o.pedals.len() as f32 - 1.) * 0.045, 0.05, -0.2, -0.07, 0.09);
    }
    if o.rose {
        m.disc(0.05, y1 - 0.085, -l * 0.55, 0.06, 0.06, Mat::Dark, None);
    }
    let ts = o.tau_scale;
    m.tau = Box::new(move |n| ts * (0.6 + 6. * (1. - (n as f32 - 21.) / 87.).max(0.)));
    m.side_right = true;
    m.view = (0.62, 0.52);
    m
}

struct UprightOpts {
    w: f32,
    h: f32,
    d: f32,
    lo: u8,
    hi: u8,
    bars: bool,
    legs: bool,
    pedals: Vec<Pedal>,
}

/// Uprights and the celesta: a cabinet with the strings (or bars) standing behind the keys.
fn upright(o: &UprightOpts) -> Model {
    let mut m = Model::new();
    let (w, h, d, ky) = (o.w, o.h, o.d, 0.72);
    let base = if o.legs { 0.42 } else { 0.06 };
    m.cube(-w / 2., base, -d, w / 2., h, -0.07, Mat::Case, None);
    m.cube(-w / 2. - 0.02, h, -d - 0.02, w / 2. + 0.02, h + 0.03, -0.05, Mat::Case, None);
    m.cube(-w / 2., ky - 0.09, -0.07, w / 2., ky - 0.01, 0.15, Mat::Case, None);
    m.keyboard(o.lo, o.hi, -w / 2. + 0.07, w / 2. - 0.07, ky, -0.06, 0.12);
    m.quad(
        [[-0.3, ky + 0.2, -0.07], [0.3, ky + 0.2, -0.07], [0.3, ky + 0.4, -0.12], [-0.3, ky + 0.4, -0.12]],
        Mat::Lid,
        None,
    );
    let n = (o.hi - o.lo) as usize + 1;
    let zs = -d * 0.55;
    if o.bars {
        let cols = 13;
        for b in 0..n {
            let (c, r) = ((b % cols) as f32, (b / cols) as f32);
            let bx = -w / 2. + 0.12 + c * (w - 0.24) / cols as f32;
            let by = ky + 0.12 + r * 0.06;
            let bl = 0.05 * (1. - b as f32 / n as f32) + 0.025;
            m.cube(
                bx,
                by,
                zs,
                bx + (w - 0.24) / cols as f32 * 0.75,
                by + bl,
                zs + 0.008,
                Mat::Metal,
                Some(Tag::Note(o.lo + b as u8)),
            );
        }
    } else {
        for i in 0..n {
            let u = i as f32 / (n - 1) as f32;
            let x = -w / 2. + 0.12 + (w - 0.24) * u;
            let xb = if u < 0.3 { x + 0.22 * (1. - u / 0.3) } else { x };
            let top = h - 0.1 - (h - base - 0.5) * u.powf(1.2) * 0.75;
            let note = o.lo + i as u8;
            m.string([xb, base + 0.14, zs], [x, top, zs - 0.02], note, [0., 0., 1.], 1.6 - u, None);
            let hw = (w - 0.24) / n as f32 * 0.4;
            m.line([x, ky - 0.02, -0.08], [x, ky + 0.06, zs + 0.03], [120., 110., 96., 0.45], 0.8);
            m.quad(
                [
                    [x - hw, ky + 0.04, zs + 0.03],
                    [x + hw, ky + 0.04, zs + 0.03],
                    [x + hw, ky + 0.08, zs + 0.03],
                    [x - hw, ky + 0.08, zs + 0.03],
                ],
                Mat::Felt,
                Some(Tag::Hammer(note)),
            );
            if note < 89 {
                m.quad(
                    [
                        [x - 0.005, ky - 0.13, zs + 0.025],
                        [x + 0.005, ky - 0.13, zs + 0.025],
                        [x + 0.005, ky - 0.08, zs + 0.025],
                        [x - 0.005, ky - 0.08, zs + 0.025],
                    ],
                    Mat::Felt,
                    Some(Tag::Damper(note)),
                );
            }
        }
        m.damper_lift = [0., 0., 0.03];
    }
    if o.legs {
        for g in
            [[-w / 2. + 0.06, -0.12], [w / 2. - 0.06, -0.12], [-w / 2. + 0.06, -d + 0.06], [w / 2. - 0.06, -d + 0.06]]
        {
            m.cube(g[0] - 0.025, 0., g[1] - 0.025, g[0] + 0.025, base, g[1] + 0.025, Mat::Case, None);
        }
    } else {
        for x in [-w / 2. + 0.06, w / 2. - 0.06] {
            m.cube(x - 0.035, 0., -0.07, x + 0.035, 0.06, 0.32, Mat::Case, None);
        }
    }
    m.pedal_set(&o.pedals, -0.09, 0.03, -0.07, 0.05, 0.09);
    let bars = o.bars;
    m.tau = Box::new(move |n| if bars { 2.5 } else { 0.5 + 5. * (1. - (n as f32 - 21.) / 87.).max(0.) });
    m.view = (0.5, 0.2);
    m
}

/// Square pianos and virginals: a long box with the keyboard on the long side.
fn box_instrument(w: f32, d: f32, y0: f32, y1: f32, kx0: f32, kx1: f32, lo: u8, hi: u8, pedal: bool) -> Model {
    let mut m = Model::new();
    m.cube(-w / 2., y0, -d, w / 2., y1, 0., Mat::Wood, None);
    m.cube(kx0, y0 + 0.02, -0.14, kx1, y0 + 0.05, 0., Mat::Wood, None);
    m.keyboard(lo, hi, kx0 + 0.01, kx1 - 0.01, y0 + 0.06, -0.14, -0.005);
    let n = (hi - lo) as usize + 1;
    let ys = y1 - 0.03;
    for i in 0..n {
        let u = i as f32 / (n - 1) as f32;
        let z = lerp(-d + 0.06, -0.18, u);
        m.string(
            [lerp(-w / 2. + 0.06, -w / 2. + 0.5, u), ys, z],
            [w / 2. - 0.08 - 0.25 * u, ys, z + 0.04],
            lo + i as u8,
            [0., 1., 0.],
            1.4 - u,
            None,
        );
    }
    let a: f32 = 1.;
    m.quad(
        [
            [-w / 2., y1, -d],
            [w / 2., y1, -d],
            [w / 2., y1 + d * a.sin(), -d + d * a.cos()],
            [-w / 2., y1 + d * a.sin(), -d + d * a.cos()],
        ],
        Mat::Lid,
        None,
    );
    for g in [[-w / 2. + 0.06, -0.06], [w / 2. - 0.06, -0.06], [-w / 2. + 0.06, -d + 0.06], [w / 2. - 0.06, -d + 0.06]]
    {
        m.cube(g[0] - 0.03, 0., g[1] - 0.03, g[0] + 0.03, y0, g[1] + 0.03, Mat::Wood, None);
    }
    if pedal {
        m.pedal_set(&[Pedal::Sustain], -0.05, 0.03, -0.3, -0.18, 0.1);
    }
    m.tau = Box::new(|n| 0.5 + 3. * (1. - (n as f32 - 21.) / 87.).max(0.));
    m.view = (0.42, 0.55);
    m
}

#[derive(Clone, Copy, PartialEq)]
enum HarpKind {
    Concert,
    Celtic,
    Triple,
}

/// Harps from the side: column, curved neck, slanted soundbox, the strings
/// between them (three rows on the triple harp), pedals or levers.
fn harp(h: f32, kind: HarpKind, lo: u8, count: usize) -> Model {
    let mut m = Model::new();
    let s = h / 1.85;
    let cx = -0.34 * s;
    let ctrl = [[cx, h * 0.97], [cx + 0.3 * s, h * 1.03], [0.12 * s, h * 0.74], [0.44 * s, h * 0.83]];
    let neck_at = |t: f32| {
        let v = 1. - t;
        let b = |j: usize| {
            v * v * v * ctrl[0][j] + 3. * v * v * t * ctrl[1][j] + 3. * v * t * t * ctrl[2][j] + t * t * t * ctrl[3][j]
        };
        [b(0), b(1)]
    };
    let neck: Vec<[f32; 2]> = (0..=24).map(|k| neck_at(k as f32 / 24.)).collect();
    let band: Vec<[f32; 2]> = neck
        .iter()
        .map(|p| [p[0], p[1] + 0.035 * s])
        .chain(neck.iter().rev().map(|p| [p[0], p[1] - 0.035 * s]))
        .collect();
    m.extrude_xy(&band, -0.035 * s, 0.035 * s, Mat::Wood);
    let (s0, s1) = ([cx + 0.1 * s, 0.16 * s + 0.04], [0.45 * s, h * 0.8]);
    m.extrude_xy(
        &[
            [cx + 0.02, 0.1 * s],
            [cx + 0.22 * s, 0.1 * s],
            [s1[0] + 0.05 * s, s1[1] - 0.02],
            [s1[0] - 0.03 * s, s1[1] + 0.04 * s],
        ],
        -0.13 * s,
        0.03 * s,
        Mat::Wood,
    );
    if kind == HarpKind::Celtic {
        for c in 0..8 {
            let (y, y2) = (lerp(0.1 * s, h * 0.95, c as f32 / 8.), lerp(0.1 * s, h * 0.95, (c + 1) as f32 / 8.));
            let bow = cx - 0.07 * s * (std::f32::consts::PI * (y - 0.1 * s) / (h * 0.85)).sin();
            m.cube(bow - 0.025 * s, y, -0.03 * s, bow + 0.025 * s, y2, 0.03 * s, Mat::Wood, None);
        }
    } else {
        m.cube(cx - 0.03 * s, 0.1 * s, -0.03 * s, cx + 0.03 * s, h * 0.97, 0.03 * s, Mat::Wood, None);
        m.cube(cx - 0.05 * s, h * 0.94, -0.05 * s, cx + 0.05 * s, h * 1.03, 0.05 * s, Mat::Wood, None);
    }
    if kind == HarpKind::Concert {
        m.cube(cx - 0.08 * s, 0., -0.16 * s, 0.25 * s, 0.1 * s, 0.14 * s, Mat::Wood, None);
        m.pedal_set(&(0..7).map(Pedal::Harp).collect::<Vec<_>>(), cx - 0.02 * s, 0.02, 0.12 * s, 0.22 * s, 0.05 * s);
    } else {
        m.cube(cx - 0.05 * s, 0., -0.1 * s, 0.15 * s, 0.1 * s, 0.08 * s, Mat::Wood, None);
    }
    let whites: Vec<u8> = (lo..120).filter(|n| !is_black(*n)).take(count).collect();
    let rows: &[f32] = if kind == HarpKind::Triple { &[-0.035, 0., 0.035] } else { &[0.] };
    for (r, z) in rows.iter().enumerate() {
        let notes: Vec<u8> =
            if r == 1 { whites.iter().map(|w| w + 1).filter(|n| is_black(*n)).collect() } else { whites.clone() };
        for nt in notes {
            let wi = whites.iter().position(|w| *w == if r == 1 { nt - 1 } else { nt }).unwrap_or(0) as f32
                + if r == 1 { 0.5 } else { 0. };
            let u = wi / (whites.len() - 1) as f32;
            let x = lerp(s0[0] + 0.04 * s, s1[0] - 0.04 * s, u);
            let yb = lerp(s0[1], s1[1], (x - s0[0]) / (s1[0] - s0[0])) + 0.02;
            let mut yt = h * 0.8;
            for j in 0..neck.len() - 1 {
                if (neck[j][0] - x) * (neck[j + 1][0] - x) <= 0. {
                    let span = neck[j + 1][0] - neck[j][0];
                    yt = lerp(neck[j][1], neck[j + 1][1], (x - neck[j][0]) / if span == 0. { 1. } else { span })
                        - 0.035 * s;
                    break;
                }
            }
            let colour = match nt % 12 {
                0 => Some([243., 167., 92., 0.85]),
                5 => Some([110., 120., 140., 0.9]),
                _ => None,
            };
            if yt > yb + 0.02 {
                m.string([x, yb, z * s], [x, yt, z * s], nt, [1., 0., 0.], 0.8 + (1. - u), colour);
            }
            if kind == HarpKind::Celtic {
                m.cube(x - 0.006, yt - 0.03, 0.03 * s, x + 0.006, yt - 0.012, 0.04 * s, Mat::Brass, None);
            }
        }
    }
    if kind != HarpKind::Triple {
        m.map = KeyMap::White;
    }
    m.damped = false;
    m.amp = 0.018;
    m.tau = Box::new(|n| 1.2 + 3. * (1. - (n as f32 - 24.) / 80.).max(0.));
    m.view = (0.38, 0.1);
    m
}

fn guitar() -> Model {
    let mut m = Model::new();
    let body: Vec<[f32; 2]> = sample_path(
        "M10 50 C10 20 48 16 60 34 C66 27 82 24 94 30 C108 37 108 63 94 70 C82 76 66 73 60 66 C48 84 10 80 10 50 Z",
        10,
    )
    .iter()
    .map(|q| [(q[1] - 50.) / 60. * 0.37, 0.35 + (q[0] - 10.) / 98. * 0.49])
    .collect();
    m.extrude_xy(&body, -0.05, 0.05, Mat::Wood);
    let hole = (0..16)
        .map(|i| {
            let p = angle_point(0., 0.73, 0.042, 0.042, i, 16);
            [p[0], p[1], 0.052]
        })
        .collect();
    m.face(hole, Mat::Dark, None, false);
    m.cube(-0.026, 0.84, 0.02, 0.026, 1.28, 0.05, Mat::Wood, None);
    m.cube(-0.027, 0.66, 0.05, 0.027, 1.28, 0.058, Mat::Dark, None);
    m.cube(-0.04, 1.28, 0.01, 0.04, 1.46, 0.04, Mat::Wood, None);
    m.cube(-0.08, 0.44, 0.05, 0.08, 0.465, 0.064, Mat::Dark, None);
    let open = vec![40u8, 45, 50, 55, 59, 64];
    for (k, n) in open.iter().enumerate() {
        let u = k as f32 / 5.;
        m.string(
            [lerp(-0.03, 0.03, u), 0.455, 0.068],
            [lerp(-0.022, 0.022, u), 1.28, 0.062],
            *n,
            [1., 0., 0.],
            1.6 - u,
            None,
        );
    }
    for f in 1..=12 {
        let y = 1.28 - 0.83 * (1. - 2f32.powf(-(f as f32) / 12.));
        m.line([-0.027, y, 0.059], [0.027, y, 0.059], [170., 176., 188., 0.6], 1.);
    }
    m.line([-0.12, 0., 0.12], [0., 0.36, 0.], GREY, 2.);
    m.line([0.12, 0., 0.12], [0., 0.36, 0.], GREY, 2.);
    m.line([0., 0., -0.18], [0., 0.6, -0.06], GREY, 2.);
    m.map = KeyMap::Below(open);
    m.damped = false;
    m.amp = 0.012;
    m.tau = Box::new(|_| 2.5);
    m.view = (0.35, 0.12);
    m
}

/// A violin on its stand, scroll up: the body's outline with its corners,
/// the fingerboard, the bridge and tailpiece, and the four strings from
/// the bridge to the nut. A stopped note swings the string it is played
/// on, the highest whose open note is at or below it.
fn violin() -> Model {
    let mut m = Model::new();
    // The body: 356 mm long, its bottom at `Y0`. Half-widths along it, in
    // millimetres, from the bottom to the neck.
    const Y0: f32 = 0.3;
    const LENGTH: f32 = 0.356;
    const HALF: [(f32, f32); 20] = [
        (0., 0.),
        (0.012, 42.),
        (0.045, 74.),
        (0.1, 95.),
        (0.18, 104.),
        (0.27, 100.),
        (0.34, 88.),
        (0.385, 82.),
        (0.4, 62.),
        (0.45, 56.),
        (0.52, 54.),
        (0.58, 57.),
        (0.62, 64.),
        (0.635, 78.),
        (0.66, 76.),
        (0.72, 82.),
        (0.8, 84.),
        (0.88, 76.),
        (0.95, 55.),
        (1., 16.),
    ];
    let side = |sign: f32| HALF.map(|(u, w)| [sign * w / 1000., Y0 + u * LENGTH]);
    let body: Vec<[f32; 2]> = side(1.).into_iter().chain(side(-1.).into_iter().rev().skip(1)).collect();
    m.extrude_xy(&body, -0.017, 0.017, Mat::Wood);
    // The f-holes, either side of the bridge.
    for sign in [-1., 1.] {
        let hole = [[0.036, 0.425], [0.043, 0.43], [0.05, 0.495], [0.043, 0.49]];
        m.face(hole.iter().map(|q| [sign * q[0], q[1], 0.018]).collect(), Mat::Dark, None, false);
    }
    let (bridge, nut) = (Y0 + LENGTH - 0.195, Y0 + LENGTH - 0.195 + 0.325);
    // The neck and the fingerboard over it, the pegbox and the scroll.
    m.cube(-0.013, Y0 + LENGTH - 0.005, -0.012, 0.013, nut, 0.02, Mat::Wood, None);
    let board = [[-0.021, nut - 0.27], [0.021, nut - 0.27], [0.012, nut], [-0.012, nut]];
    m.extrude_xy(&board, 0.022, 0.03, Mat::Dark);
    m.cube(-0.013, nut, -0.012, 0.013, nut + 0.075, 0.014, Mat::Wood, None);
    m.extrude_x(
        &(0..10).map(|i| angle_point(0., nut + 0.092, 0.02, 0.02, i, 10)).collect::<Vec<_>>(),
        -0.016,
        0.016,
        Mat::Wood,
    );
    for (i, y) in [0.015, 0.032, 0.049, 0.066].into_iter().enumerate() {
        let sign = if i % 2 == 0 { -1. } else { 1. };
        m.cube(sign * 0.013, nut + y - 0.004, -0.003, sign * 0.04, nut + y + 0.004, 0.005, Mat::Dark, None);
    }
    // The bridge, the tailpiece and the chinrest.
    m.cube(-0.021, bridge - 0.002, 0.017, 0.021, bridge + 0.002, 0.05, Mat::Wood, None);
    let tail = [[-0.008, Y0 + 0.004], [0.008, Y0 + 0.004], [0.02, bridge - 0.055], [-0.02, bridge - 0.055]];
    m.extrude_xy(&tail, 0.028, 0.034, Mat::Dark);
    let rest = (0..12).map(|i| {
        let q = angle_point(-0.06, Y0 + 0.045, 0.04, 0.035, i, 12);
        [q[0], q[1], 0.024]
    });
    m.face(rest.collect(), Mat::Dark, None, false);
    let open = vec![55u8, 62, 69, 76];
    for (k, n) in open.iter().enumerate() {
        let u = k as f32 / 3.;
        m.string(
            [lerp(-0.0165, 0.0165, u), bridge, 0.052],
            [lerp(-0.008, 0.008, u), nut, 0.034],
            *n,
            [1., 0., 0.],
            1.5 - 0.8 * u,
            None,
        );
        m.line([lerp(-0.0165, 0.0165, u), bridge, 0.052], [lerp(-0.008, 0.008, u), bridge - 0.055, 0.035], GREY, 1.);
    }
    // The stand: two feet in front, one behind.
    m.line([-0.1, 0., 0.1], [0., Y0 + 0.01, 0.], GREY, 2.);
    m.line([0.1, 0., 0.1], [0., Y0 + 0.01, 0.], GREY, 2.);
    m.line([0., 0., -0.16], [0., Y0 + 0.2, -0.03], GREY, 2.);
    m.map = KeyMap::Below(open);
    m.range = (55, 101);
    // A bowed string sounds for as long as its key is held.
    m.tau = Box::new(|_| 30.);
    m.amp = 0.006;
    m.view = (0.35, 0.12);
    m
}

struct MalletOpts {
    lo: u8,
    hi: u8,
    pitch: f32,
    l0: f32,
    l1: f32,
    t: f32,
    y: f32,
    metal: bool,
    tubes: f32,
    pedal: bool,
    tau: f32,
    scale: f32,
}

/// Vibraphone, marimba, xylophone and glockenspiel: bars in keyboard order,
/// naturals in front, on rails over resonator tubes.
fn mallets(o: &MalletOpts) -> Model {
    let mut m = Model::new();
    let (whites, acc): (Vec<u8>, Vec<u8>) = (o.lo..=o.hi).partition(|n| !is_black(*n));
    let x0 = -(whites.len() as f32 * o.pitch) / 2.;
    let mat = if o.metal { Mat::Metal } else { Mat::Wood };
    let (zn, za) = (0.2 * o.scale, -0.2 * o.scale);
    let bar_len = |n: u8| lerp(o.l0, o.l1, (n - o.lo) as f32 / (o.hi - o.lo) as f32);
    let tube = |m: &mut Model, x: f32, z: f32, w: f32, n: u8| {
        if o.tubes > 0. {
            let depth = o.tubes * (1. - (n - o.lo) as f32 / (o.hi - o.lo) as f32);
            m.cube(
                x - w * 0.6,
                o.y - 0.04 - depth - 0.05,
                z - 0.03,
                x + w * 0.6,
                o.y - 0.04,
                z + 0.03,
                Mat::Case,
                None,
            );
        }
    };
    for (i, n) in whites.iter().enumerate() {
        let (x, l, w) = (x0 + (i as f32 + 0.5) * o.pitch, bar_len(*n), o.pitch * 0.4);
        m.cube(x - w, o.y, zn - l / 2., x + w, o.y + o.t, zn + l / 2., mat, Some(Tag::Note(*n)));
        tube(&mut m, x, zn, w, *n);
    }
    for n in &acc {
        let i = whites.iter().position(|w| *w == n - 1).unwrap_or(0);
        let (x, l, w) = (x0 + (i as f32 + 1.) * o.pitch, bar_len(*n), o.pitch * 0.4);
        m.cube(x - w, o.y + 0.035, za - l / 2., x + w, o.y + 0.035 + o.t, za + l / 2., mat, Some(Tag::Note(*n)));
        tube(&mut m, x, za, w, *n);
    }
    m.cube(x0 - 0.04, o.y - 0.04, zn - 0.02, -x0 + 0.04, o.y - 0.005, zn + 0.02, Mat::Case, None);
    m.cube(x0 - 0.04, o.y - 0.005, za - 0.02, -x0 + 0.04, o.y + 0.03, za + 0.02, Mat::Case, None);
    for x in [x0 - 0.04, -x0 + 0.04] {
        m.cube(x - 0.03, 0., za - 0.05, x + 0.03, o.y - 0.04, zn + 0.05, Mat::Case, None);
    }
    if o.pedal {
        m.line([0., 0.1, 0.], [0., o.y - 0.04, 0.], GREY, 2.);
        m.pedal_set(&[Pedal::Sustain], 0., 0.02, 0.05, 0.2, 0.);
    }
    m.amp = 0.;
    m.damped = o.pedal;
    let tau = o.tau;
    m.tau = Box::new(move |_| tau);
    m.view = (0.35, 0.62);
    m
}

#[derive(Clone, Copy, PartialEq)]
enum PanKind {
    Steel,
    Hand,
    Tongue,
}

/// Steel pan, hand pans and the tank drum: a shell with its tone fields.
fn pan(kind: PanKind, r: f32, h: f32, y: f32, count: usize, lo: u8, tau: f32) -> Model {
    let mut m = Model::new();
    if kind == PanKind::Steel {
        m.cylinder(0., 0., r, y - 0.32, y, 32, Mat::Metal);
        for a in [0.62f32, 2.7, 4.8] {
            m.line([0., y - 0.3, 0.], [a.cos() * 0.45, 0., a.sin() * 0.45], GREY, 2.);
        }
        let mut k = 0;
        for (cnt, ring) in [(12, 0.78f32), (12, 0.5), (5, 0.2)] {
            for j in 0..cnt {
                let a = j as f32 / cnt as f32 * std::f32::consts::TAU + ring;
                m.disc(
                    a.cos() * r * ring,
                    y + 0.002,
                    a.sin() * r * ring,
                    r * (0.13 - ring * 0.05),
                    r * 0.09,
                    Mat::Case,
                    Some(Tag::Note(lo + k)),
                );
                k += 1;
            }
        }
    } else {
        let (seg, lat) = (28, 5);
        for half in [1f32, -1.] {
            for rr in 0..lat {
                let (t0, t1) = (
                    rr as f32 / lat as f32 * std::f32::consts::FRAC_PI_2,
                    (rr + 1) as f32 / lat as f32 * std::f32::consts::FRAC_PI_2,
                );
                for j in 0..seg {
                    let (a0, a1) = (
                        j as f32 / seg as f32 * std::f32::consts::TAU,
                        (j + 1) as f32 / seg as f32 * std::f32::consts::TAU,
                    );
                    let p = |t: f32, a: f32| [r * t.cos() * a.cos(), y + half * h * t.sin(), r * t.cos() * a.sin()];
                    m.face(vec![p(t0, a0), p(t0, a1), p(t1, a1), p(t1, a0)], Mat::Metal, None, true);
                }
            }
        }
        m.disc(0., y + h * 0.98 + 0.004, 0., r * 0.18, r * 0.18, Mat::Case, Some(Tag::Note(lo)));
        for q in 1..count {
            let (a, rr) = (q as f32 / (count - 1) as f32 * std::f32::consts::TAU, r * 0.62);
            let yy = y + h * (rr / r).acos().sin() + 0.006;
            m.disc(
                a.cos() * rr,
                yy,
                a.sin() * rr,
                r * 0.15,
                r * if kind == PanKind::Tongue { 0.07 } else { 0.12 },
                Mat::Case,
                Some(Tag::Note(lo + q as u8 * 2)),
            );
        }
        m.cube(-0.04, 0., -0.04, 0.04, y - h, 0.04, Mat::Case, None);
    }
    m.amp = 0.;
    m.damped = false;
    m.tau = Box::new(move |_| tau);
    m.view = (0.3, 0.75);
    m
}

fn kalimba() -> Model {
    let mut m = Model::new();
    m.cube(-0.18, 0.7, -0.12, 0.18, 0.78, 0.12, Mat::Wood, None);
    m.cube(-0.05, 0., -0.05, 0.05, 0.7, 0.05, Mat::Case, None);
    m.disc(0., 0.781, 0.06, 0.03, 0.03, Mat::Dark, None);
    // Its twelve tines, the lowest in the middle and the rest either side in turn.
    let order = [0i32, 1, -1, 2, -2, 3, -3, 4, -4, 5, -5, 6];
    let scale = [57u8, 59, 60, 62, 64, 65, 67, 69, 71, 72, 74, 76];
    for (i, pos) in order.iter().enumerate() {
        let (x, len) = (*pos as f32 * 0.019, 0.16 - pos.abs() as f32 * 0.011);
        m.string([x, 0.795, -0.06], [x, 0.795, -0.06 + len], scale[i], [0., 1., 0.], 1.2, None);
    }
    m.line([-0.16, 0.792, -0.06], [0.16, 0.792, -0.06], [170., 176., 188., 0.8], 2.);
    m.damped = false;
    m.amp = 0.01;
    m.tau = Box::new(|_| 2.);
    m.view = (0.25, 0.8);
    m
}

#[derive(Clone, Copy, PartialEq)]
enum Stand {
    Legs,
    Cabinet,
    Cross,
}

struct ElectricOpts {
    w: f32,
    d: f32,
    y0: f32,
    lo: u8,
    hi: u8,
    profile: Vec<[f32; 2]>,
    ty: f32,
    l0: f32,
    l1: f32,
    dir: V3,
    stand: Stand,
    pedal: bool,
    amp: f32,
    tau: f32,
}

/// Electric pianos and the synth: a case profile across the width, tines or
/// reeds behind the keys, on legs, a speaker cabinet or an X stand.
fn electric(o: &ElectricOpts) -> Model {
    let mut m = Model::new();
    let (w, d, y0) = (o.w, o.d, o.y0);
    let ky = y0 + 0.06;
    m.extrude_x(&o.profile.iter().map(|p| [p[0], y0 + p[1]]).collect::<Vec<_>>(), -w / 2., w / 2., Mat::Case);
    m.cube(-w / 2. + 0.04, y0 - 0.01, 0., w / 2. - 0.04, ky - 0.004, 0.17, Mat::Case, None);
    m.keyboard(o.lo, o.hi, -w / 2. + 0.05, w / 2. - 0.05, ky, 0., 0.16);
    let n = (o.hi - o.lo) as usize + 1;
    for i in 0..n {
        let u = i as f32 / (n - 1) as f32;
        let x = -w / 2. + 0.06 + (w - 0.12) * u;
        let l = lerp(o.l0, o.l1, u);
        m.string([x, y0 + o.ty, -0.05], [x, y0 + o.ty, -0.05 - l], o.lo + i as u8, o.dir, 1.1 - u * 0.5, None);
    }
    match o.stand {
        Stand::Cabinet => m.cube(-w / 2., 0., -d, w / 2., y0 - 0.01, 0., Mat::Case, None),
        Stand::Cross => {
            for (a, b) in [
                ([-w / 3., 0., -0.3], [w / 3., y0, 0.]),
                ([w / 3., 0., -0.3], [-w / 3., y0, 0.]),
                ([-w / 3., 0., 0.1], [w / 3., y0, -0.2]),
                ([w / 3., 0., 0.1], [-w / 3., y0, -0.2]),
            ] {
                m.line(a, b, GREY, 2.);
            }
        }
        Stand::Legs => {
            for g in [
                [-w / 2. + 0.06, 0.05, -w / 2. + 0.1],
                [w / 2. - 0.06, 0.05, w / 2. - 0.1],
                [-w / 2. + 0.06, -d + 0.05, -w / 2. + 0.1],
                [w / 2. - 0.06, -d + 0.05, w / 2. - 0.1],
            ] {
                m.line([g[2], 0., g[1]], [g[0], y0, g[1]], [140., 146., 158., 0.9], 3.);
            }
        }
    }
    if o.pedal {
        m.line([0., 0.03, 0.15], [0., y0, -0.1], [120., 126., 138., 0.6], 1.5);
        m.pedal_set(&[Pedal::Sustain], 0., 0., 0.15, 0.3, 0.);
    }
    m.amp = o.amp;
    let tau = o.tau;
    m.tau = Box::new(move |_| tau);
    m.view = (0.5, 0.55);
    m
}

/// Pedals named in the research, as the model's pedals.
/// The keys of an organ's keyboard: 0 the pedalboard, 1 to 3 the manuals.
pub(crate) fn organ_keys(keyboard: usize) -> (u8, u8) {
    if keyboard == 0 { (36, 67) } else { (36, 96) }
}

/// A pipe organ: a front of pipes, one for each key of the manuals and
/// tallest in the middle, over a console of three stepped manuals and a
/// pedalboard. The keys of `keyboard` ([`organ_keys`]) are the ones played;
/// the other keyboards are drawn still.
pub(crate) fn organ(keyboard: usize) -> Model {
    pipe_organ(keyboard).finish()
}

fn pipe_organ(keyboard: usize) -> Model {
    let mut m = Model::new();
    // The console: cheeks, the panel behind the knees and the key desk.
    let (half, top) = (0.78, 1.18);
    m.cube(-half, 0., -0.5, -half + 0.05, top, 0.1, Mat::Wood, None);
    m.cube(half - 0.05, 0., -0.5, half, top, 0.1, Mat::Wood, None);
    m.cube(-half, 0., -0.5, half, top, -0.45, Mat::Case, None);
    m.cube(-half + 0.05, 0.66, -0.45, half - 0.05, 0.7, 0.02, Mat::Wood, None);
    for manual in 1..=3 {
        let step = (manual - 1) as f32;
        let (y, front) = (0.72 + 0.075 * step, -0.115 * step);
        m.cube(-0.46, y - 0.024, front - 0.15, 0.46, y - 0.004, front - 0.004, Mat::Wood, None);
        m.keys(36, 96, -0.43, 0.43, y, front - 0.14, front, Mat::White, keyboard == manual);
    }
    // The pedalboard: long wooden naturals, the sharps raised at the back.
    m.cube(-0.62, 0.02, -0.44, 0.62, 0.07, 0.3, Mat::Case, None);
    m.keys(36, 67, -0.57, 0.57, 0.09, -0.42, 0.28, Mat::Wood, keyboard == 0);
    // The case: its base, the posts and the cornice, dark behind the pipes.
    let (case, chest, roof) = (1.84, 1.3, 3.9);
    m.cube(-case, 0., -1.25, case, chest, -0.56, Mat::Wood, None);
    for x in [-case, case - 0.08] {
        m.cube(x, chest, -1.25, x + 0.08, roof, -0.56, Mat::Wood, None);
    }
    m.cube(-case, roof, -1.25, case, roof + 0.09, -0.52, Mat::Wood, None);
    m.quad([[-case, chest, -1.2], [case, chest, -1.2], [case, roof, -1.2], [-case, roof, -1.2]], Mat::Dark, None);
    // The front pipes, the lowest in the middle and the rest by turns to
    // its right and left, each an octave half as long.
    let width = |n: u8| 0.026 + 0.075 * (-(f32::from(n) - 36.) / 14.).exp2();
    let length = |n: u8| 0.3 + 2.2 * (-(f32::from(n) - 36.) / 12.).exp2();
    let gap = 0.005;
    let (mut right, mut left) = (width(36) / 2., -width(36) / 2.);
    for n in 36..=96u8 {
        let d = width(n);
        let x = match n {
            36 => 0.,
            n if n % 2 == 1 => {
                right += gap + d;
                right - d / 2.
            }
            _ => {
                left -= gap + d;
                left + d / 2.
            }
        };
        let (z, y1) = (-0.62, chest + length(n));
        let tag = Some(Tag::Note(n));
        // A rounded front: a flat face between two chamfers.
        let across = [(-0.5, -0.36), (-0.24, 0.), (0.24, 0.), (0.5, -0.36)];
        for pair in across.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (xa, za, xb, zb) = (x + a.0 * d, z + a.1 * d, x + b.0 * d, z + b.1 * d);
            m.quad([[xa, chest, za], [xb, chest, zb], [xb, y1, zb], [xa, y1, za]], Mat::Metal, tag);
        }
        // The mouth, where the pipe speaks.
        let (lip, cut) = (chest + 0.14, d * 0.3);
        let front = z + 0.002;
        m.quad(
            [
                [x - 0.2 * d, lip, front],
                [x + 0.2 * d, lip, front],
                [x + 0.2 * d, lip + cut, front],
                [x - 0.2 * d, lip + cut, front],
            ],
            Mat::Dark,
            tag,
        );
    }
    // A pipe speaks for as long as its key is held, then stops.
    m.tau = Box::new(|_| 1e6);
    m.range = organ_keys(keyboard);
    m.exposed = true;
    m.view = (0.3, 0.2);
    m
}

fn pedals_of(e: &Entry) -> Vec<Pedal> {
    e.pedals
        .iter()
        .filter_map(|p| {
            let p = p.to_lowercase();
            if p.contains("knee") {
                None
            } else if p.contains("soft") || p.contains("una corda") || p.contains("shift") {
                Some(Pedal::Soft)
            } else if p.contains("sostenuto") {
                Some(Pedal::Sostenuto)
            } else if p.contains("damper") || p.contains("sustain") || p.contains("forte") {
                Some(Pedal::Sustain)
            } else {
                None
            }
        })
        .collect()
}

/// The 3D model of a catalogue entry, at the research's size and key range.
pub(crate) fn build(e: &Entry) -> Model {
    let (lo, hi) = e.keys.unwrap_or((21, 108));
    let (length, width, height) = e.size;
    let pedals = pedals_of(e);
    let or = |v: f32, d: f32| if v > 0. { v } else { d };
    let m = match e.shape {
        Shape::Concert | Shape::Baby | Shape::OldGrand => {
            let (l, w, ts) = match e.shape {
                Shape::Concert => (2.74, 1.56, 1.),
                Shape::Baby => (2.1, 1.48, 0.85),
                _ => (2.4, 1.38, 0.7),
            };
            let old = e.shape == Shape::OldGrand;
            grand(&GrandOpts {
                l: or(length, e.length.unwrap_or(l)),
                w: or(width, w),
                lo,
                hi,
                pedals: if pedals.is_empty() { vec![Pedal::Soft, Pedal::Sustain] } else { pedals },
                last_damper: hi.min(88),
                tau_scale: ts,
                wood: old,
                slender: old,
                legs4: old,
                ..Default::default()
            })
        }
        Shape::Forte => grand(&GrandOpts {
            l: or(length, e.length.unwrap_or(2.2)),
            w: or(width, 1.),
            y0: 0.66,
            y1: 0.9,
            lo,
            hi,
            pedals,
            last_damper: hi,
            tau_scale: 0.45,
            wood: true,
            slender: true,
            legs4: true,
            straight: true,
            path: FORTE_PATH,
            ..Default::default()
        }),
        Shape::Harpsichord => grand(&GrandOpts {
            l: or(length, 2.3),
            w: or(width, 0.92),
            y0: 0.72,
            y1: 0.94,
            lo,
            hi,
            pedals: Vec::new(),
            tau_scale: 0.5,
            wood: true,
            slender: true,
            legs4: true,
            straight: true,
            path: HARPSI_PATH,
            manuals: e.manuals,
            rose: true,
            ..Default::default()
        }),
        Shape::Upright => upright(&UprightOpts {
            w: or(width, 1.52),
            h: or(height, 1.18),
            d: or(length, 0.6),
            lo,
            hi,
            bars: false,
            legs: false,
            pedals: if pedals.is_empty() { vec![Pedal::Soft, Pedal::Sostenuto, Pedal::Sustain] } else { pedals },
        }),
        Shape::Celesta => upright(&UprightOpts {
            w: or(width, 1.),
            h: or(height, 1.05),
            d: or(length, 0.48),
            lo,
            hi,
            bars: true,
            legs: true,
            pedals: vec![Pedal::Sustain],
        }),
        Shape::ToyPiano => {
            let mut m = grand(&GrandOpts {
                l: 0.62,
                w: 0.52,
                y0: 0.32,
                y1: 0.48,
                lo: 60,
                hi: 84,
                dampers: false,
                straight: true,
                tau_scale: 0.3,
                pedals: Vec::new(),
                ..Default::default()
            });
            m.damped = false;
            m
        }
        Shape::Square | Shape::Virginal => {
            let virginal = e.shape == Shape::Virginal;
            let w = or(length.max(width), if virginal { 1.55 } else { 1.75 });
            let d = if length > 0. && width > 0. {
                length.min(width)
            } else if virginal {
                0.5
            } else {
                0.66
            };
            let kw = (w * 0.7).min((hi - lo + 1) as f32 * 7. / 12. * 0.0225);
            let kx0 = if virginal { -0.4 * (w / 1.55).min(1.) } else { -w / 2. + 0.03 };
            box_instrument(
                w,
                d,
                if virginal { 0.72 } else { 0.62 },
                if virginal { 0.92 } else { 0.86 },
                kx0,
                kx0 + kw,
                lo,
                hi,
                !virginal,
            )
        }
        Shape::ConcertHarp => {
            let mut m = harp(1.85, HarpKind::Concert, 24, 47);
            m.range = (24, 103);
            m
        }
        Shape::CelticHarp => {
            let mut m = harp(1.25, HarpKind::Celtic, 36, 34);
            m.range = (36, 93);
            m
        }
        Shape::TripleHarp => harp(1.75, HarpKind::Triple, 31, 34),
        Shape::Guitar => {
            let mut m = guitar();
            m.range = (40, 84);
            m
        }
        Shape::Vibraphone => mallets(&MalletOpts {
            lo: 53,
            hi: 89,
            pitch: 0.045,
            l0: 0.36,
            l1: 0.18,
            t: 0.012,
            y: 0.86,
            metal: true,
            tubes: 0.3,
            pedal: true,
            tau: 5.,
            scale: 1.,
        }),
        Shape::Marimba => mallets(&MalletOpts {
            lo: 36,
            hi: 96,
            pitch: 0.06,
            l0: 0.5,
            l1: 0.25,
            t: 0.025,
            y: 0.88,
            metal: false,
            tubes: 0.7,
            pedal: false,
            tau: 0.9,
            scale: 1.2,
        }),
        Shape::Xylophone => mallets(&MalletOpts {
            lo: 65,
            hi: 108,
            pitch: 0.045,
            l0: 0.3,
            l1: 0.17,
            t: 0.025,
            y: 0.86,
            metal: false,
            tubes: 0.15,
            pedal: false,
            tau: 0.5,
            scale: 0.9,
        }),
        Shape::Glockenspiel => {
            let mut m = mallets(&MalletOpts {
                lo: 79,
                hi: 108,
                pitch: 0.03,
                l0: 0.16,
                l1: 0.1,
                t: 0.008,
                y: 0.9,
                metal: true,
                tubes: 0.,
                pedal: false,
                tau: 3.,
                scale: 0.6,
            });
            m.cube(-0.3, 0.86, -0.22, 0.3, 0.885, 0.22, Mat::Case, None);
            m
        }
        Shape::SteelDrum => pan(PanKind::Steel, 0.3, 0., 0.86, 29, 61, 1.6),
        Shape::HandPan => pan(PanKind::Hand, 0.27, 0.12, 0.8, 9, 57, 3.),
        Shape::TankDrum => pan(PanKind::Tongue, 0.2, 0.1, 0.78, 9, 52, 2.5),
        Shape::Spacedrum => pan(PanKind::Hand, 0.25, 0.11, 0.8, 9, 55, 3.),
        Shape::Kalimba => kalimba(),
        Shape::StagePiano | Shape::SuitcasePiano => electric(&ElectricOpts {
            w: 1.3,
            d: 0.58,
            y0: 0.66,
            lo: 28,
            hi: 100,
            profile: vec![[0.17, 0.], [-0.58, 0.], [-0.58, 0.2], [0.17, 0.14]],
            ty: 0.1,
            l0: 0.18,
            l1: 0.05,
            dir: [0., 1., 0.],
            stand: if e.shape == Shape::SuitcasePiano { Stand::Cabinet } else { Stand::Legs },
            pedal: true,
            amp: 0.008,
            tau: 2.5,
        }),
        Shape::ReedPiano => electric(&ElectricOpts {
            w: 1.2,
            d: 0.52,
            y0: 0.62,
            lo: 33,
            hi: 96,
            profile: vec![[0.17, 0.], [-0.52, 0.], [-0.52, 0.14], [-0.12, 0.26], [0.17, 0.16]],
            ty: 0.09,
            l0: 0.08,
            l1: 0.03,
            dir: [0., 1., 0.],
            stand: Stand::Legs,
            pedal: true,
            amp: 0.008,
            tau: 1.4,
        }),
        Shape::Clavinet => electric(&ElectricOpts {
            w: 1.05,
            d: 0.42,
            y0: 0.66,
            lo: 29,
            hi: 88,
            profile: vec![[0.17, 0.], [-0.42, 0.], [-0.42, 0.16], [0.17, 0.1]],
            ty: 0.08,
            l0: 0.3,
            l1: 0.1,
            dir: [0., 1., 0.],
            stand: Stand::Legs,
            pedal: false,
            amp: 0.008,
            tau: 1.2,
        }),
        Shape::Pianet => electric(&ElectricOpts {
            w: 0.95,
            d: 0.4,
            y0: 0.66,
            lo: 29,
            hi: 88,
            profile: vec![[0.17, 0.], [-0.4, 0.], [-0.4, 0.14], [0.17, 0.11]],
            ty: 0.08,
            l0: 0.06,
            l1: 0.025,
            dir: [0., 1., 0.],
            stand: Stand::Legs,
            pedal: false,
            amp: 0.008,
            tau: 0.8,
        }),
        Shape::Synth => electric(&ElectricOpts {
            w: 1.,
            d: 0.32,
            y0: 0.78,
            lo: 36,
            hi: 96,
            profile: vec![[0.17, 0.], [-0.3, 0.], [-0.3, 0.07], [0.17, 0.05]],
            ty: 0.2,
            l0: 0.25,
            l1: 0.25,
            dir: [0., 0., 1.],
            stand: Stand::Cross,
            pedal: false,
            amp: 0.02,
            tau: 1.5,
        }),
        Shape::PipeOrgan => pipe_organ(crate::console::MAIN_MANUAL),
        Shape::Violin => violin(),
    };
    m.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;

    #[test]
    fn every_instrument_builds_a_playable_model() {
        for e in Catalog::load().entries() {
            let m = build(e);
            assert!(!m.faces.is_empty(), "{}", e.id);
            assert!(m.notes.iter().any(|n| *n), "{} plays no note", e.id);
            assert!(m.bounds.size > 0.1 && m.bounds.size < 5., "{} size {}", e.id, m.bounds.size);
            assert!(m.faces.iter().flat_map(|f| f.p.iter()).all(|p| p.iter().all(|v| v.is_finite())), "{}", e.id);
        }
    }

    #[test]
    fn keys_map_to_sounding_strings() {
        let c = Catalog::load();
        let harp = build(c.get("harp").unwrap());
        assert_eq!(harp.sounding(61), 60);
        let guitar = build(c.get("alhambra").unwrap());
        assert_eq!(guitar.sounding(52), 50);
        let violin = build(c.get("violin").unwrap());
        assert_eq!((violin.sounding(60), violin.sounding(69), violin.sounding(100)), (55, 69, 76));
        assert!(!violin.plays(54) && violin.plays(101) && !violin.plays(102));
    }
}
