//! The reed's bore: the modes of a conical-section resonator with
//! visco-thermal losses (the solver the reed build asks for modes, with
//! its profile, band cap and mode-set rules: `ReedModes::compute`).
//!
//! Spectral finite elements of degree p on the bore's profile give a
//! lossless first-order (velocity, pressure) system with a radiation state;
//! its eigenvectors and the modal weights of a complex linear solve (both
//! faer's) give the modes, and a Zwikker–Kosten correction with complex
//! Bessel functions (Amos's algorithms, from the `complex-bessel` crate)
//! adds the losses. Solvers 0 and 1 (the first lowers the degree for short
//! sections) are ported; the tube-network solver 2, which no factory style
//! reaches, is refused with [`BoreError::Solver`].

#![allow(clippy::assign_op_pattern, reason = "the port keeps the original's operand order to compare it line by line")]

use crate::flue::setup::curve::held;

use complex_bessel::{Accuracy, Scaling, besselj_seq};
use dsp::numeric::complex::Complex64;
use faer::Mat;
use faer::linalg::solvers::Solve;
use library::Curve;
use std::f64::consts::TAU;

/// Gauss-Lobatto-Legendre nodes on [0, 1] for degrees 1 to 10, and the
/// weights (sum 1): the constants of a Golub-Welsch eigen-solve.
const GLL_NODES: [&[f64]; 10] = [
    &[0.0, 1.0],
    &[0.0, 0.5, 1.0],
    &[0.0, 0.27639320225002106, 0.7236067977499792, 1.0],
    &[0.0, 0.17267316464601157, 0.5, 0.8273268353539884, 1.0],
    &[0.0, 0.11747233803526774, 0.3573842417596773, 0.6426157582403225, 0.8825276619647318, 1.0],
    &[0.0, 0.08488805186071635, 0.26557560326464275, 0.49999999999999994, 0.734424396735357, 0.9151119481392836, 1.0],
    &[
        0.0,
        0.06412992574519694,
        0.20414990928342897,
        0.3953503910487605,
        0.6046496089512394,
        0.795850090716571,
        0.9358700742548027,
        1.0,
    ],
    &[
        0.0,
        0.050121002294270134,
        0.1614068602446312,
        0.31844126808691087,
        0.5,
        0.6815587319130895,
        0.8385931397553692,
        0.94987899770573,
        1.0,
    ],
    &[
        0.0,
        0.04023304591677096,
        0.1306130674472476,
        0.26103752509477796,
        0.41736052116680644,
        0.5826394788331934,
        0.7389624749052224,
        0.8693869325527529,
        0.9597669540832298,
        1.0,
    ],
    &[
        0.0,
        0.03299928479596975,
        0.10775826316842763,
        0.21738233650189714,
        0.35212093220653,
        0.49999999999999994,
        0.6478790677934698,
        0.7826176634981028,
        0.8922417368315725,
        0.9670007152040301,
        1.0,
    ],
];
const GLL_WEIGHTS: [&[f64]; 10] = [
    &[0.4999999999999999, 0.4999999999999999],
    &[0.16666666666666663, 0.6666666666666665, 0.16666666666666693],
    &[0.08333333333333313, 0.4166666666666668, 0.4166666666666668, 0.08333333333333336],
    &[0.04999999999999996, 0.27222222222222225, 0.35555555555555574, 0.2722222222222219, 0.050000000000000086],
    &[
        0.03333333333333321,
        0.18923747814892342,
        0.27742918851774334,
        0.2774291885177431,
        0.18923747814892303,
        0.03333333333333326,
    ],
    &[
        0.02380952380952376,
        0.13841302368078326,
        0.21587269060493128,
        0.24380952380952367,
        0.21587269060493128,
        0.1384130236807828,
        0.023809523809524016,
    ],
    &[
        0.017857142857142873,
        0.10535211357175282,
        0.17056134624175232,
        0.20622939732935192,
        0.20622939732935178,
        0.17056134624175182,
        0.105352113571753,
        0.017857142857142926,
    ],
    &[
        0.013888888888889058,
        0.08274768078040251,
        0.13726935625008096,
        0.17321425548652317,
        0.18575963718820887,
        0.1732142554865238,
        0.1372693562500815,
        0.08274768078040214,
        0.01388888888888919,
    ],
    &[
        0.011111111111111236,
        0.066652995425535,
        0.11244467103156322,
        0.14602134183984183,
        0.16376988059194889,
        0.1637698805919488,
        0.146021341839842,
        0.11244467103156344,
        0.06665299542553495,
        0.011111111111111483,
    ],
    &[
        0.009090909090909293,
        0.0548061366334974,
        0.09358494089015242,
        0.12402405213201453,
        0.14343956238950417,
        0.15010879772784563,
        0.14343956238950406,
        0.12402405213201434,
        0.09358494089015269,
        0.05480613663349768,
        0.009090909090909243,
    ],
];

/// Why the bore solver cannot produce a result (the original asserts at
/// these points; a bore that merely fails its checks is `Ok(None)`).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum BoreError {
    #[error("the bore solver {0} (the tube network) is not ported; no factory style reaches it")]
    Solver(u32),
    #[error("the bore's first two radii must not be 0")]
    Radius,
    #[error("the bore solver asserts: {0}")]
    Assert(&'static str),
    #[error("the bore's eigenproblem did not converge")]
    Eigen,
    #[error("the Bessel function failed: {0}")]
    Bessel(complex_bessel::Error),
    #[error("the Bessel function's argument is too large for full precision")]
    BesselPrecision,
}

/// What `ReedModes::compute` is given (the build's cache key).
#[derive(Debug, Clone, PartialEq)]
pub struct BoreKey {
    /// The junction radii r₀..r₈ and the section lengths L₀..L₇, m.
    pub radii: [f64; 9],
    pub lengths: [f64; 8],
    /// The loss factor β, 0 < β ≤ 1.
    pub loss: f64,
    /// The band limit, Hz.
    pub band_limit: f64,
    /// The air: speed of sound c, density ρ, viscosity μ, specific heat
    /// c_p, conductivity κ, heat capacity ratio γ.
    pub sound_speed: f64,
    pub density: f64,
    pub viscosity: f64,
    pub specific_heat: f64,
    pub conductivity: f64,
    pub heat_capacity_ratio: f64,
    /// The most modes kept.
    pub max_modes: u32,
    /// The bore solver and its loss option.
    pub solver: BoreSolver,
    pub option: LossOption,
}

/// How the bore's mesh is chosen. Stop data names the solver by number: 0
/// and 1 are these, 2 and above the tube network, which is not ported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoreSolver {
    /// The polynomial degree follows the profile's smallest gap, up to 10.
    Adaptive,
    /// Degree 10.
    Degree10,
}

impl BoreSolver {
    /// The solver stop data names by `code`.
    pub fn from_code(code: u32) -> Result<Self, BoreError> {
        match code {
            0 => Ok(Self::Adaptive),
            1 => Ok(Self::Degree10),
            _ => Err(BoreError::Solver(code)),
        }
    }
}

/// The viscous and thermal loss correction of the modes. Stop data names it
/// by number: 0, 1 and 2 are these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LossOption {
    /// The modes as solved.
    None,
    /// Loss at the bore's mean radius.
    MeanRadius,
    /// Loss at the inlet radius.
    InletRadius,
}

impl LossOption {
    /// The option stop data names by `code`.
    pub fn from_code(code: u32) -> Result<Self, BoreError> {
        match code {
            0 => Ok(Self::None),
            1 => Ok(Self::MeanRadius),
            2 => Ok(Self::InletRadius),
            _ => Err(BoreError::Assert("the loss option is not 0, 1 or 2")),
        }
    }
}

/// The bore's profile r(x): knots and radii in f32.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BoreProfile {
    pub x: Vec<f32>,
    pub r: Vec<f32>,
}

/// The bore's modes: each with a frequency ω and damping σ, two complex
/// coefficients and six real ones (see the discretisation).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BoreModes {
    /// Whether the mode set is usable: more than 24 modes, or the band not
    /// cut by the bore's length.
    pub valid: bool,
    /// The fundamental, Hz.
    pub fundamental_hz: f64,
    pub omega: Vec<f64>,
    pub sigma: Vec<f64>,
    /// The inlet pressure and the pressure one node in, as complex
    /// weights.
    pub weight_inlet: Vec<Complex64>,
    pub weight_next: Vec<Complex64>,
    /// Re and Im of the inlet and next-node mode shapes and of the modal
    /// amplitudes x: `real[0..6]`.
    pub real: [Vec<f64>; 6],
}

/// The bore profile of `ReedModes::compute`: (0, r₀), (L₀, r₁) and each
/// further radius that is not 0 at the sum of the lengths before it.
pub fn profile_from_key(key: &BoreKey) -> Result<BoreProfile, BoreError> {
    if key.radii[0] == 0.0 || key.radii[1] == 0.0 {
        return Err(BoreError::Radius);
    }
    let mut p = BoreProfile::default();
    p.x.push(0.0);
    p.r.push(key.radii[0] as f32);
    p.x.push(key.lengths[0] as f32);
    p.r.push(key.radii[1] as f32);
    for j in 2..=8 {
        if key.radii[j] == 0.0 {
            continue;
        }
        let mut s = key.lengths[0];
        for i in 1..j {
            s += key.lengths[i];
        }
        p.x.push(s as f32);
        p.r.push(key.radii[j] as f32);
    }
    Ok(p)
}

/// The cap on the band by the bore's length: 4420/L at ten lengths, linear,
/// held outside them.
fn band_curve(length: f32) -> f32 {
    const X: [f32; 10] = [
        0.001,
        0.10000000149011612,
        0.30000001192092896,
        0.4000000059604645,
        0.5,
        0.699999988079071,
        1.0,
        1.5,
        2.0,
        3.0,
    ];
    let values: Vec<f32> = X.iter().map(|x| 4420.0f32 / x).collect();
    let curve = Curve { knots: X.to_vec(), values };
    held(&curve, length).unwrap_or(0.0)
}

/// The mesh of the bore: nodes on each segment between distinct knots, at
/// least one element per segment.
struct Mesh {
    x: Vec<f64>,
    p: usize,
    xi: &'static [f64],
    wq: &'static [f64],
    /// −q_i·ℓ'_j(ξ_i), (p+1)×(p+1) column-major.
    diff: Vec<f64>,
    /// The radius at each element's GLL points, (p+1)×elements.
    rad: Vec<f64>,
}

fn mesh_build(h: f64, p: usize, pr: &BoreProfile) -> Mesh {
    let mut knots: Vec<f64> = Vec::new();
    for &x in &pr.x {
        if knots.last().is_none_or(|&k| k != f64::from(x)) {
            knots.push(f64::from(x));
        }
    }
    let mut x = Vec::new();
    for s in 0..knots.len().saturating_sub(1) {
        let x0 = knots[s];
        let len = knots[s + 1] - x0;
        let cnt = ((len / h).floor() + 1.0).max(2.0);
        let ns = (cnt as u32).wrapping_sub(1);
        if ns == 0 {
            continue;
        }
        let step = len / f64::from(ns);
        let mut v = x0;
        for _ in 0..ns {
            x.push(v);
            v = step + v;
        }
    }
    x.push(f64::from(pr.x[pr.x.len() - 1]));
    Mesh { x, p, xi: GLL_NODES[p - 1], wq: GLL_WEIGHTS[p - 1], diff: Vec::new(), rad: Vec::new() }
}

/// The barycentric weights and the weighted differentiation matrix.
fn mesh_operators(m: &mut Mesh) {
    let q = m.p + 1;
    let x = m.xi;
    let w = m.wq;
    let mut bary = vec![0.0; q];
    for j in 0..q {
        let mut b = 1.0;
        for k in 0..q {
            if k != j {
                b /= x[j] - x[k];
            }
        }
        bary[j] = b;
    }
    m.diff = vec![0.0; q * q];
    for j in 0..q {
        for i in 0..q {
            if i != j {
                m.diff[i + q * j] = -((bary[j] / ((x[i] - x[j]) * bary[i])) * w[i]);
                continue;
            }
            let mut s = 0.0;
            for l in 0..q {
                if l == j {
                    continue;
                }
                let mut pr = 1.0;
                for k in 0..q {
                    if k != j && k != l {
                        pr *= x[j] - x[k];
                    }
                }
                s += pr;
            }
            m.diff[i + q * j] = -((s * bary[j]) * w[i]);
        }
    }
}

/// The radius at every element's GLL points, linear in the profile segment
/// that holds the element's mean point.
fn mesh_radii(m: &mut Mesh, pr: &BoreProfile) -> Result<(), BoreError> {
    let q = m.p + 1;
    let ne = m.x.len() - 1;
    m.rad = vec![0.0; q * ne];
    let mut xg = vec![0.0; q];
    for e in 0..ne {
        let x0 = m.x[e];
        let he = m.x[e + 1] - x0;
        for i in 0..q {
            xg[i] = m.xi[i].mul_add(he, x0);
        }
        let mut s = 0.0;
        for v in &xg {
            s += v;
        }
        let mean = s / q as f64;
        let mut j = 0;
        while j < pr.x.len() && mean > f64::from(pr.x[j]) {
            j += 1;
        }
        if j == 0 || j >= pr.x.len() {
            return Err(BoreError::Assert("the element lies outside the profile"));
        }
        let (k0, k1) = (f64::from(pr.x[j - 1]), f64::from(pr.x[j]));
        let (r0, r1) = (f64::from(pr.r[j - 1]), f64::from(pr.r[j]));
        for i in 0..q {
            let r = (((r1 - r0) * (xg[i] - k0)) / (k1 - k0)) + r0;
            m.rad[i + q * e] = r;
            if !(r.abs() < f64::INFINITY) {
                return Err(BoreError::Assert("a radius is not finite"));
            }
        }
    }
    Ok(())
}

/// J₀(z) and J₁(z), both scaled by exp(−|Im z|): the factor cancels in
/// their ratio and keeps the large arguments of wide bores finite.
fn bessel_j0_j1(z: Complex64) -> Result<(Complex64, Complex64), BoreError> {
    let j = besselj_seq(0.0, z, 2, Scaling::Exponential).map_err(BoreError::Bessel)?;
    if j.status == Accuracy::Reduced {
        return Err(BoreError::BesselPrecision);
    }
    Ok((j.values[0], j.values[1]))
}

/// 2·J₁(z)/(z·J₀(z)) for one channel: `scale` is the factor on J₁ (2√i
/// for option 1, 2 for option 2), and `by_sqrt_i` divides the Bessel
/// functions' argument by √i.
fn bessel_ratio(z: Complex64, scale: Complex64, by_sqrt_i: bool, sqi: Complex64) -> Result<Complex64, BoreError> {
    let za = if by_sqrt_i { z / sqi } else { z };
    let (j0, j1) = bessel_j0_j1(za)?;
    let num = if by_sqrt_i { scale * j1 } else { j1 * 2.0 };
    let den = z * j0;
    Ok(num / den)
}

/// What `BoreSolver::solve` is given: the profile, β, the band and the air.
#[derive(Debug, Clone, PartialEq)]
pub struct BoreInput {
    pub profile: BoreProfile,
    pub loss: f64,
    pub band_low: f64,
    pub band_high: f64,
    pub sound_speed: f64,
    pub density: f64,
    pub viscosity: f64,
    pub specific_heat: f64,
    pub conductivity: f64,
    pub heat_capacity_ratio: f64,
    pub solver: BoreSolver,
    pub option: LossOption,
}

/// The input `ReedModes::compute` builds from its key.
pub fn input_from_key(key: &BoreKey) -> Result<BoreInput, BoreError> {
    let profile = profile_from_key(key)?;
    let last = profile.x[profile.x.len() - 1];
    let band_high = key.band_limit.min(f64::from(band_curve(last)));
    Ok(BoreInput {
        profile,
        loss: key.loss,
        band_low: 1.0,
        band_high,
        sound_speed: key.sound_speed,
        density: key.density,
        viscosity: key.viscosity,
        specific_heat: key.specific_heat,
        conductivity: key.conductivity,
        heat_capacity_ratio: key.heat_capacity_ratio,
        solver: key.solver,
        option: key.option,
    })
}

/// The modes of the bore. `Ok(None)` when the solver's checks fail (the
/// weights' residual, or a mode with a negative frequency or damping).
pub fn solve(input: &BoreInput) -> Result<Option<BoreModes>, BoreError> {
    let pr = &input.profile;
    let nk = pr.x.len();
    let fmax = input.band_high;
    let length_f = pr.x[nk - 1];
    // The areas πr² of the profile (an f32 store of a double product).
    let mut area = vec![0.0f32; nk];
    let mut amin = 1e10;
    for i in 0..nk {
        let r = f64::from(pr.r[i]);
        area[i] = ((r * std::f64::consts::PI) * r) as f32;
        let a = f64::from(area[i]);
        if amin > a {
            amin = a;
        }
    }
    let r_last = f64::from(pr.r[nk - 1]);
    let a_last = f64::from(area[nk - 1]);
    let sound = input.sound_speed;
    let lam = sound / fmax;
    let gap = if nk == 1 {
        1e10
    } else {
        let mut gap = 1e10;
        for i in 0..nk - 1 {
            if pr.x[i] == pr.x[i + 1] {
                continue;
            }
            let g = f64::from(pr.x[i + 1] - pr.x[i]);
            if gap > g {
                gap = g;
            }
        }
        gap
    };
    let (p, ne_d) = if input.solver == BoreSolver::Adaptive {
        let pp = (gap * 10.0 / lam).ceil() as u32;
        if pp == 0 {
            return Err(BoreError::Assert("the degree is 0"));
        }
        let p = pp.min(10) as usize;
        (p, ((f64::from(length_f) * 6.0) / (lam * p as f64)).ceil())
    } else {
        (10, ((f64::from(length_f) * 6.0) / (lam * 10.0)).ceil())
    };
    let beta = input.loss;
    if !(beta > 0.0) || beta > 1.0 {
        return Err(BoreError::Assert("the loss factor is outside (0, 1]"));
    }
    let h = f64::from(length_f) / f64::from(ne_d as u32);
    let mut mesh = mesh_build(h, p, pr);
    mesh_operators(&mut mesh);
    mesh_radii(&mut mesh, pr)?;
    let q = p + 1;
    let ne = mesh.x.len() - 1;
    let n_a = ne * p + 1;
    let n_b = ne * q;
    let n = n_a + n_b + 1;
    // The assembly: lumped masses and the weak derivative.
    let mut m_a = vec![0.0; n_a];
    let mut m_b = vec![0.0; n_b];
    let mut cmat = Mat::<f64>::zeros(n_b, n_a);
    for e in 0..ne {
        let he = mesh.x[e + 1] - mesh.x[e];
        for i in 0..q {
            let r = mesh.rad[i + q * e];
            let a = (r * r) * std::f64::consts::PI;
            let kb = amin / (sound * a);
            let ka = a / (sound * amin);
            let g = i + p * e;
            let l = i + q * e;
            m_a[g] = (he * mesh.wq[i]).mul_add(ka, m_a[g]);
            m_b[l] = (he * mesh.wq[i]).mul_add(kb, m_b[l]);
            for k in 0..q {
                cmat[(l, p * e + k)] = mesh.diff[i + q * k];
            }
        }
    }
    // D·ẋ = K·x: velocities, pressures, one radiation state.
    let mut dg = vec![0.0; n];
    dg[..n_b].copy_from_slice(&m_b);
    dg[n_b..n_b + n_a].copy_from_slice(&m_a);
    let arat = amin / a_last;
    dg[n - 1] = arat;
    let mut k = Mat::<f64>::zeros(n, n);
    for l in 0..n_b {
        for g in 0..n_a {
            k[(n_b + g, l)] = cmat[(l, g)];
            k[(l, n_b + g)] = -cmat[(l, g)];
        }
    }
    let s1 = (((beta * beta) * -0.25) / 0.36) / arat;
    let unit = |g: usize| if g == n_a - 1 { 1.0 } else { 0.0 };
    for g in 0..n_a {
        let tg = s1 * unit(g);
        for g2 in 0..n_a {
            k[(n_b + g, n_b + g2)] = tg * unit(g2);
        }
    }
    let t = -(sound * beta) / (r_last * 0.6);
    for g in 0..n_a {
        k[(n - 1, n_b + g)] = t * unit(g);
    }
    for g in 0..n_a {
        k[(n_b + g, n - 1)] = unit(g);
    }
    // The eigenvalues λ = −σ + jω and eigenvectors of D⁻¹·K (complex
    // pairs; the Hessenberg reduction and the Francis QR iteration are
    // faer's).
    let a = Mat::from_fn(n, n, |i, j| k[(i, j)] / dg[i]);
    let decomposition = a.eigen().map_err(|_| BoreError::Eigen)?;
    let values = decomposition.S().column_vector();
    if values.iter().any(|l| !l.re.is_finite() || !l.im.is_finite()) {
        return Err(BoreError::Eigen);
    }
    // The eigenvectors to unit norm, each turned so that its inlet pressure
    // V[nB, j] is real and positive.
    let mut v = decomposition.U().to_owned();
    for j in 0..n {
        let column = v.col_mut(j);
        let turn = Complex64::from_polar(1.0 / column.norm_l2(), -column[n_b].arg());
        for x in column.iter_mut() {
            *x *= turn;
        }
    }
    // The modal weights x: V·x = e_{nB}/D[nB], by LU with partial pivoting;
    // a residual above 1e-8 means the eigenvectors are not a basis.
    let b = Mat::from_fn(n, 1, |i, _| Complex64::new(if i == n_b { 1.0 / dg[i] } else { 0.0 }, 0.0));
    let x = v.partial_piv_lu().solve(&b);
    if 1e-8 < (&v * &x - &b).norm_l2() {
        return Ok(None);
    }
    // The modes in the band, by frequency Im λ.
    let mut idx: Vec<usize> = (0..n)
        .filter(|&j| {
            let f = values[j].im / TAU;
            f >= input.band_low && f.abs() <= fmax
        })
        .collect();
    idx.sort_by(|&a, &b| values[a].im.total_cmp(&values[b].im));
    let cnt = idx.len();
    let mut out = BoreModes {
        valid: false,
        fundamental_hz: 0.0,
        omega: vec![0.0; cnt],
        sigma: vec![0.0; cnt],
        weight_inlet: vec![Complex64::new(0.0, 0.0); cnt],
        weight_next: vec![Complex64::new(0.0, 0.0); cnt],
        real: std::array::from_fn(|_| vec![0.0; cnt]),
    };
    let kf = (input.density * sound) / amin;
    for (kk, &j) in idx.iter().enumerate() {
        out.omega[kk] = values[j].im;
        out.sigma[kk] = -values[j].re;
        // The pressure shapes at the inlet node and one node in, in pascals,
        // and their weighted amplitudes.
        let inlet = v[(n_b, j)] * kf;
        let next = v[(n_b - 1, j)] * kf;
        let xa = x[(j, 0)];
        let (a0, a1) = (inlet * xa, next * xa);
        out.weight_inlet[kk] = a0;
        out.weight_next[kk] = a1;
        out.real[0][kk] = inlet.re;
        out.real[1][kk] = inlet.im;
        out.real[2][kk] = next.re;
        out.real[3][kk] = next.im;
        out.real[4][kk] = xa.re;
        out.real[5][kk] = xa.im;
        if out.omega[kk] < 0.0 || out.sigma[kk] < 0.0 {
            return Ok(None);
        }
    }
    // The loss correction: λ' = q·√((1 − Fv)/(1 + (γ−1)·Ft)).
    let rbar = match input.option {
        LossOption::None => return Ok(Some(out)),
        LossOption::InletRadius => f64::from(pr.r[0]),
        LossOption::MeanRadius => {
            let mut acc = 0.0;
            let mut last = 0;
            if nk != 1 {
                for i in 0..nk - 1 {
                    acc = ((f64::from(pr.x[i + 1]) - f64::from(pr.x[i])) * 0.5)
                        .mul_add(f64::from(pr.r[i]) + f64::from(pr.r[i + 1]), acc);
                }
                last = nk - 1;
            }
            acc / f64::from(pr.x[last])
        }
    };
    let nu = input.density / input.viscosity;
    let kt = (input.density * input.specific_heat) / input.conductivity;
    let sqi = Complex64::i().sqrt();
    let sqi2 = sqi * 2.0;
    for kk in 0..cnt {
        let sg = out.sigma[kk];
        let w = out.omega[kk];
        let lam_ = Complex64::new(-sg, w);
        let (qv, mut fv, mut ft);
        fv = Complex64::new(1.0, 0.0);
        ft = Complex64::new(1.0, 0.0);
        if input.option == LossOption::InletRadius {
            qv = lam_;
            let sv = (lam_ * nu).sqrt();
            let st = (lam_ * kt).sqrt();
            let a = sv * rbar;
            let bq = st * rbar;
            let zv = a * Complex64::i();
            let zt = bq * Complex64::i();
            if zv.re.hypot(zv.im) >= 1e-13 {
                fv = bessel_ratio(zv, Complex64::new(2.0, 0.0), false, sqi)?;
            }
            if zt.re.hypot(zt.im) >= 1e-13 {
                ft = bessel_ratio(zt, Complex64::new(2.0, 0.0), false, sqi)?;
            }
        } else {
            qv = lam_ * Complex64::i();
            let sv = (qv * nu).sqrt();
            let st = (qv * kt).sqrt();
            let zv = sv * rbar;
            let zt = st * rbar;
            if zv.re.hypot(zv.im) >= 1e-13 {
                fv = bessel_ratio(zv, sqi2, true, sqi)?;
            }
            if zt.re.hypot(zt.im) >= 1e-13 {
                ft = bessel_ratio(zt, sqi2, true, sqi)?;
            }
            fv.im = -fv.im;
            ft.im = -ft.im;
        }
        let g1 = input.heat_capacity_ratio - 1.0;
        let rr = Complex64::new(1.0 - fv.re, -fv.im) / Complex64::new(ft.re * g1 + 1.0, ft.im * g1);
        let l2 = qv * rr.sqrt();
        if input.option == LossOption::MeanRadius {
            out.omega[kk] = -l2.re;
            out.sigma[kk] = -l2.im;
        } else {
            out.sigma[kk] = l2.re.abs();
            out.omega[kk] = l2.im;
        }
        if out.omega[kk] < 0.0 || out.sigma[kk] < 0.0 {
            return Ok(None);
        }
    }
    Ok(Some(out))
}

/// `ReedModes::compute`: the modes of the bore, cut to the most the stop
/// keeps. `Ok(None)` when the solver fails; a result that is not valid
/// (the band cut by the bore's length with 24 modes or fewer) is returned
/// with `valid` false, uncut.
pub fn reed_modes(key: &BoreKey) -> Result<Option<BoreModes>, BoreError> {
    let input = input_from_key(key)?;
    let Some(mut modes) = solve(&input)? else { return Ok(None) };
    let found = modes.omega.len();
    if found == 0 {
        return Ok(None);
    }
    modes.fundamental_hz = modes.omega[0] / TAU;
    if !(found > 24 || (input.band_high - 13000.0).abs() <= 0.1) {
        modes.valid = false;
        return Ok(Some(modes));
    }
    let m = found.min(key.max_modes as usize);
    modes.omega.truncate(m);
    modes.sigma.truncate(m);
    modes.weight_inlet.truncate(m);
    modes.weight_next.truncate(m);
    for r in &mut modes.real {
        r.truncate(m);
    }
    modes.valid = true;
    Ok(Some(modes))
}
