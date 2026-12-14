//! The bore's modes at the sample rate: each mode's pole z = e^{sT}, the
//! integrals of its response over a sample (I₁, I₂), and the per-mode
//! coefficients that couple the flow into the mode and the mode's state
//! into the pressure at the reed and the radiated pressure
//! (`ModeledPipeReed::discretizeModes`). Models 2 and 3 with the bore
//! solvers 0 and 1 are ported: 39 of the 42 reeds.
//!
//! The complex arithmetic, `exp` and `sqrt` are num-complex's.

use super::bore::BoreModes;
use crate::reed::TongueModel;
use dsp::numeric::complex::Complex64;

/// Why the discretisation is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DiscretizeError {
    /// Tongue model 1 (no factory stop uses it).
    #[error("the discretisation of the first tongue model is not ported; no factory stop uses it")]
    FirstModel,
}

/// The per-mode coefficients at the sample rate.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DiscreteModes {
    /// The pole of each mode, z = e^{(−σ + iω)/fs}: real and imaginary
    /// parts.
    pub pole_re: Vec<f64>,
    pub pole_im: Vec<f64>,
    /// The sample integral of the mode's response, I₁: real and imaginary
    /// parts.
    pub integral_re: Vec<f64>,
    pub integral_im: Vec<f64>,
    /// The drive of the mode's state by the flow: real and imaginary.
    pub drive_re: Vec<f64>,
    pub drive_im: Vec<f64>,
    /// The radiated pressure's coefficients: real and imaginary.
    pub radiation_re: Vec<f64>,
    pub radiation_im: Vec<f64>,
    /// The sums over the modes that feed the flow straight through: into
    /// the pressure at the reed and into the radiated pressure.
    pub feed_through_reed: f64,
    pub feed_through_radiated: f64,
}

/// The inputs: the modes and the bore's first radius, with the air's
/// density and speed of sound and the internal rate.
#[derive(Debug, Clone, Copy)]
pub struct DiscretizeInput<'a> {
    pub model: TongueModel,
    pub sample_rate: f64,
    pub first_radius: f64,
    pub density: f64,
    pub sound_speed: f64,
    pub modes: &'a BoreModes,
}

/// The modes at the sample rate.
pub fn discretize(input: &DiscretizeInput) -> Result<DiscreteModes, DiscretizeError> {
    if input.model == TongueModel::First {
        return Err(DiscretizeError::FirstModel);
    }
    let m = input.modes;
    let n = m.omega.len();
    let fs = input.sample_rate;
    let t = 1.0 / fs;
    let g = (input.first_radius * (input.first_radius * std::f64::consts::PI)) / (input.density * input.sound_speed);
    let mut out = DiscreteModes {
        pole_re: vec![0.0; n],
        pole_im: vec![0.0; n],
        integral_re: vec![0.0; n],
        integral_im: vec![0.0; n],
        drive_re: vec![0.0; n],
        drive_im: vec![0.0; n],
        radiation_re: vec![0.0; n],
        radiation_im: vec![0.0; n],
        feed_through_reed: 0.0,
        feed_through_radiated: 0.0,
    };
    for k in 0..n {
        let c1 = m.weight_inlet[k];
        let c2 = m.weight_next[k];
        let sg = m.sigma[k];
        let w = m.omega[k];
        let s = Complex64::new(-sg, w);
        let f: f64 = if w == 0.0 { 1.0 } else { 2.0 };
        let (mut z, mut i1, mut i2) = (Complex64::new(1.0, 0.0), Complex64::new(t, 0.0), Complex64::new(t, 0.0));
        if w != 0.0 {
            z = (s * t).exp();
            i1 = Complex64::new(z.re - 1.0, z.im) / s;
            i2 = Complex64::new(i1.re * fs - 1.0, i1.im * fs) / s;
        }
        out.pole_re[k] = z.re;
        out.pole_im[k] = z.im;
        out.integral_re[k] = i1.re;
        out.integral_im[k] = i1.im;
        let gc1 = c1 * g;
        out.feed_through_reed = f.mul_add((gc1 * i2).re, out.feed_through_reed);
        let b: Complex64 = gc1 * i1;
        let sq = z.sqrt();
        let gc2 = c2 * g;
        let v = gc2 * sq;
        out.feed_through_radiated = f.mul_add(v.re, out.feed_through_radiated);
        let u = v * s;
        out.drive_im[k] = -(f * (b.im * fs));
        out.drive_re[k] = f * (b.re * fs);
        out.radiation_im[k] = -(f * u.im);
        out.radiation_re[k] = f * u.re;
    }
    Ok(out)
}
