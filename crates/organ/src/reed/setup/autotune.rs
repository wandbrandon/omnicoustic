//! The reed's autotune: the harmonic-balance solve that finds the tongue's
//! own frequency for which the tongue, driven by the mouth pressure and
//! loaded by the discretised bore, sounds at the pipe's fixed frequency f₀
//! (`ModeledPipeReed::computeModes`).
//!
//! The pipe's oscillation is a periodic signal at f₀ with 20 harmonics.
//! The unknowns are x\[0\], a DC term; x[1..=20], the real parts of the
//! harmonics; x[22..=40], the imaginary parts of harmonics 2..=20; and
//! x[[`FREQUENCY`]] = x\[21\], which stands in the slot of harmonic 1's
//! imaginary part (the phase reference) and holds **the tongue's
//! frequency in Hz**. The
//! residual is the harmonic-balance error of tongue, flow and bore at that
//! tongue frequency; Newton drives it to zero over a continuation on the
//! harmonic count. Tongue models 2 and 3 are ported (the first model, which
//! no factory stop uses, is refused).
//!
//! The residual, the result writer, the Newton control, the step bound and
//! the harmonic responses follow the original bit for bit; the Jacobian is
//! formed by forward-mode differentiation of the residual's own operations
//! instead of the original's assembly of eight matrix products, so it
//! agrees with the original to rounding order (about 1e-12 of a column's
//! largest entry), and the solved frequency to about 1e-13 cents: the
//! convergence decisions and the results agree.

#![allow(clippy::assign_op_pattern, reason = "the port keeps the original's operand order to compare it line by line")]

use crate::filter_bank::FilterBank;
use crate::flue::setup::autotune::NewtonEnd;
use crate::flue::setup::filters::{MouthFilter, mouth_filter_design};
use crate::reed::TongueModel;
use crate::solve::harmonic::harmonic_dft;
use crate::solve::solve_linear;
use dsp::numeric::complex::Complex64;
use faer::Mat;

/// Harmonics in the full solve.
pub const HARMONICS: usize = 20;
/// Unknowns of the full solve.
pub const UNKNOWNS: usize = 2 * HARMONICS + 1;
/// The unknown that holds the tongue's frequency in Hz: harmonic 1's
/// imaginary part, which the choice of phase fixes at 0, makes room for it.
pub const FREQUENCY: usize = HARMONICS + 1;
const TWO_PI: f64 = std::f64::consts::TAU;

/// Why the autotune is refused (not a failure to converge).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TuneError {
    #[error("the first tongue model is not ported; no factory stop uses it")]
    FirstModel,
    #[error("the output equaliser has not exactly one channel")]
    Channels,
}

/// One section of the output equaliser as the writer evaluates it, in f32:
/// numerator (g, c₀g, c₁g), denominator (1, −c₂, −c₃).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputSection {
    pub numerator: [f32; 3],
    pub denominator: [f32; 3],
}

impl OutputSection {
    /// The sections of an output filter bank's first channel.
    pub fn from_bank(bank: &FilterBank) -> Result<Vec<Self>, TuneError> {
        if bank.channel_count == 0 {
            return Ok(Vec::new());
        }
        if bank.channel_count != 1 {
            return Err(TuneError::Channels);
        }
        let channel = &bank.channels[0];
        Ok(channel
            .sections
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let k = channel.coefficients[i];
                let g = s.gain;
                Self { numerator: [g, k[0] * g, k[1] * g], denominator: [1.0, -k[2], -k[3]] }
            })
            .collect())
    }
}

/// The bore's modes at the sample rate, as the solve reads them (see
/// [`super::discretize::DiscreteModes`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TuneModes {
    pub pole_re: Vec<f64>,
    pub pole_im: Vec<f64>,
    /// I₁'s imaginary and real parts.
    pub integral_im: Vec<f64>,
    pub integral_re: Vec<f64>,
    /// The flow's drive of each mode, real and imaginary.
    pub drive_re: Vec<f64>,
    pub drive_im: Vec<f64>,
    /// The radiated coefficients, real and imaginary.
    pub radiation_re: Vec<f64>,
    pub radiation_im: Vec<f64>,
    /// The sums that feed through, at the reed and radiated.
    pub feed_through_reed: f64,
    pub feed_through_radiated: f64,
}

/// What the autotune is given: the tongue, the pressure and the bore.
#[derive(Debug, Clone, PartialEq)]
pub struct TuneInput {
    /// The tongue model (bilinear or trapezoidal).
    pub model: TongueModel,
    /// The start value of the tongue's ω, rad/s (f₀ a semitone up).
    pub start_omega: f64,
    /// The tongue's quality factor Q.
    pub q: f64,
    /// The softness ε of the opening ½(h + √(h² + ε)).
    pub softness: f64,
    /// The coupling and the opening gain.
    pub coupling: f64,
    pub opening_gain: f64,
    /// The nominal pressure.
    pub pressure_nominal: f64,
    /// The internal sample rate and the pipe's frequency, Hz.
    pub sample_rate: f64,
    pub frequency: f64,
    /// The flow filter's corner (the band limit, Hz) and kind (0 in every
    /// stop).
    pub band_limit: f64,
    pub flow_filter: MouthFilter,
    pub modes: TuneModes,
    /// The output equaliser's sections, for the levels.
    pub output_sections: Vec<OutputSection>,
    /// A previous solution to start from, in place of the cold start.
    pub warm: Option<[f64; UNKNOWNS]>,
}

/// What the autotune finds.
#[derive(Debug, Clone, PartialEq)]
pub struct TuneResult {
    /// The last Newton solve converged.
    pub converged: bool,
    /// 2|X_k| and atan(Im/Re) of harmonics 1..=20.
    pub amplitudes: [f64; HARMONICS],
    pub phases: [f64; HARMONICS],
    /// The DC term x\[0\].
    pub dc: f64,
    /// The solved tongue frequency as ω, rad/s.
    pub tongue_omega: f64,
    /// The peak of the radiated signal, of X/Y, and of the flow's AC part.
    pub levels: [f64; 3],
    /// The radiated spectrum, harmonics 0..=20.
    pub spectrum: Vec<Complex64>,
    /// All 41 unknowns.
    pub unknowns: [f64; UNKNOWNS],
}

/// The state the residual and the writer read: the tables of the harmonic
/// responses over harmonics 0..=20.
struct State<'a> {
    input: &'a TuneInput,
    fs: f64,
    model: TongueModel,
    /// Ω·k, sin kθ, cos kθ, sin kθ/2, cos kθ/2, sin²(kθ/2)/cos(kθ/2).
    w: [f64; HARMONICS + 1],
    s: [f64; HARMONICS + 1],
    cs: [f64; HARMONICS + 1],
    sh: [f64; HARMONICS + 1],
    ch: [f64; HARMONICS + 1],
    qh: [f64; HARMONICS + 1],
    z: [Complex64; HARMONICS + 1],
    /// The bore's admittance seen by the flow, with the flow filter's path
    /// from the mouth pressure folded in.
    y: [Complex64; HARMONICS + 1],
}

/// Rotation recurrences for the per-harmonic tables (initState).
fn init_state(
    f0: f64,
    fs: f64,
    nh: usize,
    w: &mut [f64],
    s: &mut [f64],
    cs: &mut [f64],
    sh: &mut [f64],
    ch: &mut [f64],
    z: &mut [Complex64],
    q: &mut [f64],
) {
    let t = 1.0 / fs;
    let big_w = f0 * TWO_PI;
    let th = big_w * t;
    let (s1, c1) = th.sin_cos();
    let (s2, c2) = (th * 0.5).sin_cos();
    let (mut ck, mut sk, mut chk, mut shk) = (1.0f64, 0.0f64, 1.0f64, 0.0f64);
    for k in 1..=nh {
        let cn = ck.mul_add(c1, sk * -s1);
        let sn = sk.mul_add(c1, s1 * ck);
        let chn = chk.mul_add(c2, shk * -s2);
        let shn = shk.mul_add(c2, s2 * chk);
        ck = cn;
        sk = sn;
        chk = chn;
        shk = shn;
        w[k] = big_w * k as f64;
        cs[k] = ck;
        s[k] = sk;
        ch[k] = chk;
        sh[k] = shk;
        let a = chk;
        let b = shk + shk;
        let re = a * ck + b * sk;
        let im = b * ck - a * sk;
        z[k] = Complex64::new(re, im);
        q[k] = (shk * shk) / chk;
    }
}

impl<'a> State<'a> {
    /// The harmonic responses (flow filter and bore), or None where the
    /// original asserts (Y₀ with an imaginary part).
    fn new(input: &'a TuneInput) -> Result<Option<Self>, TuneError> {
        let fs = input.sample_rate;
        let k = HARMONICS + 1;
        let mut st = State {
            input,
            fs,
            model: input.model,
            w: [0.0; HARMONICS + 1],
            s: [0.0; HARMONICS + 1],
            cs: [1.0; HARMONICS + 1],
            sh: [0.0; HARMONICS + 1],
            ch: [1.0; HARMONICS + 1],
            qh: [0.0; HARMONICS + 1],
            z: [Complex64::new(1.0, 0.0); HARMONICS + 1],
            y: [Complex64::new(0.0, 0.0); HARMONICS + 1],
        };
        init_state(
            input.frequency,
            fs,
            HARMONICS,
            &mut st.w,
            &mut st.s,
            &mut st.cs,
            &mut st.sh,
            &mut st.ch,
            &mut st.z,
            &mut st.qh,
        );
        let t = 1.0 / fs;
        let (den, num) = mouth_filter_design(input.flow_filter, input.band_limit as f32, fs as f32);
        let m = &input.modes;
        // The flow filter's response per harmonic: the path from the mouth
        // pressure to the reed.
        let mut path = [Complex64::new(0.0, 0.0); HARMONICS + 1];
        for kk in 0..k {
            let (mut dre, mut dim, mut nre, mut nim) = (0.0, 0.0, 0.0, 0.0);
            for i in 0..3usize {
                let (sn, cos_) = (t * (st.w[kk] * f64::from(i as u32))).sin_cos();
                let d = den[i];
                let nn = num[i];
                dre += d * cos_;
                dim -= d * sn;
                nre += cos_ * nn;
                nim -= sn * nn;
            }
            path[kk] = Complex64::new(nre, nim) / Complex64::new(dre, dim);
        }
        let nm = m.pole_re.len();
        for kk in 0..k {
            let mut y = Complex64::new(0.0, 0.0);
            for mm in 0..nm {
                let a = st.cs[kk] - m.pole_re[mm];
                let b = st.s[kk];
                let zi = m.pole_im[mm];
                let d0 = a * a - b * b;
                let d3 = a * b + a * b;
                let p = m.integral_im[mm];
                let q = m.integral_re[mm];
                let u = m.drive_re[mm];
                let v = m.drive_im[mm];
                let re = v * (a * p + zi * q) + (a * q - p * zi) * u;
                let im = (b * p) * v + (b * q) * u;
                let t_ = Complex64::new(re, im) / Complex64::new(d0 + zi * zi, d3);
                y = t_ + y;
            }
            st.y[kk] = y;
        }
        let s5 = m.feed_through_reed;
        for kk in 0..k {
            let p = path[kk] * st.y[kk];
            st.y[kk] = Complex64::new(-(s5 + p.re), -p.im);
        }
        if st.y[0].im != 0.0 {
            return Ok(None);
        }
        Ok(Some(st))
    }
}

fn spectrum_of(x: &[f64], nh: usize) -> [f64; 2 * HARMONICS + 2] {
    let mut xx = [0.0; 2 * HARMONICS + 2];
    xx[0] = x[0];
    xx[1..=nh].copy_from_slice(&x[1..=nh]);
    xx[nh + 1] = 0.0;
    xx[nh + 2..x.len()].copy_from_slice(&x[nh + 2..]);
    xx
}

/// The pressure across the reed per harmonic, F₀ with the nominal
/// pressure, and its synthesis in time.
fn pressure_spectrum(xx: &[f64], nh: usize, base: f64) -> [Complex64; HARMONICS + 1] {
    let mut f = [Complex64::new(0.0, 0.0); HARMONICS + 1];
    f[0] = Complex64::new(base - xx[0], 0.0);
    for k in 1..=nh {
        f[k] = Complex64::new(-xx[k], -xx[nh + k]);
    }
    f
}

/// The residual at `x` (n = 2·nh + 1 unknowns).
fn residual(st: &State, x: &[f64], out: &mut [f64]) {
    let n = x.len();
    let nh = (n - 1) / 2;
    let k_count = nh + 1;
    let inp = st.input;
    let xx = spectrum_of(x, nh);
    let om = x[nh + 1] * TWO_PI;
    let om2 = om * om;
    let iom = 1.0 / om;
    let fs = st.fs;
    let model = st.model;
    let d11 = (om / inp.coupling).sqrt();
    let base = inp.pressure_nominal;
    let kt = if model == TongueModel::Bilinear { iom * inp.coupling } else { 1.0 / d11 };
    let Some(dft) = harmonic_dft(nh) else {
        // No tables for this harmonic count: NaN, which no Newton step reads as converged.
        out.fill(f64::NAN);
        return;
    };
    let f = pressure_spectrum(&xx, nh, base);
    let mut p = [0.0; 128];
    for t in &mut p {
        *t = f[0].re;
    }
    for k in 1..=nh {
        for (t, o) in p.iter_mut().enumerate() {
            *o += f[k].re.mul_add(dft.synthesis[(t, k)], dft.synthesis[(t, nh + 1 + k)] * f[k].im);
        }
    }
    // The tongue's response per harmonic.
    let mut tr = [Complex64::new(0.0, 0.0); HARMONICS + 1];
    if model == TongueModel::Bilinear {
        let e = fs * (1.0 / inp.q);
        let iom2 = 1.0 / om2;
        for k in 0..k_count {
            let cc = st.cs[k];
            let mut d = (cc - 1.0) + (cc - 1.0);
            d *= fs;
            d *= fs;
            let re = d.mul_add(iom2, cc * 0.5) + 0.5;
            tr[k] = Complex64::new(1.0, 0.0) / Complex64::new(re, iom * (e * st.s[k]));
        }
    } else {
        let mut q2 = 1.0 / inp.q;
        q2 += q2;
        let g = -(om * inp.coupling).sqrt();
        for k in 0..k_count {
            let mut d0 = st.qh[k] * -4.0;
            d0 *= fs;
            d0 *= fs;
            tr[k] = Complex64::new(g, 0.0) / Complex64::new(d0.mul_add(iom, om * st.ch[k]), fs * (q2 * st.sh[k]));
        }
    }
    // The tongue's motion per harmonic: v (time synthesis) and w.
    let mut w = [Complex64::new(0.0, 0.0); HARMONICS + 1];
    let mut v = [Complex64::new(0.0, 0.0); HARMONICS + 1];
    for k in 0..k_count {
        if model == TongueModel::Bilinear {
            let a = (if k == 0 { 1.0 } else { 0.0 }) - f[k].re;
            let fi = f[k].im;
            let t = tr[k];
            let vr = a * t.re + fi * t.im;
            let vi = a * t.im - fi * t.re;
            let d3 = fs * st.s[k];
            let (wr, wi) = (-(vi * d3), vr * d3);
            v[k] = Complex64::new(vr, vi);
            w[k] = Complex64::new(wr, wi);
        } else {
            let pp = f[k] * tr[k];
            let q = pp * d11 * st.z[k];
            let vr = (if k == 0 { 1.0 } else { 0.0 }) + q.re;
            let vi = q.im;
            let d3 = fs * (st.sh[k] + st.sh[k]);
            let (wr, wi) = (-(pp.im * d3), pp.re * d3);
            v[k] = Complex64::new(vr, vi);
            w[k] = Complex64::new(wr, wi);
        }
    }
    let mut u = [0.0; 128];
    for k in 0..k_count {
        for (t, o) in u.iter_mut().enumerate() {
            *o += v[k].re.mul_add(dft.synthesis[(t, k)], dft.synthesis[(t, nh + 1 + k)] * v[k].im);
        }
    }
    // The flow through the opening.
    let hneg = -inp.opening_gain;
    let mut fl = [0.0; 128];
    for t in 0..128 {
        let h = ((u[t] + (inp.softness + u[t] * u[t]).sqrt()) * 0.5) * hneg;
        let sq = p[t].abs().sqrt();
        fl[t] = if p[t] < 0.0 { -(sq * h) } else { sq * h };
    }
    // Its spectrum plus the velocity term, through the bore.
    for k in 0..k_count {
        let (mut gr, mut gi) = (0.0, 0.0);
        for t in 0..128 {
            gr = dft.analysis_cos[(k, t)] * fl[t] + gr;
            gi = dft.analysis_sin[(k, t)] * fl[t] + gi;
        }
        let g = Complex64::new(w[k].re * kt + gr, w[k].im * kt + gi);
        let pp = g * st.y[k];
        if k == 0 {
            out[0] = (xx[0] - pp.re) / xx[1];
        } else {
            out[k] = (xx[k] - pp.re) / xx[1];
            out[nh + k] = (xx[nh + k] - pp.im) / xx[1];
        }
    }
}

/// The result writer: the radiated spectrum, its levels and X/Y, for the
/// final 41 unknowns.
fn write_result(st: &State, x: &[f64]) -> (Vec<Complex64>, [f64; 3]) {
    let nh = (x.len() - 1) / 2;
    let k_count = nh + 1;
    let inp = st.input;
    let xx = spectrum_of(x, nh);
    let om = x[nh + 1] * TWO_PI;
    let om2 = om * om;
    let fs = st.fs;
    let base = inp.pressure_nominal;
    let Some(dft) = harmonic_dft(nh) else { return (Vec::new(), [f64::NAN; 3]) };
    let f = pressure_spectrum(&xx, nh, base);
    let mut p = [0.0; 128];
    for t in &mut p {
        *t = f[0].re;
    }
    for k in 1..=nh {
        for (t, o) in p.iter_mut().enumerate() {
            *o += f[k].re.mul_add(dft.synthesis[(t, k)], dft.synthesis[(t, nh + 1 + k)] * f[k].im);
        }
    }
    // Every model uses the second model's response here.
    let fs2 = fs * fs;
    let iom = 1.0 / om;
    let e = fs * (1.0 / inp.q);
    let iom2 = 1.0 / om2;
    let mut tr = [Complex64::new(0.0, 0.0); HARMONICS + 1];
    for k in 0..k_count {
        let cc = st.cs[k];
        let mut d = (cc - 1.0) + (cc - 1.0);
        d *= fs2;
        let re = d.mul_add(iom2, cc * 0.5) + 0.5;
        tr[k] = Complex64::new(1.0, 0.0) / Complex64::new(re, iom * (e * st.s[k]));
    }
    let mut u = [0.0; 128];
    for k in 0..k_count {
        let a = (if k == 0 { 1.0 } else { 0.0 }) - f[k].re;
        let fi = f[k].im;
        let vr = a * tr[k].re + fi * tr[k].im;
        let vi = a * tr[k].im - fi * tr[k].re;
        for (t, o) in u.iter_mut().enumerate() {
            *o += vr.mul_add(dft.synthesis[(t, k)], dft.synthesis[(t, nh + 1 + k)] * vi);
        }
    }
    let hneg = -inp.opening_gain;
    let mut fl = [0.0; 128];
    let mut fsum = 0.0;
    for t in 0..128 {
        let h = ((u[t] + (inp.softness + u[t] * u[t]).sqrt()) * 0.5) * hneg;
        let sq = p[t].abs().sqrt();
        fl[t] = if p[t] < 0.0 { -(sq * h) } else { sq * h };
        fsum += fl[t];
    }
    let m = &inp.modes;
    let nm = m.pole_re.len();
    let it = 1.0 / fs;
    let mut out = vec![Complex64::new(0.0, 0.0); k_count];
    let mut w2 = vec![Complex64::new(0.0, 0.0); k_count];
    for k in 0..k_count {
        let wk = st.w[k];
        let (mut s11, mut s10) = (0.0, 0.0);
        for mm in 0..nm {
            let a = st.cs[k] - m.pole_re[mm];
            let b = st.s[k];
            let zi = m.pole_im[mm];
            let d0 = a * a - b * b;
            let d3 = a * b + a * b;
            let pp = m.integral_im[mm];
            let q = m.integral_re[mm];
            let uu = m.radiation_re[mm];
            let vv = m.radiation_im[mm];
            let re = vv * (a * pp + zi * q) + (a * q - pp * zi) * uu;
            let im = (b * pp) * vv + (b * q) * uu;
            let t_ = Complex64::new(re, im) / Complex64::new(d0 + zi * zi, d3);
            s11 += t_.re;
            s10 += t_.im;
        }
        let vk = Complex64::new(-(m.feed_through_radiated + s11), -s10);
        let y = st.y[k];
        let xk = Complex64::new(xx[k], if k == 0 { 0.0 } else { xx[nh + k] });
        let num = vk * xk;
        out[k] = num / y;
        w2[k] = xk / y;
        let th = it * wk;
        let (s1, c1) = th.sin_cos();
        let (s2, c2) = (th + th).sin_cos();
        let mut pn = Complex64::new(1.0, 0.0);
        let mut pd = Complex64::new(1.0, 0.0);
        for sec in &inp.output_sections {
            let (n0, n1, n2) = (f64::from(sec.numerator[0]), f64::from(sec.numerator[1]), f64::from(sec.numerator[2]));
            let nz = Complex64::new((c1 * n1 + n0) + c2 * n2, -(s1 * n1) - s2 * n2);
            pn = pn * nz;
            let (e0, e1, e2) =
                (f64::from(sec.denominator[0]), f64::from(sec.denominator[1]), f64::from(sec.denominator[2]));
            let dz = Complex64::new((c1 * e1 + e0) + c2 * e2, -(s1 * e1) - s2 * e2);
            pd = pd * dz;
        }
        let o = pn * out[k];
        out[k] = o / pd;
    }
    let mut s1v = [out[0].re; 128];
    let mut s2v = [w2[0].re; 128];
    for k in 1..=nh {
        for t in 0..128 {
            let ca = dft.synthesis[(t, k)];
            let sb = dft.synthesis[(t, nh + 1 + k)];
            s1v[t] += out[k].re.mul_add(ca, sb * out[k].im);
            s2v[t] += w2[k].re.mul_add(ca, sb * w2[k].im);
        }
    }
    let mut lev = [0.0f64; 3];
    let mean = fsum / 128.0;
    for t in 0..128 {
        let a = s1v[t].abs();
        if a > lev[0] {
            lev[0] = a;
        }
        let b = s2v[t].abs();
        if b > lev[1] {
            lev[1] = b;
        }
        let cc = (fl[t] - mean).abs();
        if cc > lev[2] {
            lev[2] = cc;
        }
    }
    (out, lev)
}

// ---- The Jacobian by forward-mode differentiation of the residual ----------

#[derive(Clone, Copy)]
struct Dd {
    v: f64,
    d: f64,
}

fn dd(v: f64, d: f64) -> Dd {
    Dd { v, d }
}
fn da(a: Dd, b: Dd) -> Dd {
    dd(a.v + b.v, a.d + b.d)
}
fn ds(a: Dd, b: Dd) -> Dd {
    dd(a.v - b.v, a.d - b.d)
}
fn dm(a: Dd, b: Dd) -> Dd {
    dd(a.v * b.v, a.d * b.v + a.v * b.d)
}
fn ddv(a: Dd, b: Dd) -> Dd {
    let q = a.v / b.v;
    dd(q, (a.d - q * b.d) / b.v)
}
fn dsq(a: Dd) -> Dd {
    let s = a.v.sqrt();
    dd(s, a.d / (2.0 * s))
}
fn dk(v: f64) -> Dd {
    dd(v, 0.0)
}
fn dneg(a: Dd) -> Dd {
    dd(-a.v, -a.d)
}

#[derive(Clone, Copy)]
struct Dc {
    re: Dd,
    im: Dd,
}

fn c2(re: Dd, im: Dd) -> Dc {
    Dc { re, im }
}
fn cm(a: Dc, b: Dc) -> Dc {
    c2(ds(dm(a.re, b.re), dm(a.im, b.im)), da(dm(a.re, b.im), dm(a.im, b.re)))
}
fn cdv(a: Dc, b: Dc) -> Dc {
    let den = da(dm(b.re, b.re), dm(b.im, b.im));
    c2(ddv(da(dm(a.re, b.re), dm(a.im, b.im)), den), ddv(ds(dm(a.im, b.re), dm(a.re, b.im)), den))
}
fn ck(z: Complex64) -> Dc {
    c2(dk(z.re), dk(z.im))
}

/// The derivative of the residual with respect to unknown `j`, by dual
/// numbers through the residual's operations.
fn residual_dual(st: &State, x: &[f64], j: usize, dr: &mut [f64]) {
    let n = x.len();
    let nh = (n - 1) / 2;
    let k_count = nh + 1;
    let inp = st.input;
    let mut xx = [dd(0.0, 0.0); 2 * HARMONICS + 2];
    for i in 0..n {
        xx[i] = dd(x[i], if i == j { 1.0 } else { 0.0 });
    }
    xx[nh + 1] = dk(0.0);
    let om = dd(x[nh + 1] * TWO_PI, if j == nh + 1 { TWO_PI } else { 0.0 });
    let om2 = dm(om, om);
    let iom = ddv(dk(1.0), om);
    let fs = dk(st.fs);
    let model = st.model;
    let d11 = dsq(ddv(om, dk(inp.coupling)));
    let base = dk(inp.pressure_nominal);
    let kt = if model == TongueModel::Bilinear { dm(iom, dk(inp.coupling)) } else { ddv(dk(1.0), d11) };
    let Some(dft) = harmonic_dft(nh) else {
        dr.fill(f64::NAN);
        return;
    };
    let mut f = [c2(dk(0.0), dk(0.0)); HARMONICS + 1];
    let mut tr = [c2(dk(0.0), dk(0.0)); HARMONICS + 1];
    let mut w = [c2(dk(0.0), dk(0.0)); HARMONICS + 1];
    let mut v = [c2(dk(0.0), dk(0.0)); HARMONICS + 1];
    f[0] = c2(ds(base, xx[0]), dk(0.0));
    for k in 1..=nh {
        f[k] = c2(dneg(xx[k]), dneg(xx[nh + k]));
    }
    for k in 0..k_count {
        let s = dk(st.s[k]);
        if model == TongueModel::Bilinear {
            let d = dm(fs, dm(fs, dk((st.cs[k] - 1.0) * 2.0)));
            let re = da(da(dm(d, ddv(dk(1.0), om2)), dk(st.cs[k] * 0.5)), dk(0.5));
            tr[k] = cdv(c2(dk(1.0), dk(0.0)), c2(re, dm(iom, dm(dk(st.fs / inp.q), s))));
        } else {
            let g = dneg(dsq(dm(om, dk(inp.coupling))));
            let re = da(dm(dk(st.fs * st.fs * st.qh[k] * -4.0), iom), dm(om, dk(st.ch[k])));
            tr[k] = cdv(c2(g, dk(0.0)), c2(re, dk(st.fs * (2.0 / inp.q) * st.sh[k])));
        }
        if model == TongueModel::Bilinear {
            let a = ds(if k == 0 { dk(1.0) } else { dk(0.0) }, f[k].re);
            v[k] = cm(c2(a, dneg(f[k].im)), tr[k]);
            w[k] = cm(v[k], c2(dk(0.0), dm(fs, s)));
        } else {
            let pp = cm(f[k], tr[k]);
            let q = cm(c2(dm(d11, pp.re), dm(d11, pp.im)), ck(st.z[k]));
            v[k] = c2(da(dk(if k == 0 { 1.0 } else { 0.0 }), q.re), q.im);
            w[k] = cm(pp, c2(dk(0.0), dk(st.fs * 2.0 * st.sh[k])));
        }
    }
    let mut fl = [dk(0.0); 128];
    for t in 0..128 {
        let mut p = f[0].re;
        let mut u = dk(0.0);
        for k in 1..=nh {
            p = da(p, da(dm(f[k].re, dk(dft.synthesis[(t, k)])), dm(f[k].im, dk(dft.synthesis[(t, nh + 1 + k)]))));
        }
        for k in 0..k_count {
            u = da(u, da(dm(v[k].re, dk(dft.synthesis[(t, k)])), dm(v[k].im, dk(dft.synthesis[(t, nh + 1 + k)]))));
        }
        let h = dm(dm(da(u, dsq(da(dk(inp.softness), dm(u, u)))), dk(0.5)), dk(-inp.opening_gain));
        let ap = if p.v < 0.0 { dneg(p) } else { p };
        let fv = dm(dsq(ap), h);
        fl[t] = if p.v < 0.0 { dneg(fv) } else { fv };
    }
    let x1 = xx[1];
    for k in 0..k_count {
        let (mut gr, mut gi) = (dk(0.0), dk(0.0));
        for t in 0..128 {
            gr = da(gr, dm(dk(dft.analysis_cos[(k, t)]), fl[t]));
            gi = da(gi, dm(dk(dft.analysis_sin[(k, t)]), fl[t]));
        }
        let g = c2(da(dm(w[k].re, kt), gr), da(dm(w[k].im, kt), gi));
        let p = cm(g, ck(st.y[k]));
        if k == 0 {
            dr[0] = ddv(ds(xx[0], p.re), x1).d;
        } else {
            dr[k] = ddv(ds(xx[k], p.re), x1).d;
            dr[nh + k] = ddv(ds(xx[nh + k], p.im), x1).d;
        }
    }
}

fn jacobian(st: &State, x: &[f64]) -> Mat<f64> {
    let n = x.len();
    let mut j = Mat::zeros(n, n);
    let mut column = vec![0.0; n];
    for col in 0..n {
        residual_dual(st, x, col, &mut column);
        for (row, &value) in column.iter().enumerate() {
            j[(row, col)] = value;
        }
    }
    j
}

/// The largest step along `d` that keeps the frequency unknown inside
/// (10, 10000) Hz by a 1 % margin and X₁'s real part positive. NaN where the
/// original asserts.
fn max_step(x: &[f64], d: &[f64], bound: f64) -> f64 {
    let n = x.len();
    let fi = (n - 1) / 2 + 1;
    let f = x[fi];
    let df = d[fi];
    let mut lam = bound;
    if df > 0.0 {
        let t = ((10000.0 - f) / df) * 0.99;
        lam = if t < lam { t } else { lam };
    } else if df < 0.0 {
        let t = ((f - 10.0) / df) * -0.99;
        lam = if t < lam { t } else { lam };
    }
    let a1 = x[1];
    let da1 = d[1];
    if da1 < 0.0 {
        let t = (a1 / da1) * -0.99;
        lam = if t < lam { t } else { lam };
    }
    if !(lam.mul_add(da1, a1) > 0.0) {
        return f64::NAN;
    }
    lam
}

fn bad_entry(v: f64) -> bool {
    v.is_nan() || v.abs() > 1e10
}

/// The Newton control: converged, or the iterations ran out or the
/// frequency left (10, 10000) Hz with a last residual under 5e-5 (close) or
/// not (far); a residual or step that is NaN or beyond 1e10 ends it at once.
fn newton(st: &State, max_iter: usize, x: &mut [f64]) -> NewtonEnd {
    if max_iter == 0 {
        return NewtonEnd::Converged;
    }
    let n = x.len();
    let mut hist = vec![0.0f64; max_iter];
    let fi = (n - 1) / 2 + 1;
    let mut r = vec![0.0; n];
    let mut rt = vec![0.0; n];
    let mut y = vec![0.0; n];
    let mut it = 0usize;
    loop {
        residual(st, x, &mut r);
        let mut s = 0.0;
        for &v in &r {
            if bad_entry(v) {
                return NewtonEnd::NotANumber;
            }
            s = v * v + s;
        }
        hist[it] = s.sqrt();
        if hist[it] < 1e-6 {
            return NewtonEnd::Converged;
        }
        let jm = jacobian(st, x);
        let solved = solve_linear(&jm, &r);
        let d: Vec<f64> = solved.iter().map(|v| -v).collect();
        if d.iter().any(|&v| bad_entry(v)) {
            return NewtonEnd::NotANumber;
        }
        let lmax = max_step(x, &d, 2.0);
        let lmin = if lmax > 0.1 { 0.1 } else { lmax * 0.01 };
        const N: usize = 15;
        let step = ((lmax / lmin).ln() / (N as f64 - 1.0)).exp();
        let mut lam = lmin / step;
        let mut best_i = 0usize;
        let mut best = f64::MAX;
        for k in 0..N {
            lam *= step;
            for i in 0..n {
                y[i] = lam.mul_add(d[i], x[i]);
            }
            residual(st, &y, &mut rt);
            let mut e = 0.0;
            for &v in &rt {
                e += v * v;
            }
            if e < best {
                best = e;
                best_i = k;
            }
        }
        let nm1 = N as f64 - 1.0;
        let bi = best_i as f64;
        let ls = (lmin.ln() + ((lmax / lmin).ln() * bi) / nm1).exp();
        for i in 0..n {
            x[i] = ls.mul_add(d[i], x[i]);
        }
        it += 1;
        let f = x[fi];
        if !(f < 10000.0 && f > 10.0) || it == max_iter {
            break;
        }
    }
    let last = hist[max_iter - 1];
    if last >= 5e-5 || last.is_nan() { NewtonEnd::Far } else { NewtonEnd::Close }
}

/// Runs the autotune. `Ok(None)` when the original's harmonic responses
/// assert (Y₀ with an imaginary part), which cannot happen for a real
/// bore; the result's `converged` is false for a pipe that does not tune:
/// the pipe is invalid and stays silent.
pub fn run(input: &TuneInput) -> Result<Option<TuneResult>, TuneError> {
    if input.model == TongueModel::First {
        return Err(TuneError::FirstModel);
    }
    let Some(st) = State::new(input)? else { return Ok(None) };
    let mut x = [0.0f64; UNKNOWNS];
    let mut y = [0.0f64; UNKNOWNS];
    if let Some(warm) = &input.warm {
        x = *warm;
    } else {
        // The fundamental starts at amplitude 0.5 and phase 0 (its imaginary
        // part is the frequency, below); the rest start at 0.
        x[1] = 0.5;
        x[FREQUENCY] = input.start_omega / TWO_PI;
        for nh in 1..HARMONICS {
            let n = 2 * nh + 1;
            y[0] = x[0];
            y[1..=nh].copy_from_slice(&x[1..=nh]);
            for k in 0..nh {
                y[nh + 1 + k] = x[FREQUENCY + k];
            }
            if newton(&st, 15, &mut y[..n]) == NewtonEnd::Converged {
                x[0] = y[0];
                for k in 0..nh {
                    x[1 + k] = y[1 + k];
                    x[FREQUENCY + k] = y[nh + 1 + k];
                }
                break;
            }
        }
    }
    y = x;
    let end = newton(&st, 60, &mut y);
    let mut amplitudes = [0.0; HARMONICS];
    let mut phases = [0.0; HARMONICS];
    for k in 0..HARMONICS {
        let re = y[1 + k];
        let im = if k == 0 { 0.0 } else { y[FREQUENCY + k] };
        let a = (re * re + im * im).sqrt();
        amplitudes[k] = a + a;
        phases[k] = (im / re).atan();
    }
    let (spectrum, levels) = write_result(&st, &y);
    Ok(Some(TuneResult {
        converged: end == NewtonEnd::Converged,
        amplitudes,
        phases,
        dc: y[0],
        tongue_omega: y[FREQUENCY] * TWO_PI,
        levels,
        spectrum,
        unknowns: y,
    }))
}
