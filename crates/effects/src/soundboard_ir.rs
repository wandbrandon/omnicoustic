//! Soundboard impulse response per microphone.
//!
//! A finite-difference model of the soundboard plate is struck at a bridge
//! node and its velocity field is radiated to the microphone (plus its lid
//! and floor images). The result is post-processed into one impulse per
//! microphone. Stages, in order:
//! * Grid spacing from the stability limit, the tail-cut outline (outside
//!   nodes), bridge nodes and the excitation node.
//! * 5-point Laplacian, the static deflection under uniform load on the
//!   inside nodes (normalised to 1) as rigidity profile, row scaling, the
//!   damping operator `A` (outside rows cleared) and the stiffness `B = L·A`.
//! * Derivative of a sampled Gaussian force pulse.
//! * Listeners (mic, pressure-gradient partner, lid and floor images, plate
//!   occlusion weights) and node distances.
//! * Explicit damped plate update in 64-step blocks under a smoothstep fade
//!   window, with monopole/dipole radiation through cos² fractional delays.
//! * Trim and 3 ms fade; gradient pairs (difference, leaky integrator);
//!   pattern mix; onset alignment; spectral whitening, magnitude
//!   compression, EQ curves and decay-envelope correction; L1 level
//!   normalisation; resampling.
//!
//! The static deflection is a conjugate gradient in f32, and the shaping
//! runs on a real FFT. The resampler is [`crate::pqresample`]: the head
//! response goes through it as six interleaved channels, the impulses one by
//! one, and both keep its zero-padded length.

use crate::Error;
use crate::pqresample::{resample, resample_interleaved};
use dsp::math::db_to_gain;
use dsp::math::dot;
use dsp::signal::one_pole::OnePole;
use library::instrument::Plate;
use library::{Boundary, Curve};
use std::collections::BTreeMap;
use std::f64::consts::PI;

/// One microphone as the synthesiser sees it.
#[derive(Clone, Debug)]
pub struct SbMic {
    /// Position in plate coordinates.
    pub position: [f32; 3],
    /// Axis for the pressure-gradient partner.
    pub axis: [f32; 3],
    /// A second gradient partner's axis: the binaural ears get (−1, 0, 0)
    /// and (0, −1, 0).
    pub axis2: Option<[f32; 3]>,
    /// Pressure (0) to gradient (1) mix.
    pub pattern: f32,
    /// Mic-model response curve (dB over Hz), components 1 or 2.
    pub response: Vec<Curve>,
    /// Set on the mic's preset entry; suppresses whitening.
    pub flag: bool,
    /// Whitening exponent: the group's for mic model 0, 0 for a flagged mic,
    /// else the mic model's own.
    pub whiten: f32,
}

/// Everything the synthesiser needs: the string group's plate as stored,
/// and what the group, the preset and the mics make of it.
#[derive(Clone, Debug)]
pub struct SbParams {
    pub plate: Plate,
    /// Output rate, Hz.
    pub out_rate: f32,
    /// The group's soundboard width, height (plus the wall offset) and
    /// length, m.
    pub width: f32,
    pub height: f32,
    pub length: f32,
    pub lid_angle_deg: f32,
    pub lid_mix: f32,
    /// Direct, lid and floor image gains at the lid mix.
    pub image_gains: [f32; 3],
    /// m/s.
    pub sound_speed: f32,
    /// The plate's modes vector starts with 2.
    pub dipole: bool,
    /// The plate's equaliser, one curve per component.
    pub eq: Vec<Curve>,
    /// The pressure-gradient partner's offset, m (0.0085; 0.003 for the
    /// binaural ears).
    pub gradient_offset: f32,
    pub frac_delays: bool,
    pub per_mic_onsets: bool,
    pub floor_image: bool,
    pub mics: Vec<SbMic>,
    /// The binaural head (two ears with two gradient axes each), or `None`.
    pub head: Option<HeadResponse>,
}

/// The binaural head's response: a six-channel sample (left ear channels
/// 0–2, right ear 3–5) at `rate`, and three beam angles per ear in degrees.
#[derive(Clone, Debug)]
pub struct HeadResponse {
    pub rate: f32,
    pub channels: Vec<Vec<f32>>,
    pub angles: [f32; 6],
    /// The beams' y is negated.
    pub turned: bool,
}

/// Air density, kg/m³.
const RHO: f32 = 1.204_778_2;

type Sparse = Vec<BTreeMap<usize, f32>>;

struct Grid {
    h: f32,
    dt: f32,
    nx: usize,
    ny: usize,
    nodes: usize,
    inside: Vec<usize>,
    outside: Vec<usize>,
    bridge: Vec<usize>,
    cut_x: f32,
    cut_y: f32,
    excite: usize,
}

fn round_half_up(v: f64) -> i64 {
    (v + 0.5).floor() as i64
}

/// Grid spacing, outline, bridge and excitation nodes.
fn grid(p: &SbParams) -> Result<Grid, Error> {
    let k = if p.plate.cfl == 1.0 {
        0.224_999_99f32
    } else if p.plate.cfl == 0.5 {
        0.449_999_99
    } else {
        return Err(Error::Cfl);
    };
    let dt = 1.0 / p.plate.sim_rate;
    let s = (((p.plate.rib + p.plate.thickness) * p.plate.stiffness * dt) as f64 / (12f64.sqrt() * k as f64)) as f32;
    let h0 = s.sqrt();
    let mut nx = round_half_up((p.width / h0) as f64) as f32;
    if nx == 0.0 {
        // Any positive value: it truncates to zero columns below.
        nx = f32::MIN_POSITIVE;
    }
    let nx = nx as usize;
    let h = p.width / nx as f32;
    let ny = round_half_up((p.length / h + 1e-4) as f64).max(1) as usize;
    let nodes = (nx + 1) * (ny + 1);
    // Outline.
    let (fa, fb) = (p.plate.cut_a, p.plate.cut_b);
    let (cx, cyn, c1);
    if 1.0 <= fa * fb {
        cx = 1.0 / (nx as f32 * 2.0);
        cyn = (ny * 2) as f32;
        c1 = 1.0;
    } else {
        let f = 1.0 - fa * fb;
        cx = (1.0 - fb) / (nx as f32 * f);
        cyn = ny as f32 * f;
        c1 = 1.0 - fa;
    }
    let cut_x = cx / h;
    let cut_y = (c1 / cyn) / h;
    let mut inside = Vec::new();
    let mut outside = Vec::new();
    for ix in 0..=nx {
        for iy in 0..=ny {
            let i = (nx + 1) * iy + ix;
            if ix == 0 || ix >= nx || iy == 0 || iy >= ny || 1.0 < iy as f32 * (c1 / cyn) + ix as f32 * cx {
                outside.push(i);
            } else {
                inside.push(i);
            }
        }
    }
    let b = p.plate.bridge;
    let x0 = round_half_up((nx as f32 * b[0]) as f64);
    let mut yy = round_half_up((ny as f32 * b[2]) as f64);
    let y1 = round_half_up((ny as f32 * b[3]) as f64);
    let span = yy - y1;
    if span < 1 {
        return Err(Error::BridgeRows);
    }
    let x1 = round_half_up((nx as f32 * b[1]) as f64);
    let mut bridge = Vec::new();
    let mut k = 0i64;
    while yy >= y1 {
        let dx = round_half_up((k as f32 * ((x1 - x0) as f32 / span as f32)) as f64);
        bridge.push(((nx as i64 + 1) * yy + dx + x0) as usize);
        k += 1;
        yy -= 1;
    }
    let target = round_half_up(((p.length * p.plate.excite_row) / h) as f64);
    let mut best = (i64::MAX, None);
    for &v in &bridge {
        let d = (v / (nx + 1)) as i64 - target;
        if d.abs() < best.0 {
            best = (d.abs(), Some(v));
        }
    }
    Ok(Grid { h, dt, nx, ny, nodes, inside, outside, bridge, cut_x, cut_y, excite: best.1.ok_or(Error::NoExcitation)? })
}

/// gmm `wsvector::w`: writing an exact zero erases the entry.
fn put(row: &mut BTreeMap<usize, f32>, j: usize, v: f32) {
    if v == 0.0 {
        row.remove(&j);
    } else {
        row.insert(j, v);
    }
}

/// gmm `mult(A, x, y)` on a row matrix: each row's stored entries in order, fused.
fn mult(m: &[Vec<(usize, f32)>], x: &[f32], y: &mut [f32]) {
    for (row, out) in m.iter().zip(y.iter_mut()) {
        *out = row.iter().fold(0.0f32, |s, &(j, v)| x[j].mul_add(v, s));
    }
}

/// gmm `cg` with identity preconditioners in f32: stops when
/// ‖r‖ <= ‖b‖ · 1e-7f, with no iteration limit.
fn conjugate_gradient(a: &[Vec<(usize, f32)>], x: &mut [f32], b: &[f32]) {
    let n = x.len();
    let bb = dot(b, b);
    let rhs_norm = bb.abs().sqrt() as f64;
    if bb == 0.0 {
        x.fill(0.0);
        return;
    }
    let resmax = 1e-7f32 as f64;
    // r = A(−x) + b.
    let neg: Vec<f32> = x.iter().map(|v| v * -1.0).collect();
    let mut r = vec![0.0f32; n];
    mult(a, &neg, &mut r);
    r.iter_mut().zip(b).for_each(|(r, b)| *r += b);
    let mut z = r.clone();
    let mut rho = dot(&z, &r);
    let mut p = z.clone();
    let mut q = vec![0.0f32; n];
    let mut rho_1 = 0.0f32;
    let mut first = true;
    loop {
        let res = dot(&r, &r).sqrt() as f64;
        if res.abs() <= rhs_norm * resmax {
            return;
        }
        if !first {
            z.copy_from_slice(&r);
            rho = dot(&z, &r);
            let beta = rho / rho_1;
            // p = z + β p, fused.
            p.iter_mut().zip(&z).for_each(|(p, z)| *p = beta.mul_add(*p, *z));
        }
        mult(a, &p, &mut q);
        let alpha = rho / dot(&q, &p);
        x.iter_mut().zip(&p).for_each(|(x, p)| *x = p.mul_add(alpha, *x));
        r.iter_mut().zip(&q).for_each(|(r, q)| *r = (-q).mul_add(alpha, *r));
        rho_1 = rho;
        first = false;
    }
}

/// Returns (B, A, rigidity shape).
fn operators(g: &Grid, p: &SbParams) -> (Sparse, Sparse, Vec<f32>) {
    let n = g.nodes as i64;
    // Row stride nx + 1: horizontal neighbours ±1, vertical ±w, diagonal
    // ±w±1.
    let w = (g.nx + 1) as i64;
    let p5 = p.plate.cfl;
    let diag_w = (1.0 - p5) * 0.5;
    let mut l: Sparse = vec![BTreeMap::new(); g.nodes];
    for i in 0..n {
        let row = &mut l[i as usize];
        put(row, i as usize, p5.mul_add(-4.0, diag_w * -4.0));
        for j in [i - 1, i + 1, i - w, i + w] {
            if j >= 0 && j < n {
                put(row, j as usize, p5);
            }
        }
        for j in [i - w - 1, i - w + 1, i + w - 1, i + w + 1] {
            if j >= 0 && j < n {
                let v = diag_w + row.get(&(j as usize)).copied().unwrap_or(0.0);
                put(row, j as usize, v);
            }
        }
    }
    // Static deflection on the inside nodes: L_II x = -1 (gmm CG on the
    // sub-matrix, copied into sparse rows sorted by their sub-index).
    let idx: BTreeMap<usize, usize> = g.inside.iter().enumerate().map(|(k, &v)| (v, k)).collect();
    let sub: Vec<Vec<(usize, f32)>> = g
        .inside
        .iter()
        .map(|&r| {
            let mut row: Vec<(usize, f32)> = l[r].iter().filter_map(|(c, &v)| idx.get(c).map(|&j| (j, v))).collect();
            row.sort_by_key(|e| e.0);
            row
        })
        .collect();
    let mut x = vec![0.0f32; g.inside.len()];
    conjugate_gradient(&sub, &mut x, &vec![-1.0; g.inside.len()]);
    let mx = x.iter().fold(0.0f32, |m, v| if v.abs() <= m { m } else { v.abs() });
    let mut shape = vec![0.0f32; g.nodes];
    for (k, &v) in g.inside.iter().enumerate() {
        shape[v] = x[k];
    }
    let inv = 1.0 / mx;
    for v in &mut shape {
        *v *= inv;
    }
    for (i, row) in l.iter_mut().enumerate() {
        let s = p.plate.thickness * (shape[i].mul_add(p.plate.rigidity_ratio - 1.0, 1.0) / p.plate.rigidity_ratio);
        for v in row.values_mut() {
            *v *= s;
        }
    }
    let s = (p.plate.thickness + p.plate.rib) / p.plate.thickness;
    for &b in &g.bridge {
        for v in l[b].values_mut() {
            *v *= s;
        }
    }
    let mut a = l.clone();
    for &o in &g.outside {
        a[o].clear();
    }
    // B = L·A: B(i,j) = l·a + B(i,j), not fused.
    let mut b: Sparse = vec![BTreeMap::new(); g.nodes];
    for (i, row) in l.iter().enumerate() {
        let out = &mut b[i];
        for (&k, &lv) in row {
            for (&j, &av) in &a[k] {
                let v = lv * av + out.get(&j).copied().unwrap_or(0.0);
                put(out, j, v);
            }
        }
    }
    for &o in &g.outside {
        b[o].clear();
    }
    (b, a, shape)
}

/// Derivative of a sampled Gaussian force pulse.
fn pulse(g: &Grid, mass: f32, width: f32) -> Vec<f32> {
    let dt = g.dt;
    let w = width.max(dt + dt);
    let half = round_half_up(((w * 0.5) / dt) as f64) as usize;
    let count = half * 2 + 1;
    let centre = (half * 2) as f32 * dt * 0.5;
    let sigma = (w as f64 / (8.0 * PI).sqrt()) as f32;
    let norm = (1.0 / ((2.0 * PI).sqrt() * (sigma * mass) as f64 * (g.h * g.h) as f64)) as f32;
    let mut v: Vec<f32> = (0..count)
        .map(|k| {
            let x = (k as f32 * dt - centre) / sigma;
            (x * x * -0.5).exp() * norm
        })
        .collect();
    v.push(0.0);
    let mut prev = 0.0;
    for x in &mut v {
        let cur = *x;
        *x = (cur - prev) * (1.0 / dt);
        prev = cur;
    }
    v
}

/// One radiation point.
#[derive(Clone, Copy)]
struct Listener {
    pos: [f32; 3],
    weight: f32,
    source: usize,
    kind: usize,
}

/// Mains, gradient partners, then lid and floor images.
fn listeners(g: &Grid, p: &SbParams, shape: &[f32]) -> (Vec<Listener>, usize) {
    let mut base = Vec::new();
    for (k, m) in p.mics.iter().enumerate() {
        base.push(Listener { pos: m.position, weight: 1.0, source: k, kind: 0 });
    }
    // One partner per axis, in mic order.
    for m in &p.mics {
        for axis in std::iter::once(m.axis).chain(m.axis2) {
            let mut pos = m.position;
            for i in 0..3 {
                pos[i] += p.gradient_offset * axis[i];
            }
            let source = base.len();
            base.push(Listener { pos, weight: 1.0, source, kind: 0 });
        }
    }
    let sources = base.len();
    // One sincos of the lid angle.
    let (sn, cs) = ((p.lid_mix as f64 * PI * p.lid_angle_deg as f64 / 180.0) as f32).sin_cos();
    let n = [sn, 0.0, -cs];
    let mut all = base.clone();
    for l in &base {
        let [x, y, z] = l.pos;
        let inside =
            !(x < 0.0 || p.width < x || y < 0.0 || p.length < y || 0.0 < x.mul_add(g.cut_x, y * g.cut_y) - 1.0);
        let mut occl = 0.0f32;
        if inside {
            let (ix, iy) = ((x / g.h) as i64, (y / g.h) as i64);
            let fx = (ix + 1) as f32 - x / g.h;
            let fy = (iy + 1) as f32 - y / g.h;
            if ix >= 0 && ix < g.nx as i64 && iy >= 0 && iy < g.ny as i64 {
                let w = (g.nx + 1) as i64;
                let s = |i: i64| shape[i as usize];
                let (r0, r1) = (iy * w, (iy + 1) * w);
                // Each row's blend and the final one fused.
                let t1 = fx.mul_add(s(r1 + ix), (1.0 - fx) * s(r1 + ix + 1));
                let t0 = fx.mul_add(s(r0 + ix), (1.0 - fx) * s(r0 + ix + 1));
                occl = 1.0 - fy.mul_add(t0, (1.0 - fy) * t1);
            }
        }
        let d = ((z - p.height) - p.plate.lid_hinge).mul_add(n[2], n[0] * x + n[1] * y);
        let below_lid = inside && !(0.0 <= d && p.height <= z);
        let mut pos = l.pos;
        if d >= 0.0 {
            for i in 0..3 {
                pos[i] = (d + d).mul_add(-n[i], pos[i]);
            }
        }
        all.push(Listener { pos, weight: if below_lid { occl } else { 1.0 }, source: l.source, kind: 1 });
        let above = inside && z >= p.height && p.floor_image;
        if p.floor_image {
            all.push(Listener { pos: [x, y, -z], weight: if above { occl } else { 1.0 }, source: l.source, kind: 2 });
        }
    }
    // Partners take their main's image weights.
    let mains = p.mics.len();
    for i in 0..all.len() {
        if all[i].source >= mains {
            let main = all[i].source - mains;
            if let Some(m) = all.iter().find(|l| l.source == main && l.kind == all[i].kind) {
                all[i].weight = m.weight;
            }
        }
    }
    (all, sources)
}

/// Plate steps per radiation block.
const BLOCK: usize = 64;

/// The explicit plate update, its operators already scaled by their coefficients:
///
/// `u⁺ = c_u·u + c_prev·u⁻ + c_b·B·u + c_a·A·(u − u⁻) + c_force·f`
///
/// with `s₀ = dt·σ₀/2`, `den = s₀ + 1`, `c_u = 2/den`, `c_prev = (s₀ − 1)/den`,
/// `c_a = dt·σ₁/den`, `c_b = −(stiffness·dt/h²)²/(12·den)` and `c_force = dt²/den`.
struct PlateUpdate {
    /// `c_b·B` and `c_a·A`, each row's entries in column order.
    b: Vec<Vec<(usize, f32)>>,
    a: Vec<Vec<(usize, f32)>>,
    c_u: f32,
    c_a: f32,
    c_prev: f32,
    c_force: f32,
}

impl PlateUpdate {
    fn new(g: &Grid, p: &SbParams, b: &Sparse, a: &Sparse) -> Self {
        let dt = g.dt;
        let s0 = dt * p.plate.sigma_0 * 0.5;
        let den = s0 + 1.0;
        let c_a = (dt * p.plate.sigma_1) / den;
        let kk = (p.plate.stiffness * dt) / (g.h * g.h);
        let c_b = -(kk * kk) / (den * 12.0);
        let rows = |m: &Sparse, c: f32| -> Vec<Vec<(usize, f32)>> {
            m.iter().map(|r| r.iter().map(|(&j, &v)| (j, v * c)).collect()).collect()
        };
        PlateUpdate {
            b: rows(b, c_b),
            a: rows(a, c_a),
            c_u: 2.0 / den,
            c_a,
            c_prev: (s0 - 1.0) / den,
            c_force: (dt * dt) / den,
        }
    }

    /// One step, without the force. Each row starts at `u⁻·c_prev` and
    /// accumulates `B'·u` then `A'·(u − u⁻)` fused, then `fma(u, c_u, ·)`.
    /// `diff` is scratch for `u − u⁻`.
    #[inline]
    fn step(&self, u: &[f32], prev: &[f32], diff: &mut [f32], next: &mut [f32]) {
        for k in 0..u.len() {
            diff[k] = u[k] - prev[k];
        }
        for (k, o) in next.iter_mut().enumerate() {
            let mut acc = prev[k] * self.c_prev;
            for &(j, v) in &self.b[k] {
                acc = u[j].mul_add(v, acc);
            }
            if self.c_a != 0.0 {
                for &(j, v) in &self.a[k] {
                    acc = diff[j].mul_add(v, acc);
                }
            }
            *o = u[k].mul_add(self.c_u, acc);
        }
    }
}

/// One accumulation tap.
struct Tap {
    delay: usize,
    node: usize,
    w: f32,
    next_gain: f32,
    prev_gain: f32,
}

/// Every source's taps from every plate node, sorted by (delay, node) to run
/// in groups of equal delay, and the longest delay. A node at distance `r`
/// and elevation cosine `cos` reaches its listener `r·spm` samples later (`spm`,
/// samples per metre), split across two samples by cos² weights, as a monopole
/// `1/(4πr)` or a dipole `cos·(1/(4πr²) + spm·(1 − z⁻¹)/(4πr))`.
fn radiation_taps(g: &Grid, p: &SbParams, listeners: &[Listener], sources: usize, spm: f32) -> (Vec<Vec<Tap>>, usize) {
    let mut taps: Vec<Vec<Tap>> = Vec::from_fn(sources, |_| Vec::new());
    let mut max_delay = 0;
    for l in listeners {
        let gain = p.image_gains[l.kind] * l.weight;
        if gain == 0.0 {
            continue;
        }
        for iy in 0..=g.ny {
            for ix in 0..=g.nx {
                let node = (g.nx + 1) * iy + ix;
                // x and y offsets fused, z added fused.
                let dx = (-(ix as f32)).mul_add(g.h, l.pos[0]);
                let dy = (-(iy as f32)).mul_add(g.h, l.pos[1]);
                let dz = l.pos[2] - p.height;
                let r = dz.mul_add(dz, dx * dx + dy * dy).sqrt().max(0.01);
                let cos = dz / r;
                let (delay, w) = if p.frac_delays {
                    let f = (r * spm).floor();
                    let c = ((r * spm - f) * std::f32::consts::FRAC_PI_2).cos();
                    (f as usize, c * c)
                } else {
                    (round_half_up((r * spm) as f64) as usize, 1.0)
                };
                let k = (r as f64 * 4.0 * PI) as f32;
                let mut next_gain = 1.0 / k;
                let mut prev_gain = 0.0;
                if p.dipole {
                    prev_gain = (-1.0 / k) * spm * cos;
                    next_gain = spm.mul_add(next_gain, 1.0 / (r * k)) * cos;
                }
                max_delay = max_delay.max(delay + 1);
                taps[l.source].push(Tap { delay, node, w, next_gain: next_gain * gain, prev_gain: prev_gain * gain });
            }
        }
    }
    for list in &mut taps {
        list.sort_by_key(|t| (t.delay, t.node));
    }
    (taps, max_delay)
}

/// Unity, then the last fifth of `steps` falls by the smoothstep `1 − S(x)`.
fn fade_window(steps: usize) -> Vec<f32> {
    let mut win = vec![1.0f32; steps];
    let q = steps / 5;
    if q + 1 < steps {
        for i in 0..=q {
            let x = i as f32 / q as f32;
            let x2 = x * x;
            // Smoothstep 6x⁵ − 15x⁴ + 10x³ with both odd terms fused.
            let p = x.mul_add(x2 * 10.0, x.mul_add(x2 * (x2 * 6.0), x2 * (x2 * -15.0)));
            win[i + steps - q - 1] = 1.0 - p;
        }
    }
    win
}

/// Adds one block of velocity history (`BLOCK + 1` samples per node) to one
/// source's output through its taps. Per delay group,
/// `v = fma(h[j], prev_gain, h[j+1]·next_gain)` splits into `w` and `1 − w`
/// sums, which then add into the output.
#[inline]
fn radiate_block(list: &[Tap], hist: &[f32], block: usize, o: &mut [f32]) {
    let (mut on, mut off) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    for group in list.chunk_by(|x, y| x.delay == y.delay) {
        let d = group[0].delay + block;
        if d + BLOCK >= o.len() {
            continue;
        }
        on.fill(0.0);
        off.fill(0.0);
        for tap in group {
            let h = &hist[tap.node * (BLOCK + 1)..tap.node * (BLOCK + 1) + BLOCK + 1];
            for j in 0..BLOCK {
                let v = h[j].mul_add(tap.prev_gain, h[j + 1] * tap.next_gain);
                on[j] = v.mul_add(tap.w, on[j]);
                off[j] = v.mul_add(1.0 - tap.w, off[j]);
            }
        }
        o[d] += on[0];
        for j in 1..BLOCK {
            o[d + j] = on[j] + (off[j - 1] + o[d + j]);
        }
        o[d + BLOCK] += off[BLOCK - 1];
    }
}

/// From the radiated sum to pressure, with air density ρ and node area `h²`:
/// a dipole's sum scales by `2ρ·c·h²`, a monopole's differentiates to
/// `(−2ρ·h²/dt)·(o[i+1] − o[i])`, one sample shorter. The last sample is zero.
fn to_pressure(mut o: Vec<f32>, p: &SbParams, h2: f32, dt: f32) -> Vec<f32> {
    let len = o.len();
    if p.dipole {
        let k = p.sound_speed * (RHO + RHO) * h2;
        for v in &mut o {
            *v *= k;
        }
    } else {
        let k = (RHO * -2.0 * h2) / dt;
        for i in 0..len.saturating_sub(1) {
            o[i] = k * (o[i + 1] - o[i]);
        }
        o.truncate(len.saturating_sub(1));
    }
    if let Some(l) = o.last_mut() {
        *l = 0.0;
    }
    o
}

/// Plate update and radiation: one pressure signal per source. The plate is
/// struck by the force pulse at the excitation node, and every [`BLOCK`] steps
/// the windowed velocity history radiates to the sources.
fn simulate(g: &Grid, p: &SbParams, b: &Sparse, a: &Sparse, shape: &[f32]) -> (Vec<Vec<f32>>, usize) {
    let dt = g.dt;
    let plate = PlateUpdate::new(g, p, b, a);
    let steps = round_half_up((p.plate.duration / dt + 1.0) as f64) as usize;
    let spm = 1.0 / (dt * p.sound_speed);
    let (lst, sources) = listeners(g, p, shape);
    let (taps, max_delay) = radiation_taps(g, p, &lst, sources, spm);
    let win = fade_window(steps);
    let force = pulse(g, (p.plate.rib + p.plate.thickness) * p.plate.density, p.plate.pulse_width);
    let mut out = vec![vec![0.0f32; steps + max_delay]; sources];
    let n = g.nodes;
    let (mut prev, mut u) = (vec![0.0f32; n], vec![0.0f32; n]);
    let mut diff = vec![0.0f32; n];
    let mut next = vec![0.0f32; n];
    let mut hist = vec![0.0f32; n * (BLOCK + 1)];
    let mut block = 0;
    while block < steps {
        for k in 0..n {
            hist[k * (BLOCK + 1)] = u[k] * win[block];
        }
        for s in 0..BLOCK {
            let t = block + s;
            plate.step(&u, &prev, &mut diff, &mut next);
            std::mem::swap(&mut prev, &mut u);
            std::mem::swap(&mut u, &mut next);
            if t < force.len() {
                u[g.excite] = plate.c_force.mul_add(force[t], u[g.excite]);
            }
            let w = if t + 1 < steps { win[t + 1] } else { 0.0 };
            for k in 0..n {
                hist[k * (BLOCK + 1) + s + 1] = w * u[k];
            }
        }
        for (list, o) in taps.iter().zip(&mut out) {
            radiate_block(list, &hist, block, o);
        }
        block += BLOCK;
    }
    let irs = out.into_iter().map(|o| to_pressure(o, p, g.h * g.h, dt)).collect();
    (irs, sources)
}

/// Common trim at −72 dB of the overall peak, then a 3 ms
/// quarter-sine fade-out.
fn trim(irs: &mut [Vec<f32>], dt: f32) {
    let peak = irs.iter().flatten().fold(0f32, |a, v| a.max(v.abs()));
    let thr = peak * 0.000_251_188_55;
    let len = irs.iter().map(Vec::len).max().unwrap_or(0);
    let mut keep = 0;
    for i in (1..=len).rev() {
        if irs.iter().any(|ir| ir.get(i - 1).is_some_and(|v| thr < v.abs())) {
            keep = i;
            break;
        }
    }
    if keep == 0 {
        return;
    }
    let n = (round_half_up((0.003 / dt) as f64) as usize).min(keep);
    // The quarter sine runs as a float rotation, fused.
    let (sn, cs) = (PI / 2.0 / n as f64).sin_cos();
    let (sn, cs) = (sn as f32, cs as f32);
    for ir in irs.iter_mut() {
        ir.resize(keep, 0.0);
        let (mut s, mut c) = (0.0f32, 1.0f32);
        for k in 0..n {
            ir[keep - 1 - k] *= s;
            let (a, b) = (s * sn, c * sn);
            c = c.mul_add(cs, -a);
            s = s.mul_add(cs, b);
        }
    }
}

/// Zero-phase one-pole smoothing over mirrored data (used by the whitening
/// and the EQ gains): the data reversed, as is, reversed again, filtered
/// forwards and back.
fn smooth(x: &mut [f32], fc: f32) {
    let n = x.len();
    if n == 0 {
        return;
    }
    let mut filter = OnePole::lowpass(fc.min(0.5) as f64);
    let mut buf: Vec<f32> = x.iter().rev().copied().collect();
    buf.extend_from_slice(x);
    let first: Vec<f32> = buf[..n].to_vec();
    buf.extend_from_slice(&first);
    for v in &mut buf {
        *v = filter.tick(*v);
    }
    filter.clear();
    for v in buf.iter_mut().rev() {
        *v = filter.tick(*v);
    }
    x.copy_from_slice(&buf[n..2 * n]);
}

/// Spectral whitening gains.
fn whitening(mag: &[f32], exponent: f32, band: f32, flag: bool, df: f32) -> Vec<f32> {
    let mx = mag.iter().fold(0f32, |a, v| a.max(v.abs()));
    let mut out: Vec<f32> = mag.iter().map(|v| mx * 0.001 + v).collect();
    smooth(&mut out, df / band);
    let lo = ((3000.0 - band).ceil() / df) as usize;
    let hi = (((band + 3000.0) / df) as usize).min(out.len());
    let mean = if hi > lo { out[lo..hi].iter().map(|v| v.abs()).sum::<f32>() / (hi - lo) as f32 } else { 1.0 };
    for (k, o) in out.iter_mut().enumerate() {
        let f = k as f32 * df;
        let w = if f <= 1000.0 {
            1.0
        } else if f > 3000.0 {
            0.0
        } else {
            ((((f - 1000.0) as f64 * PI / 2000.0).cos() + 1.0) * 0.5) as f32
        };
        let ratio = *o / mean;
        *o = ratio.powf(w * exponent - 1.0);
        if !flag {
            *o = o.max(1.0 / ratio);
        }
    }
    // An unflagged mic's gains are smoothed once more, at a fixed 0.05
    // (0x100381494 tail-calls the smoother with 0.05f; only U4 Felt II has
    // a mic with proximity off).
    if !flag {
        smooth(&mut out, UNFLAGGED_SMOOTHING);
    }
    out
}

/// The second smoothing's cutoff for an unflagged mic's whitening gains.
const UNFLAGGED_SMOOTHING: f32 = 0.05;

/// EQ curve (dB over Hz) as smoothed linear gains; the curve continues
/// linearly past its end knots (e.g. −6 dB at DC for −4 dB at 50 Hz).
fn eq_gains(curve: &[Curve], mix: f32, smoothing: f32, df: f32, bins: usize) -> Vec<f32> {
    if curve.is_empty() {
        return vec![1.0; bins];
    }
    let mut g: Vec<f32> = (0..bins)
        .map(|k| {
            let f = k as f32 * df;
            let v = if curve.len() == 2 {
                (1.0 - mix) * curve[0].at_divided(f, Boundary::Extrapolate)
                    + mix * curve[1].at_divided(f, Boundary::Extrapolate)
            } else {
                curve[0].at_divided(f, Boundary::Extrapolate)
            };
            db_to_gain(v)
        })
        .collect();
    smooth(&mut g, df / smoothing);
    g
}

/// Shaping for one mic: the impulse's span
/// through a real FFT of the next power of two at or above twice its
/// length, whitened, compressed and equalised there, and transformed back.
fn shape_spectrum(ir: &mut [f32], p: &SbParams, m: &SbMic, dt: f32) {
    shape_with(
        ir,
        dt,
        p.plate.compress,
        |mag, df| whitening(mag, m.whiten, p.plate.whiten_band, m.flag, df),
        |df, bins| {
            (eq_gains(&p.eq, m.pattern, p.plate.eq_smooth, df, bins), eq_gains(&m.response, 0.0, 40.0, df, bins))
        },
    );
}

/// [`shape_spectrum`] with its gains supplied: `white(magnitude, df)` gives
/// the whitening gains, `eq(df, bins)` the group EQ and the mic response
/// gains.
fn shape_with(
    ir: &mut [f32],
    dt: f32,
    compress: f32,
    white: impl FnOnce(&[f32], f32) -> Vec<f32>,
    eq: impl FnOnce(f32, usize) -> (Vec<f32>, Vec<f32>),
) {
    let (Some(lead), Some(last)) = (ir.iter().position(|v| *v != 0.0), ir.iter().rposition(|v| *v != 0.0)) else {
        return;
    };
    let end = last + 1;
    let span = end - lead;
    let mut n = 1;
    while n < span * 2 {
        n *= 2;
    }
    let mut planner = realfft::RealFftPlanner::<f32>::new();
    let (forward, inverse) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
    let mut orig = forward.make_input_vec();
    orig[..span].copy_from_slice(&ir[lead..end]);
    let mut x = forward.make_output_vec();
    forward.process(&mut orig.clone(), &mut x).expect("transform sizes");
    let bins = x.len();
    // The one-sided amplitude spectrum: 2|X_k|, and |X_k| at the Nyquist
    // bin.
    let one_sided = |k: usize| if k + 1 == bins { 1.0 } else { 2.0 };
    let mut mag: Vec<f32> = x.iter().enumerate().map(|(k, v)| one_sided(k) * v.norm()).collect();
    // Whitening.
    let df = 1.0 / (dt * (n - 1) as f32);
    let g1 = white(&mag, df);
    for k in 0..bins {
        x[k] *= g1[k];
        mag[k] *= g1[k];
    }
    // No DC; the rest compressed towards a flat spectrum.
    let mx = mag.iter().fold(0f32, |a, v| a.max(v.abs()));
    x[0] = realfft::num_complex::Complex::default();
    mag[0] = 0.0;
    let floor = mx * 1e-6;
    for k in 1..bins {
        x[k] *= (floor + mag[k]).powf(compress - 1.0);
    }
    // The mic response.
    let (e1, e2) = eq(df, bins);
    for k in 0..bins {
        x[k] *= e1[k] * e2[k];
    }
    x[bins - 1].im = 0.0;
    let mut new = inverse.make_output_vec();
    inverse.process(&mut x, &mut new).expect("transform sizes");
    let scale = 1.0 / n as f32;
    for v in &mut new {
        *v *= scale;
    }
    let q = (span + 5) / 10;
    if q > 1 {
        let s =
            |v: &[f32], from_end: bool| -> f32 { (0..q).map(|i| v[if from_end { span - i } else { i }].abs()).sum() };
        let (o0, o1) = (s(&orig, false), s(&orig, true));
        let (n0, n1) = (s(&new, false), s(&new, true));
        let r = (o1 / o0) / (n1 / n0);
        new.truncate(span);
        let step = 1.0 / (span - 1) as f32;
        for k in 0..span {
            let e = ((k as f32 * step) as f64).powf(4.0);
            new[k] *= (r as f64).powf(e) as f32;
        }
        for k in 0..=q {
            let idx = k + span - q - 1;
            new[idx] *= db_to_gain((k as f32 * -20.0) / q as f32);
        }
    } else {
        new.truncate(span);
    }
    let l_orig: f32 = ir.iter().map(|v| v.abs()).sum();
    let l_new: f32 = new.iter().map(|v| v.abs()).sum();
    let k = l_orig / l_new.max(1e-10);
    for (i, v) in new.iter().enumerate() {
        ir[lead + i] = v * k;
    }
}

/// With a head response: per ear, the pressure `P` and
/// the two gradients `G1`, `G2` (listeners 0, 2, 3 left and 1, 4, 5 right)
/// become three beams b = M⁻¹·(P, G1, G2), where column k of M is
/// (1, d_k): d_k is the front direction (the left-to-right ear vector in
/// the plane, turned by −90°) rotated by the ear's k-th angle. Each beam
/// is convolved with its channel of the response (resampled from its rate
/// to the simulation rate), its output zeroed over the beam's leading
/// zeros, and the three summed times dt replace the ear's impulse.
fn binaural(irs: &mut [Vec<f32>], p: &SbParams, h: &HeadResponse, dt: f32) {
    let (l, r) = (p.mics[0].position, p.mics[1].position);
    let v = if h.turned { [r[0] - l[0], r[2] - l[2]] } else { [r[0] - l[0], r[1] - l[1]] };
    let n = 1.0 / (v[0] * v[0] + v[1] * v[1]).sqrt();
    let u = [v[1] * n, -(v[0] * n)];
    let dirs: Vec<[f32; 2]> = h
        .angles
        .iter()
        .map(|&a| {
            let (sn, cs) = ((a as f64 * std::f64::consts::TAU) / 360.0).sin_cos();
            let (sn, cs) = (sn as f32, cs as f32);
            let y = u[1] * cs + sn * u[0];
            [u[0] * cs - u[1] * sn, if h.turned { -y } else { y }]
        })
        .collect();
    // The six channels resampled interleaved.
    let n = h.channels.len();
    let frames = h.channels.iter().map(Vec::len).min().unwrap_or(0);
    let channels: Vec<Vec<f32>> = if p.plate.sim_rate == h.rate {
        h.channels.iter().map(|c| c[..frames].to_vec()).collect()
    } else {
        let x: Vec<f32> = (0..frames * n).map(|i| h.channels[i % n][i / n]).collect();
        let y = resample_interleaved(&x, n, h.rate, p.plate.sim_rate);
        (0..n).map(|c| y.iter().skip(c).step_by(n).copied().collect()).collect()
    };
    let mut ears = Vec::new();
    for (ear, idx) in [(0usize, [0usize, 2, 3]), (1, [1, 4, 5])] {
        let d = &dirs[ear * 3..ear * 3 + 3];
        let m = [
            [1.0f64, 1.0, 1.0],
            [d[0][0] as f64, d[1][0] as f64, d[2][0] as f64],
            [d[0][1] as f64, d[1][1] as f64, d[2][1] as f64],
        ];
        let w = invert3(m);
        let len = irs[idx[0]].len();
        let mut out: Vec<f32> = Vec::new();
        for k in 0..3 {
            let beam: Vec<f32> = (0..len).map(|t| (0..3).map(|j| w[k][j] as f32 * irs[idx[j]][t]).sum()).collect();
            let hk = &channels[ear * 3 + k];
            let mut y = vec![0.0f32; len + hk.len() - 1];
            for (i, &x) in beam.iter().enumerate() {
                if x != 0.0 {
                    for (j, &c) in hk.iter().enumerate() {
                        y[i + j] += x * c;
                    }
                }
            }
            let lead = beam.iter().position(|x| *x != 0.0).unwrap_or(len);
            y[..lead].fill(0.0);
            if out.is_empty() {
                out = y;
            } else {
                out.iter_mut().zip(&y).for_each(|(o, v)| *o += v);
            }
        }
        for v in &mut out {
            *v *= dt;
        }
        ears.push(out);
    }
    irs[1] = ears.pop().unwrap_or_default();
    irs[0] = ears.pop().unwrap_or_default();
}

fn invert3(m: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let [[a, b, c], [d, e, f], [g, h, i]] = m;
    let (ca, cb, cc) = (e * i - f * h, f * g - d * i, d * h - e * g);
    let det = a * ca + b * cb + c * cc;
    [
        [ca / det, (c * h - b * i) / det, (b * f - c * e) / det],
        [cb / det, (a * i - c * g) / det, (c * d - a * f) / det],
        [cc / det, (b * g - a * h) / det, (a * e - b * d) / det],
    ]
}

/// One impulse per microphone at `p.out_rate`, with its pre-normalisation
/// level (the mic gain's denominator).
///
/// # Errors
///
/// [`Error::Cfl`] when the plate's CFL number is neither 1 nor 0.5;
/// [`Error::BridgeRows`] when the bridge spans no rows of the grid;
/// [`Error::NoExcitation`] when no grid node on the bridge can be excited.
pub fn synthesize(p: &SbParams) -> Result<Vec<(Vec<f32>, f32)>, Error> {
    if p.mics.is_empty() {
        return Ok(Vec::new());
    }
    let g = grid(p)?;
    let (b, a, shape) = operators(&g, p);
    let (mut irs, _) = simulate(&g, p, &b, &a, &shape);
    trim(&mut irs, g.dt);
    let mains = p.mics.len();
    let owners: Vec<usize> =
        p.mics.iter().enumerate().flat_map(|(k, m)| std::iter::repeat_n(k, 1 + m.axis2.is_some() as usize)).collect();
    // Gradient partners: (partner - main) · c / offset, then the leaky
    // integrator at min(0.475·rate, the group's cutoff).
    let rate = p.plate.sim_rate;
    let fc = (rate * 0.95 * 0.5).min(p.plate.gradient_cutoff);
    let t = ((fc as f64 * PI) / rate as f64).tan() as f32;
    let a1 = (t - 1.0) / (t + 1.0);
    let b0 = 1.0 - a1;
    for (j, &k) in owners.iter().enumerate() {
        let (main, part) = irs.split_at_mut(mains);
        let g = &mut part[j];
        for (v, m) in g.iter_mut().zip(&main[k]) {
            *v = (*v - m) * (p.sound_speed / p.gradient_offset);
        }
        // y = (c·x + x₋₁·0) − a·y, the last step fused.
        let c = b0 / (rate + rate);
        let mut y = 0.0f32;
        for v in g.iter_mut() {
            y = (-a1).mul_add(y, *v * c);
            *v = y;
        }
    }
    match &p.head {
        Some(h) if mains == 2 && owners == [0, 0, 1, 1] => binaural(&mut irs, p, h, g.dt),
        _ => {
            // Pressure scaled by 1 − pattern, the gradient
            // added fused.
            for k in 0..mains {
                let pt = p.mics[k].pattern;
                let grad = irs[mains + k].clone();
                for (v, gv) in irs[k].iter_mut().zip(&grad) {
                    *v = gv.mul_add(pt, (1.0 - pt) * *v);
                }
            }
        }
    }
    irs.truncate(mains);
    // Onset removal. With per-mic onsets each mic
    // moves to its own first non-zero sample and keeps its length (zero
    // tail); the polynet supplies the propagation delays. Otherwise every
    // mic drops the earliest onset of them all.
    let onsets: Vec<usize> = irs.iter().map(|v| v.iter().position(|x| *x != 0.0).unwrap_or(v.len())).collect();
    let common = onsets.iter().copied().min().unwrap_or(0);
    for (ir, &onset) in irs.iter_mut().zip(&onsets) {
        if p.per_mic_onsets {
            let len = ir.len();
            ir.drain(..onset.min(len));
            ir.resize(len, 0.0);
        } else {
            ir.drain(..common.min(ir.len()));
        }
    }
    let mut out = Vec::new();
    for (k, mut ir) in irs.into_iter().enumerate() {
        shape_spectrum(&mut ir, p, &p.mics[k], g.dt);
        let level = (ir.iter().map(|v| v.abs()).sum::<f32>() / rate).max(1e-5);
        let s = p.plate.level / level;
        for v in &mut ir {
            *v *= s;
        }
        let mut y = resample(&ir, rate, p.out_rate);
        let s = 44100.0 / p.out_rate;
        for v in &mut y {
            *v *= s;
        }
        out.push((y, level));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {

    use super::*;

    /// The default block on a grand-sized plate.
    pub(crate) fn k1_like() -> SbParams {
        SbParams {
            plate: Plate {
                lid_hinge: 0.3,
                bridge: [0.4, 0.85, 0.9, 0.15],
                excite_row: 0.4,
                stiffness: 5000.0,
                density: 700.0,
                cut_a: 0.5,
                cut_b: 0.2,
                thickness: 0.016,
                rib: 0.0,
                rigidity_ratio: 2.0,
                sigma_0: 30.0,
                sigma_1: 30000.0,
                gradient_cutoff: 100.0,
                sim_rate: 44100.0,
                cfl: 1.0,
                modes: vec![2.0],
                pulse_width: 1e-5,
                equalizer: Curve::default(),
                duration: 0.3,
                whiten: 0.2,
                compress: 0.5,
                eq_smooth: 500.0,
                whiten_band: 500.0,
                level: 0.00111,
            },
            out_rate: 44100.0,
            width: 1.24,
            height: 0.7,
            length: 1.45,
            lid_angle_deg: 0.0,
            lid_mix: 1.0,
            image_gains: [1.0, 0.0, 0.0],
            sound_speed: 343.0,
            dipole: true,
            eq: Vec::new(),
            gradient_offset: 0.0085,
            frac_delays: true,
            per_mic_onsets: false,
            floor_image: false,
            head: None,
            mics: vec![
                SbMic {
                    position: [0.4, 0.8, 1.9],
                    axis: [0.0, 0.0, -1.0],
                    axis2: None,
                    pattern: 0.0,
                    response: Vec::new(),
                    flag: false,
                    whiten: 0.2,
                },
                SbMic {
                    position: [0.9, 0.8, 1.9],
                    axis: [0.0, 0.0, -1.0],
                    axis2: None,
                    pattern: 0.0,
                    response: Vec::new(),
                    flag: false,
                    whiten: 0.2,
                },
            ],
        }
    }

    #[test]
    fn grid_matches_k1_spacing() {
        let g = grid(&k1_like()).unwrap();
        assert!((g.h - 0.0477).abs() < 0.002, "h {}", g.h);
        assert!(g.inside.len() > 100 && g.bridge.len() > 10);
        assert!(g.bridge.contains(&g.excite));
    }

    #[test]
    fn impulse_is_finite_and_decays() {
        let p = k1_like();
        let irs = synthesize(&p).unwrap();
        assert_eq!(irs.len(), 2);
        for (ir, level) in &irs {
            assert!(ir.iter().all(|v| v.is_finite()));
            assert!(*level > 0.0);
            let n = ir.len();
            let e = |a: usize, b: usize| ir[a..b].iter().map(|v| v * v).sum::<f32>();
            assert!(e(0, n / 4) > 10.0 * e(3 * n / 4, n), "len {n}");
        }
        assert_ne!(irs[0].0, irs[1].0);
    }
}
