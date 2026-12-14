//! The autotune: a
//! harmonic-balance solve of the pipe's periodic steady state at the
//! nominal pressure. It gives the retuned mode-0 frequency (the jet's
//! reference frequency, which the delay and drive constants divide by),
//! the retuned mode frequencies, the steady output levels (the gain
//! normalisers) and the start state's harmonic amplitudes and phases.
//!
//! The unknowns are the harmonics 0..=nh of the mouth velocity v(t) over
//! one period of 128 samples, with the retuned frequency r in place of
//! the sine part of harmonic 1 (which fixes the phase). One evaluation
//! ([`Solver::residual`]) synthesises v(t), drives the jet
//! a·tanh(b·v − y₀) and the Bernoulli loss −β·v·|v| with it, analyses
//! both, delays the jet by τ(r), adds the loss, and passes the sum through
//! the modes' response at r and the mouth filter: a fixed point x = g(x)
//! is the steady oscillation. Newton ([`Solver::newton`]) solves
//! x − g(x) = 0 with a 30-step line search, for 1, 2, … 19 harmonics until
//! one converges from the cold start, then for all 20.
//!
//! Ported line for line from research/organ/solver-refs/
//! flue_autotune_ref.c, which is proven bit-identical to the original;
//! research/organ/notes/flue-autotune.md is the map and
//! flue-autotune-port.md the proofs of this port.

use super::curve::{self, Interpolation};
use super::filters::{MouthFilter, mouth_filter_design};
use super::modes::Modes;
use crate::filter_bank::FilterBank;
use crate::solve::{PERIOD_SAMPLES, harmonic_dft, solve_linear};
use dsp::numeric::complex::Complex64;
use faer::{Col, ColRef, Mat};
use library::{Boundary, Curve};
use std::f64::consts::TAU;

/// The harmonics of the final solve (and of the start state).
pub const HARMONICS: usize = 20;

/// Newton's iterations per solve.
const NEWTON_ITERATIONS: usize = 15;

/// The line search: 30 trial steps spaced geometrically between λmin
/// (0.001, or λ/100 when λ is smaller) and λ ≤ 1.
const SEARCH_STEPS: u32 = 30;
const SEARCH_GEOMETRIC: bool = true;
const SEARCH_MIN: f64 = 0.001;
const SEARCH_MAX: f64 = 1.0;

/// One biquad of the output filter's first channel, as the result's
/// level reads it: the section gain and b1, b2, −a1, −a2 (normalised).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputStage {
    pub gain: f32,
    pub coefficients: [f32; 4],
}

/// The output filter's stages as the autotune reads them: channel 0's
/// sections, and the channel count (the original asserts it is at most 2).
pub fn output_stages(bank: &FilterBank) -> (u32, Vec<OutputStage>) {
    let stages = match bank.channels.first() {
        Some(channel) if bank.channel_count > 0 => channel
            .sections
            .iter()
            .zip(&channel.coefficients)
            .map(|(s, &coefficients)| OutputStage { gain: s.gain, coefficients })
            .collect(),
        _ => Vec::new(),
    };
    (bank.channel_count, stages)
}

/// What the autotune solves from (the original's parameter block, which
/// is also its cache key).
#[derive(Debug, Clone, PartialEq)]
pub struct AutoTuneInput {
    pub air_density: f64,
    /// The windway jet's jet thickness (the cut-up over the windway ratio).
    pub windway: f64,
    pub cutup: f64,
    pub mouth_width: f64,
    pub bore_area: f64,
    /// The jet offset y₀ (scaled by the windway for the windway jet).
    pub jet_offset: f64,
    /// 1: the windway jet, 2: the scaled jet.
    pub jet_model: u32,
    /// The windway jet's spreading exponent and velocity factor.
    pub spreading: f64,
    pub velocity_factor: f64,
    /// The jet speed coefficient, the Bernoulli loss coefficient, the jet
    /// gain (brightness applied on the second run) and the drive scale.
    pub jet_speed: f64,
    pub bernoulli: f64,
    pub jet_gain: f64,
    pub drive_scale: f64,
    /// Each mode's share of the mouth velocity.
    pub mouth_weight: Vec<f64>,
    pub nominal_pressure: f64,
    pub host_rate: f64,
    pub sample_rate: f64,
    /// The mouth filter's cutoff (the band limit), Hz.
    pub band_limit: f64,
    pub fundamental: f64,
    pub mouth_filter: MouthFilter,
    /// The modes: their qualities and channel weights.
    pub modes: Modes,
    /// The mode frequencies the solve starts from (the modes' own, or the
    /// first run's retuned ones).
    pub mode_frequencies: Vec<f64>,
    /// The output filter: its channel count and channel 0's stages.
    pub output_channels: u32,
    pub output_stages: Vec<OutputStage>,
}

/// What the autotune gives.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AutoTuneResult {
    /// The final solve converged and the jet frequency is within 10 Hz to
    /// 15 kHz.
    pub ok: bool,
    /// Per harmonic 1..=20 of the mouth velocity: |x_k| and atan(im/re)
    /// (harmonic 1's phase is 0: its sine slot holds the frequency).
    pub amplitudes: Vec<f64>,
    pub phases: Vec<f64>,
    /// Mode 0's steady amplitude (the regime controller's reference).
    pub reference_amplitude: f64,
    /// The jet's reference frequency: the retuned mode 0, Hz.
    pub jet_frequency: f64,
    pub mode_frequencies: Vec<f64>,
    /// The peaks over one period of the mouth velocity, its derivative,
    /// the mouth's radiation and the open end's.
    pub levels: [f64; 4],
    /// Per harmonic 0..=20: the mouth's and the open end's radiated
    /// spectrum.
    pub mouth_radiation: Vec<Complex64>,
    pub end_radiation: Vec<Complex64>,
}

/// An autotune the original refuses (its assertions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AutoTuneError {
    #[error("the autotune has no law for jet model {0}")]
    JetModel(u32),
    #[error("the pipe has no modes")]
    NoModes,
    #[error("the output filter has more than two channels")]
    OutputChannels,
    #[error("the Newton step bound is not positive")]
    StepBound,
    #[error("a Newton step is not a number")]
    NotANumber,
}

/// The jet's law and its constants (state +0x28..+0x60).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum JetLaw {
    /// The windway jet: with d = r·`drive`, amplitude a = `amplitude`·d,
    /// gain b = `gain`/d, delay τ = `delay`/d.
    Windway { drive: f64, gain: f64, amplitude: f64, delay: f64 },
    /// The scaled jet: a = `amplitude`/r, b = `gain`, τ = `delay`/r.
    Scaled { amplitude: f64, gain: f64, delay: f64 },
}

/// The jet's coefficients at one frequency, and their derivatives by it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct JetAt {
    amplitude: f64,
    gain: f64,
    delay: f64,
    d_amplitude: f64,
    d_gain: f64,
    d_delay: f64,
}

impl JetLaw {
    fn at(self, r: f64) -> JetAt {
        match self {
            JetLaw::Windway { drive, gain, amplitude, delay } => {
                let d = r * drive;
                let r2 = r * r;
                JetAt {
                    amplitude: amplitude * d,
                    gain: gain / d,
                    delay: delay / d,
                    d_amplitude: drive * amplitude,
                    d_gain: -gain / (r2 * drive),
                    d_delay: -delay / (r2 * drive),
                }
            }
            JetLaw::Scaled { amplitude, gain, delay } => {
                let r2 = r * r;
                JetAt {
                    amplitude: amplitude / r,
                    gain,
                    delay: delay / r,
                    d_amplitude: -amplitude / r2,
                    d_gain: 0.0,
                    d_delay: -delay / r2,
                }
            }
        }
    }
}

/// One mode's response at one harmonic, a ratio of quadratics in the
/// retuned frequency r: (n2·r² + n1·r + n0)/(d2·r² + d1·r + d0).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ModeResponse {
    pub n0: Complex64,
    pub n1: Complex64,
    pub n2: Complex64,
    pub d0: Complex64,
    pub d1: Complex64,
    pub d2: Complex64,
}

/// The per-harmonic terms (initState), harmonic n of the start frequency.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HarmonicTerms {
    /// nΩ, rad/s.
    pub angular: f64,
    /// sin, cos of nθ and of nθ/2 (θ = 2π f₀/fs), by rotation.
    pub sin: f64,
    pub cos: f64,
    pub sin_half: f64,
    pub cos_half: f64,
    /// The mouth filter's response at nθ.
    pub mouth: Complex64,
    pub modes: Vec<ModeResponse>,
}

/// The solver's state (the original's 0x288-byte state).
#[derive(Debug, Clone, PartialEq)]
pub struct Solver {
    pub sample_rate: f64,
    pub host_rate: f64,
    pub fundamental: f64,
    /// 1 or 2: the result's channel weights scale by r for model 2.
    pub jet_model: u32,
    pub jet: JetLaw,
    /// The jet offset y₀ and the loss coefficient β.
    pub offset: f64,
    pub loss: f64,
    /// Per mode: mouth weight, mouth channel A, B, end channel C, D
    /// (scaled by ρ·h for model 2), quality, ω = 2πF.
    pub weight: Vec<f64>,
    pub mouth_a: Vec<f64>,
    pub mouth_b: Vec<f64>,
    pub end_c: Vec<f64>,
    pub end_d: Vec<f64>,
    pub quality: Vec<f64>,
    pub omega: Vec<f64>,
    /// The mouth filter: denominator and numerator.
    pub mouth_den: Vec<f64>,
    pub mouth_num: Vec<f64>,
    /// Harmonics 0..=20.
    pub harmonics: Vec<HarmonicTerms>,
    pub output_channels: u32,
    pub output_stages: Vec<OutputStage>,
}

/// How a Newton solve ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewtonEnd {
    /// The error fell below 1e-6.
    Converged,
    /// The model's image held a NaN (the reed's: or a value beyond 1e10).
    NotANumber,
    /// Out of iterations with the last error below 5e-5.
    Close,
    /// Out of iterations, further.
    Far,
}

impl Solver {
    /// Builds the solver: the start-up and the initial state.
    pub fn new(q: &AutoTuneInput) -> Result<Self, AutoTuneError> {
        let p = q.nominal_pressure;
        let (jet, offset, loss) = match q.jet_model {
            0 => return Err(AutoTuneError::JetModel(0)),
            1 => {
                let (w, h) = (q.windway, q.cutup);
                let root = (((w + w) * h).sqrt()) * 1.2732395447351628; // 4/π
                let flow = w * q.velocity_factor;
                let law = JetLaw::Windway {
                    drive: h * p,
                    amplitude: (flow * (q.air_density * root)) / h,
                    gain: (w * ((q.spreading / w) * h).exp()) / flow,
                    delay: h / q.jet_speed,
                };
                (law, q.jet_offset / flow, q.bernoulli)
            }
            _ => {
                let law = JetLaw::Scaled {
                    amplitude: q.drive_scale * p,
                    gain: (q.jet_gain / q.drive_scale) / p,
                    delay: 1.0 / (p * q.jet_speed),
                };
                (law, q.jet_offset, q.bernoulli)
            }
        };
        let k = q.modes.frequency.len();
        if k == 0 {
            return Err(AutoTuneError::NoModes);
        }
        let m = &q.modes;
        let mut mouth_a = m.mouth_a[..k].to_vec();
        let mut mouth_b = m.mouth_b[..k].to_vec();
        let mut end_c = m.end_c[..k].to_vec();
        let mut end_d = m.end_d[..k].to_vec();
        if q.jet_model >= 2 {
            let g = q.air_density * q.cutup;
            for x in mouth_a.iter_mut().chain(&mut mouth_b).chain(&mut end_c).chain(&mut end_d) {
                *x *= g;
            }
        }
        let omega = q.mode_frequencies[..k].iter().map(|&f| f * TAU).collect();
        let (den, num) = mouth_filter_design(q.mouth_filter, q.band_limit as f32, q.sample_rate as f32);
        // Pad 0: one tap for no filter, two for the low-pass.
        let taps = if q.mouth_filter == MouthFilter::None { 1 } else { 2 };
        let mut solver = Self {
            sample_rate: q.sample_rate,
            host_rate: q.host_rate,
            fundamental: q.fundamental,
            jet_model: q.jet_model,
            jet,
            offset,
            loss,
            weight: q.mouth_weight.clone(),
            mouth_a,
            mouth_b,
            end_c,
            end_d,
            quality: m.quality[..k].to_vec(),
            omega,
            mouth_den: den[..taps].to_vec(),
            mouth_num: num[..taps].to_vec(),
            harmonics: Vec::new(),
            output_channels: q.output_channels,
            output_stages: q.output_stages.clone(),
        };
        solver.init_state(HARMONICS);
        Ok(solver)
    }

    /// The modes' count.
    fn mode_count(&self) -> usize {
        self.omega.len()
    }

    /// Initial state: the per-harmonic phasors, the mouth
    /// filter's response and each mode's response polynomials.
    fn init_state(&mut self, nh: usize) {
        let h = nh + 1;
        let f0 = self.fundamental;
        let fs = self.sample_rate;
        let period = 1.0 / fs;
        let big_omega = f0 * TAU;
        let theta = big_omega * period;
        let (s1, c1) = theta.sin_cos();
        let (s2, c2) = (theta * 0.5).sin_cos();
        let mut terms = vec![HarmonicTerms { cos: 1.0, cos_half: 1.0, ..HarmonicTerms::default() }; h];
        let (mut cs, mut sn, mut ch, mut sh) = (1.0f64, 0.0f64, 1.0f64, 0.0f64);
        for (n, t) in terms.iter_mut().enumerate().skip(1) {
            let t1 = sn * -s1;
            let t2 = s1 * cs;
            cs = cs.mul_add(c1, t1);
            sn = sn.mul_add(c1, t2);
            let t3 = sh * -s2;
            let t4 = s2 * ch;
            ch = ch.mul_add(c2, t3);
            sh = sh.mul_add(c2, t4);
            t.angular = big_omega * n as f64;
            t.cos = cs;
            t.sin = sn;
            t.cos_half = ch;
            t.sin_half = sh;
        }
        for t in &mut terms {
            let (mut dre, mut dim, mut nre, mut nim) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
            for i in 0..self.mouth_num.len() {
                let angle = period * (t.angular * i as f64);
                let (sa, ca) = angle.sin_cos();
                let dv = self.mouth_den[i];
                dre += dv * ca;
                dim -= dv * sa;
                let nv = self.mouth_num[i];
                nre += ca * nv;
                nim -= sa * nv;
            }
            t.mouth = Complex64::new(nre, nim) / Complex64::new(dre, dim);
        }
        let k = self.mode_count();
        for t in &mut terms {
            let mut dc = t.cos - 1.0;
            dc = dc + dc;
            let d0 = fs * (fs * dc);
            t.modes = (0..k)
                .map(|m| {
                    let wm = (self.omega[m] * TAU) / self.omega[0];
                    let (a, b, qm) = (self.mouth_a[m], self.mouth_b[m], self.quality[m]);
                    let sv = t.sin_half + t.sin_half;
                    let i1 = (fs * sv) * a;
                    let gq = a / (qm + qm);
                    let rt = (1.0 / ((qm * qm) * -4.0) + 1.0).sqrt();
                    let r1 = (wm * t.cos_half) * b.mul_add(rt, gq);
                    let (n0, n1, n2) = if self.jet_model == 1 {
                        (Complex64::new(0.0, i1), Complex64::new(r1, 0.0), Complex64::new(0.0, 0.0))
                    } else {
                        (Complex64::new(0.0, 0.0), Complex64::new(0.0, i1), Complex64::new(r1, 0.0))
                    };
                    let w = self.weight[m];
                    let scale = |z: Complex64| Complex64::new(z.re * w, z.im * w);
                    ModeResponse {
                        n0: scale(n0),
                        n1: scale(n1),
                        n2: scale(n2),
                        d0: Complex64::new(d0, 0.0),
                        d1: Complex64::new(0.0, (fs * (wm * t.sin)) / qm),
                        d2: Complex64::new((wm * wm) * (dc / ((qm * qm) * 16.0) + 1.0), 0.0),
                    }
                })
                .collect();
        }
        self.harmonics = terms;
    }

    /// The delay's phasors e^{−jkΩτ} for k = 0..h (by rotation).
    fn delay_phasors(&self, delay: f64, h: usize) -> (Vec<f64>, Vec<f64>) {
        let (sd, cd) = (delay * self.harmonics[1].angular).sin_cos();
        let mut dc = vec![0.0; h];
        let mut ds = vec![0.0; h];
        dc[0] = 1.0;
        let (mut cs, mut sn) = (1.0f64, 0.0f64);
        for k in 1..h {
            let t1 = sn * -sd;
            let t2 = sd * cs;
            cs = cs.mul_add(cd, t1);
            sn = sn.mul_add(cd, t2);
            dc[k] = cs;
            ds[k] = sn;
        }
        (dc, ds)
    }

    /// v(t) over one period from the harmonics x = (re 0..h, im 0..h).
    fn velocity(x: &[f64], h: usize, synthesis: &Mat<f64>) -> Vec<f64> {
        let mut v = vec![x[0]; PERIOD_SAMPLES];
        for k in 1..h {
            let (re, im) = (x[k], x[h + k]);
            for t in 0..PERIOD_SAMPLES {
                v[t] += re.mul_add(synthesis[(t, k)], synthesis[(t, h + k)] * im);
            }
        }
        v
    }

    /// The modes' summed response at harmonic k and frequency r, without
    /// the mouth filter.
    fn mode_sum(&self, k: usize, r: f64) -> Complex64 {
        let r2 = r * r;
        let mut sum = Complex64::new(0.0, 0.0);
        for t in &self.harmonics[k].modes {
            let num = Complex64::new((r2 * t.n2.re + r * t.n1.re) + t.n0.re, (r2 * t.n2.im + r * t.n1.im) + t.n0.im);
            let den = Complex64::new((r2 * t.d2.re + r * t.d1.re) + t.d0.re, (r2 * t.d2.im + r * t.d1.im) + t.d0.im);
            let q = num / den;
            sum = q + sum;
        }
        sum
    }

    /// The residual: the model's image g(x) at the
    /// retuned frequency r.
    pub fn residual(&self, r: f64, x: &[f64]) -> Vec<f64> {
        let n = x.len();
        let h = n / 2;
        let nh = h - 1;
        let jet = self.jet.at(r);
        let fs = self.sample_rate;
        let Some(dft) = harmonic_dft(nh) else { return vec![f64::NAN; n] };
        let (dc, ds) = self.delay_phasors(jet.delay, h);
        let v = Self::velocity(x, h, &dft.synthesis);
        let flow: Vec<f64> = v.iter().map(|&v| jet.amplitude * (jet.gain.mul_add(v, -self.offset)).tanh()).collect();
        let loss: Vec<f64> = v.iter().map(|&v| (v * -self.loss) * v.abs()).collect();
        let mut jr = vec![0.0; n];
        let mut lr = vec![0.0; n];
        for k in 0..h {
            for t in 0..PERIOD_SAMPLES {
                let (cc, ss) = (dft.analysis_cos[(k, t)], dft.analysis_sin[(k, t)]);
                jr[k] = flow[t].mul_add(cc, jr[k]);
                jr[h + k] = flow[t].mul_add(ss, jr[h + k]);
                lr[k] = loss[t].mul_add(cc, lr[k]);
                lr[h + k] = loss[t].mul_add(ss, lr[h + k]);
            }
        }
        // The jet's DC is dropped; the jet is delayed and differentiated,
        // the loss delayed by half a sample.
        jr[0] = 0.0;
        jr[h] = 0.0;
        for k in 1..h {
            let t = &self.harmonics[k];
            let g = fs * t.sin;
            let p = g * ds[k];
            let q = g * dc[k];
            let (re, im) = (jr[k], jr[h + k]);
            jr[k] = re.mul_add(p, -(q * im));
            jr[h + k] = im.mul_add(p, re * q);
            let (cs, sn) = (t.cos_half, t.sin_half);
            let (re, im) = (lr[k], lr[h + k]);
            lr[k] = re.mul_add(cs, sn * im);
            lr[h + k] = im.mul_add(cs, -(sn * re));
        }
        for k in 0..h {
            jr[k] += lr[k];
            jr[h + k] += lr[h + k];
        }
        let mut out = vec![0.0; n];
        for k in 0..h {
            let mut hm = if k >= 1 { self.mode_sum(k, r) } else { Complex64::new(0.0, 0.0) };
            let mf = self.harmonics[k].mouth;
            hm = Complex64::new(hm.re.mul_add(mf.re, -(mf.im * hm.im)), hm.im.mul_add(mf.re, hm.re * mf.im));
            let (re, im) = (jr[k], jr[h + k]);
            out[k] = hm.re.mul_add(re, -(im * hm.im));
            out[h + k] = hm.re.mul_add(im, hm.im * re);
        }
        out
    }

    /// The jacobian: J = ∂(x − g)/∂(x with im₁
    /// replaced by r), n × n; `e` = x − g from the residual just before.
    pub fn jacobian(&self, r: f64, x: &[f64], e: &[f64]) -> Mat<f64> {
        let n = x.len();
        let h = n / 2;
        let nh = h - 1;
        let samples = PERIOD_SAMPLES;
        let Some(dft) = harmonic_dft(nh) else { return Mat::full(n, n, f64::NAN) };
        let jet = self.jet.at(r);
        let fs = self.sample_rate;
        let (dc, ds) = self.delay_phasors(jet.delay, h);
        // The analysis rows, cosines over sines.
        let mut analysis = Mat::zeros(n, samples);
        for k in 0..h {
            for t in 0..samples {
                analysis[(k, t)] = dft.analysis_cos[(k, t)];
                analysis[(h + k, t)] = dft.analysis_sin[(k, t)];
            }
        }
        let v = Self::velocity(x, h, &dft.synthesis);
        let mut flow = vec![0.0; samples];
        let mut d_flow_dr = vec![0.0; samples];
        let mut loss = vec![0.0; samples];
        let mut d_flow_dv = vec![0.0; samples];
        let mut d_loss_dv = vec![0.0; samples];
        let ba = jet.gain * jet.amplitude;
        let dba = jet.d_gain * jet.amplitude;
        let m2 = self.loss * -2.0;
        for t in 0..samples {
            let u = jet.gain.mul_add(v[t], -self.offset);
            let ch = u.cosh();
            let s = 1.0 / (ch * ch);
            let th = u.tanh();
            d_flow_dv[t] = ba * s;
            flow[t] = jet.amplitude * th;
            d_flow_dr[t] = jet.d_amplitude.mul_add(th, s * (dba * v[t]));
            let av = v[t].abs();
            d_loss_dv[t] = m2 * av;
            loss[t] = v[t] * (av * -self.loss);
        }
        // Per harmonic the real 2×2 form [[re, −im], [im, re]] of the jet's
        // delay-derivative factor, its r-derivative, the loss's half-sample
        // delay, and the modes' response with its r-derivative.
        let mut rj = Mat::<f64>::zeros(n, n);
        let mut d_rj = Mat::<f64>::zeros(n, n);
        let mut lr = Mat::<f64>::zeros(n, n);
        let mut hm = Mat::<f64>::zeros(n, n);
        let mut d_hm = Mat::<f64>::zeros(n, n);
        let block = |m: &mut Mat<f64>, k: usize, a: f64, b: f64, cc: f64, d: f64| {
            m[(k, k)] = a;
            m[(k, h + k)] = b;
            m[(h + k, k)] = cc;
            m[(h + k, h + k)] = d;
        };
        for k in 0..h {
            let t = &self.harmonics[k];
            let g = fs * t.sin;
            let p = g * ds[k];
            let q = g * dc[k];
            block(&mut rj, k, p, -q, q, p);
            let w = jet.d_delay * t.angular;
            block(&mut d_rj, k, q * w, p * w, -(w * p), q * w);
            block(&mut lr, k, t.cos_half, t.sin_half, -t.sin_half, t.cos_half);
        }
        let r2 = r * r;
        let r2x = r + r;
        for k in 0..h {
            let mut sum = Complex64::new(0.0, 0.0);
            let mut d_sum = Complex64::new(0.0, 0.0);
            for m in &self.harmonics[k].modes {
                let den =
                    Complex64::new((m.d2.re * r2 + m.d1.re * r) + m.d0.re, (m.d2.im * r2 + m.d1.im * r) + m.d0.im);
                let num =
                    Complex64::new((m.n2.re * r2 + m.n1.re * r) + m.n0.re, (m.n2.im * r2 + m.n1.im * r) + m.n0.im);
                let q = num / den;
                let q2 = Complex64::new(r2x * m.n2.re + m.n1.re, r2x * m.n2.im + m.n1.im) / den;
                let d_den = Complex64::new(m.d2.re * r2x + m.d1.re, m.d2.im * r2x + m.d1.im);
                let pd = num * d_den;
                let den2 = den * den;
                sum += q;
                let q3 = pd / den2;
                d_sum = Complex64::new(d_sum.re + (q2.re - q3.re), d_sum.im + (q2.im - q3.im));
            }
            let mf = self.harmonics[k].mouth;
            let z = sum * mf;
            let dz = d_sum * mf;
            block(&mut hm, k, z.re, -z.im, z.im, z.re);
            block(&mut d_hm, k, dz.re, -dz.im, dz.im, dz.re);
        }
        let rj_a = &rj * &analysis;
        let lr_a = &lr * &analysis;
        let d_rj_a = &d_rj * &analysis;
        // ∂g/∂r = ∂Hm·((Rj·A)·jet + (Lr·A)·loss) + Hm·((∂Rj·A)·jet + (Rj·A)·∂jet).
        let mut dg_dr = Col::<f64>::zeros(n);
        let mut s1 = Col::<f64>::zeros(n);
        s1 += &rj_a * ColRef::from_slice(&flow);
        s1 += &lr_a * ColRef::from_slice(&loss);
        dg_dr += &d_hm * &s1;
        let mut s2 = Col::<f64>::zeros(n);
        s2 += &d_rj_a * ColRef::from_slice(&flow);
        s2 += &rj_a * ColRef::from_slice(&d_flow_dr);
        dg_dr += &hm * &s2;
        // P = (Hm·S)·syn, S(i, t) = (Rj·A)(i, t)·∂jet/∂v(t) + (Lr·A)(i, t)·∂loss/∂v(t).
        let mut s = Mat::<f64>::zeros(n, samples);
        for t in 0..samples {
            for i in 0..n {
                s[(i, t)] = rj_a[(i, t)] * d_flow_dv[t] + lr_a[(i, t)] * d_loss_dv[t];
            }
        }
        let p = &(&hm * &s) * &dft.synthesis;
        let mut jac = Mat::<f64>::zeros(n, n);
        for j in 0..n {
            for i in 0..n {
                jac[(i, j)] = (if i == j { 1.0 } else { 0.0 }) - p[(i, j)];
            }
        }
        for i in 0..n {
            jac[(i, 1)] -= e[i] / x[1];
            jac[(i, h + 1)] = -dg_dr[i];
        }
        jac
    }

    /// Σ ((x − g)/x₁)² in index order.
    fn error(x: &[f64], g: &[f64]) -> f64 {
        let x1 = x[1];
        let mut s = 0.0;
        for (xi, gi) in x.iter().zip(g) {
            let d = (xi - gi) / x1;
            s += d * d;
        }
        s
    }

    /// Newton iteration: up to `iterations` steps on x and
    /// r, each a Newton direction and a 30-step line search.
    pub fn newton(&self, iterations: usize, x: &mut [f64], r: &mut f64) -> Result<NewtonEnd, AutoTuneError> {
        if iterations == 0 {
            return Ok(NewtonEnd::Converged);
        }
        let n = x.len();
        let h = n / 2;
        let fi = h + 1;
        let mut last_error = 0.0;
        for _ in 0..iterations {
            let g = self.residual(*r, x);
            let mut e = vec![0.0; n];
            let mut error = 0.0;
            for i in 0..n {
                if g[i].is_nan() {
                    return Ok(NewtonEnd::NotANumber);
                }
                let d = x[i] - g[i];
                e[i] = d;
                let d = d / x[1];
                error += d * d;
            }
            last_error = error;
            if error < 1e-6 {
                return Ok(NewtonEnd::Converged);
            }
            let jac = self.jacobian(*r, x, &e);
            let step: Vec<f64> = solve_linear(&jac, &e).iter().map(|v| -v).collect();
            let rr = *r;
            let dr = step[fi];
            let d1 = step[1];
            let mut lambda = SEARCH_MAX;
            if dr > 0.0 {
                let bound = (rr + rr) / dr;
                lambda = if lambda < bound { lambda } else { bound };
            } else if dr < 0.0 {
                let bound = -rr / (dr + dr);
                lambda = if lambda < bound { lambda } else { bound };
            }
            if d1 < 0.0 {
                let bound = (x[1] / d1) * -0.99;
                lambda = if bound < lambda { bound } else { lambda };
            }
            if !(lambda > 0.0) {
                return Err(AutoTuneError::StepBound);
            }
            let lambda_min = if lambda > SEARCH_MIN { SEARCH_MIN } else { lambda * 0.01 };
            let steps = SEARCH_STEPS;
            let (spacing, mut t) = if SEARCH_GEOMETRIC {
                let spacing = ((lambda / lambda_min).ln() / (steps - 1) as f64).exp();
                (spacing, lambda_min / spacing)
            } else {
                let spacing = (lambda - lambda_min) / (steps as f64 - 1.0);
                (spacing, lambda_min - spacing)
            };
            let mut best = 1e10;
            let mut best_index = 0u32;
            let mut trial = vec![0.0; n];
            for i in 0..steps {
                t = if SEARCH_GEOMETRIC { spacing * t } else { spacing + t };
                let rt = t.mul_add(dr, rr);
                if rt.is_nan() || t.is_nan() {
                    return Err(AutoTuneError::NotANumber);
                }
                for k in 0..n {
                    if x[k].is_nan() || step[k].is_nan() {
                        return Err(AutoTuneError::NotANumber);
                    }
                    trial[k] = t.mul_add(step[k], x[k]);
                }
                trial[fi] = 0.0;
                let gt = self.residual(rt, &trial);
                let s = Self::error(&trial, &gt);
                if s < best {
                    best = s;
                    best_index = i;
                }
            }
            let (index, span) = (best_index as f64, steps as f64 - 1.0);
            let taken = if SEARCH_GEOMETRIC {
                (lambda_min.ln() + ((lambda / lambda_min).ln() * index) / span).exp()
            } else {
                lambda_min + ((lambda - lambda_min) * index) / span
            };
            *r = taken.mul_add(dr, rr);
            if r.is_nan() || taken.is_nan() {
                return Err(AutoTuneError::NotANumber);
            }
            for k in 0..n {
                if x[k].is_nan() || step[k].is_nan() {
                    return Err(AutoTuneError::NotANumber);
                }
                x[k] = taken.mul_add(step[k], x[k]);
            }
            x[fi] = 0.0;
            if x.iter().any(|v| v.is_nan()) {
                return Err(AutoTuneError::NotANumber);
            }
        }
        Ok(if 5e-05 <= last_error { NewtonEnd::Far } else { NewtonEnd::Close })
    }

    /// The output filter's response at angle θ (rad/sample at the host
    /// rate): channel 0's stages multiplied up, in double from the float
    /// coefficients.
    fn output_response(&self, theta: f64) -> Complex64 {
        let (sn1, cs1) = theta.sin_cos();
        let (sn2, cs2) = (theta + theta).sin_cos();
        let mut num = Complex64::new(1.0, 0.0);
        let mut den = Complex64::new(1.0, 0.0);
        let at = |c0: f32, c1: f32, c2: f32| {
            let (c0, c1, c2) = (c0 as f64, c1 as f64, c2 as f64);
            Complex64::new((cs1 * c1 + c0) + cs2 * c2, -(sn1 * c1) - sn2 * c2)
        };
        if self.output_channels > 0 {
            for s in &self.output_stages {
                let [b1n, b2n, minus_a1, minus_a2] = s.coefficients;
                let g = s.gain;
                num *= at(g, g * b1n, b2n * g);
                den *= at(1.0, -minus_a1, -minus_a2);
            }
        }
        num / den
    }

    /// Writes the result: the levels, the radiated
    /// spectra, the amplitudes and phases and the reference amplitude.
    pub fn write_result(&self, r: f64, x: &[f64], result: &mut AutoTuneResult) -> Result<(), AutoTuneError> {
        let n = x.len();
        let h = n / 2;
        let nh = h - 1;
        let fs = self.sample_rate;
        if self.output_channels > 2 {
            return Err(AutoTuneError::OutputChannels);
        }
        let dft = harmonic_dft(nh).ok_or(AutoTuneError::NotANumber)?;
        let samples = PERIOD_SAMPLES;
        let (mut pv, mut pdv, mut pw1, mut pw2) =
            (vec![0.0; samples], vec![0.0; samples], vec![0.0; samples], vec![0.0; samples]);
        let ih = 1.0 / self.host_rate;
        let s = if self.jet_model > 1 { r } else { 1.0 };
        result.mouth_radiation = vec![Complex64::default(); h];
        result.end_radiation = vec![Complex64::default(); h];
        for k in 0..h {
            let t = &self.harmonics[k];
            let (mut s1, mut s2, mut s3) =
                (Complex64::new(0.0, 0.0), Complex64::new(0.0, 0.0), Complex64::new(0.0, 0.0));
            for m in 0..self.mode_count() {
                let a_s = self.mouth_a[m] * s;
                let (cc, b, d, w, qm) =
                    (self.end_c[m], self.mouth_b[m], self.end_d[m], self.weight[m], self.quality[m]);
                let s_b = s * b;
                let wm = r * ((self.omega[m] / self.omega[0]) * TAU);
                let c2 = t.cos.mul_add(2.0, -2.0);
                let q4 = qm * 4.0;
                let tt = fs.mul_add(fs, (wm * wm) / (q4 * q4));
                let dre = wm.mul_add(wm, c2 * tt);
                let dim = (fs * (wm * t.sin)) / qm;
                let s_bw = s_b * w;
                let aw = a_s * w;
                let q2 = qm + qm;
                let g12 = (wm * t.cos_half) / q2;
                let rt = (1.0 - 1.0 / (q2 * q2)).sqrt();
                let g13 = (rt * wm) * t.cos_half;
                let g14 = fs * (t.sin_half + t.sin_half);
                let inv = Complex64::new(1.0, 0.0) / Complex64::new(dre, dim);
                let x1 = Complex64::new(aw.mul_add(g12, s_bw * g13), aw * g14) * inv;
                let x2 = Complex64::new(a_s.mul_add(g12, s_b * g13), a_s * g14) * inv;
                let (s_c, s_d) = (s * cc, s * d);
                let x3 = Complex64::new(s_c.mul_add(g12, s_d * g13), s_c * g14) * inv;
                s1 += x1;
                s2 += x2;
                s3 += x3;
            }
            let q1 = s2 / s1 / t.mouth;
            let q2 = s3 / s1 / t.mouth;
            let hb = self.output_response(ih * t.angular);
            let g1 = q1 * hb;
            let g2 = q2 * hb;
            let xk = Complex64::new(x[k], x[h + k]);
            let jw = Complex64::new(0.0, fs * t.sin);
            let y = xk * jw;
            let w1 = g1 * xk * jw;
            let w2 = g2 * xk * jw;
            result.mouth_radiation[k] = w1;
            result.end_radiation[k] = w2;
            for i in 0..samples {
                let (ck, sk) = (dft.synthesis[(i, k)], dft.synthesis[(i, h + k)]);
                pv[i] += xk.re.mul_add(ck, xk.im * sk);
                pdv[i] += y.re.mul_add(ck, y.im * sk);
                pw1[i] += w1.re.mul_add(ck, w1.im * sk);
                pw2[i] += w2.re.mul_add(ck, w2.im * sk);
            }
        }
        let peak = |v: &[f64]| v.iter().fold(0.0f64, |m, &x| if x.abs() > m { x.abs() } else { m });
        result.levels = [peak(&pv), peak(&pdv), peak(&pw1), peak(&pw2)];
        result.amplitudes = vec![0.0; nh];
        result.phases = vec![0.0; nh];
        if h >= 2 {
            let a1 = (x[1] * x[1] + x[h + 1] * x[h + 1]).sqrt();
            result.amplitudes[0] = a1;
            result.phases[0] = (x[h + 1] / x[1]).atan();
            result.reference_amplitude = (a1 + a1) / ((self.mouth_a[0] * s) * self.weight[0]);
            for k in 2..h {
                result.amplitudes[k - 1] = (x[k] * x[k] + x[h + k] * x[h + k]).sqrt();
                result.phases[k - 1] = (x[h + k] / x[k]).atan();
            }
        }
        Ok(())
    }
}

/// The model-2 start detune: −25 cents per 3 pressure units above 10
/// (Curve::line (10, 0)–(13, −25), held at its ends).
fn start_detune_cents(pressure: f32) -> f32 {
    let line = Curve { knots: vec![10.0, 13.0], values: vec![0.0, -25.0] };
    curve::eval(&line, pressure, Boundary::Clamp, Interpolation::Linear).unwrap_or(0.0)
}

/// Solves the steady state (AutoTune::run, cold start).
pub fn run(input: &AutoTuneInput) -> Result<AutoTuneResult, AutoTuneError> {
    let solver = Solver::new(input)?;
    let f = &input.mode_frequencies;
    let (a1, r0) = if input.jet_model == 1 {
        ((((input.nominal_pressure * 0.1) * f[0]) * input.cutup) * 0.5, input.fundamental)
    } else {
        let cents = start_detune_cents(input.nominal_pressure as f32);
        (0.03, (cents as f64 / 1200.0).exp2() * input.fundamental)
    };
    // The cold start: harmonic k at a1·0.1^(k−1), phase 0.
    let stride = HARMONICS + 1;
    let mut cold = vec![0.0; 2 * stride];
    let mut a = a1;
    for k in 1..=HARMONICS {
        if k > 1 {
            a *= 0.1;
        }
        cold[k] = a;
    }
    // Continuation: the first harmonic count that converges from the cold
    // start seeds the final solve.
    let mut start = cold.clone();
    let mut r = r0;
    let mut found = false;
    for nh in 1..HARMONICS {
        let h = nh + 1;
        let mut x = vec![0.0; 2 * h];
        x[..h].copy_from_slice(&start[..h]);
        x[h..].copy_from_slice(&start[stride..stride + h]);
        let mut rt = r0;
        if solver.newton(NEWTON_ITERATIONS, &mut x, &mut rt)? == NewtonEnd::Converged {
            start[..h].copy_from_slice(&x[..h]);
            start[stride..stride + h].copy_from_slice(&x[h..]);
            r = rt;
            found = true;
            break;
        }
    }
    let mut x = if found { start } else { cold };
    if !found {
        r = r0;
    }
    let end = solver.newton(NEWTON_ITERATIONS, &mut x, &mut r)?;
    let ratio = r / f[0];
    let mut result = AutoTuneResult {
        mode_frequencies: f[..solver.mode_count()].iter().map(|&fk| ratio * fk).collect(),
        ..AutoTuneResult::default()
    };
    let jet_frequency = result.mode_frequencies[0];
    result.jet_frequency = jet_frequency;
    // Written at Newton's r, which can differ from the jet frequency in
    // the last bit.
    solver.write_result(r, &x, &mut result)?;
    result.ok = end == NewtonEnd::Converged && jet_frequency < 15000.0 && 10.0 < jet_frequency;
    Ok(result)
}
