//! The air column's modes (the trial's `FlueModes`): the input admittance
//! of a lossy cylinder seen from the mouth, its resonances found by
//! bracketing and bisection, each pole's frequency, quality and residues
//! by one Newton step from the resonance, the length retuned until mode 0
//! sits on f₀, the high modes' amplitudes extrapolated along a line in
//! log amplitude, and every mode pre-warped for the semi-implicit
//! oscillator the voice runs.
//!
//! A line-for-line port of `research/organ/solver-refs/flue_modes_ref.c`,
//! which matches the original bit for bit.

use dsp::math::sin_alone;
use dsp::numeric::complex::Complex64;
use std::f64::consts::PI;

const TWO_PI: f64 = std::f64::consts::TAU;

/// The air column's end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Open: radiates through an unflanged thick-walled end; harmonic modes.
    Open,
    /// Stopped: a pure quarter-wave phase; odd modes.
    Stopped,
}

/// What the mode solver needs (the original's parameter block).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModeParams {
    /// Speed of sound c, m/s; air density ρ, kg/m³; dynamic viscosity μ, Pa·s.
    pub sound_speed: f64,
    pub air_density: f64,
    pub viscosity: f64,
    /// The pipe's frequency f₀, Hz.
    pub fundamental: f64,
    pub end: End,
    /// Bore radius r, cut-up h and mouth width w, m.
    pub radius: f64,
    pub cutup: f64,
    pub mouth_width: f64,
    /// Bore area S = πr², m².
    pub bore_area: f64,
    /// The untuned length, m.
    pub length: f64,
    /// Wall thickness, m (0.001).
    pub wall: f64,
    /// Modes asked for: 20 open, 10 stopped.
    pub count: u32,
    /// Modes above this frequency are dropped, Hz.
    pub band_limit: f64,
    /// The internal sample rate the modes are pre-warped for.
    pub sample_rate: f64,
    /// The open-end shapes are normalised by the bore area (else, like the
    /// mouth's, by the mouth area).
    pub end_output_by_bore_area: bool,
}

/// The modes, after the band limit: per mode its pre-warped frequency (Hz)
/// and quality, the mouth channel's weights A, B, the open end's C, D, and
/// the start state's weight E.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Modes {
    pub frequency: Vec<f64>,
    pub quality: Vec<f64>,
    pub mouth_a: Vec<f64>,
    pub mouth_b: Vec<f64>,
    pub end_c: Vec<f64>,
    pub end_d: Vec<f64>,
    pub start_weight: Vec<f64>,
    /// The tuned length, m.
    pub length: f64,
}

/// The admittance Y = cosh(ΓL + ζe)·cosh(ζm) / (Z0·sinh(ΓL + ζm + ζe)) at
/// each frequency.
fn admittance(p: &ModeParams, length: f64, frequency: f64) -> Complex64 {
    let (r, h, w, t) = (p.radius, p.cutup, p.mouth_width, p.wall);
    let q = r / (r + t);
    let q5 = q.powf(5.0);
    let (sc, rho, s) = (p.sound_speed, p.air_density, p.bore_area);
    let z0 = (rho * sc) / s;
    let hw = h * w;
    let am = (hw / PI).sqrt();
    let om = frequency * TWO_PI;
    let rv = r * ((om * rho) / p.viscosity).sqrt();
    let k0 = om / sc;
    let a = 1.044 / rv;
    let b = 1.08 / (rv * rv);
    let g = Complex64::new((a + b) * k0, (a + 1.0) * k0);
    let zm = (rho * sc) / hw;
    let x = (am * om) / sc;
    let rr = (x * x) * (zm * 0.5);
    let xx = (am * ((om * zm) * 0.82)) / sc;
    let u = Complex64::new(rr, xx) * (-Complex64::i());
    let zeta_m = Complex64::new(u.re / z0, u.im / z0).atan();
    let zeta_e = match p.end {
        End::Open => {
            let delta = ((r * 0.057) / (r + t)).mul_add(1.0 - q5, q.mul_add(-0.21400000000000008, 0.811));
            let y = (om * p.radius) / p.sound_speed;
            let re = (z0 * 0.25) * (y * y);
            let im = (p.radius * (delta * (z0 * om))) / p.sound_speed;
            let v = Complex64::new(re, im) * (-Complex64::i());
            Complex64::new(v.re / z0, v.im / z0).atan()
        }
        End::Stopped => Complex64::new(std::f64::consts::FRAC_PI_2, 0.0),
    };
    let je = zeta_e * Complex64::i();
    let jm = zeta_m * Complex64::i();
    let w1 = Complex64::new(length * g.re + je.re, length * g.im + je.im);
    let ch = w1.cosh();
    let cm = jm.cosh();
    let inv = 1.0 / z0;
    let numerator = ch * inv * cm;
    let w3 = Complex64::new((length * g.re + jm.re) + je.re, (length * g.im + jm.im) + je.im);
    numerator / w3.sinh()
}

fn magnitude(p: &ModeParams, length: f64, frequency: f64) -> f64 {
    let y = admittance(p, length, frequency);
    y.re.hypot(y.im)
}

/// The resonances: each bracketed from the last (×(k+1)/k open,
/// ×(2k+1)/(2k−1) stopped), the bracket walked until the slope of |Y|
/// changes sign, then bisected to a width of `tolerance`·f₀. None when a
/// bracket is lost.
fn find_resonances(tolerance: f64, p: &ModeParams, length: f64, count: usize) -> Option<Vec<f64>> {
    let f0 = p.fundamental;
    let h0 = tolerance * f0;
    let mut found = vec![0.0f64; count];
    let slope = |at: f64, e: f64| magnitude(p, length, e + at) - magnitude(p, length, at);
    for k in 0..count {
        let mut hk = h0;
        let (mut lo, mut hi);
        if k == 0 {
            lo = f0 * 0.75;
            hi = f0 * 1.25;
        } else {
            let d = k as f64;
            let ratio = match p.end {
                End::Open => (d + 1.0) / d,
                End::Stopped => d.mul_add(2.0, 1.0) / (d - 1.0).mul_add(2.0, 1.0),
            };
            lo = ratio * found[k - 1];
            hk = h0 * ratio;
            hi = (lo - found[k - 1]).mul_add(0.5, lo);
        }
        let e = hk * 0.5;
        let mut s_lo = slope(lo, e);
        let mut s_hi = slope(hi, e);
        if s_lo < 0.0 {
            let ratio0 = hi / lo;
            loop {
                lo *= 1.001;
                s_lo = slope(lo, e);
                if !(s_lo < 0.0) {
                    break;
                }
            }
            if !(lo < hi) {
                hi = lo * 1.02;
                s_hi = slope(hi, e);
            }
            if hi / lo < ratio0 {
                hi = ratio0 * lo;
            }
        }
        if s_hi > 0.0 {
            let mut narrowing = true;
            let mut x = hi;
            loop {
                if narrowing {
                    x *= 0.999;
                    s_hi = slope(x, e);
                    if (x - lo).abs() / lo < 0.01 {
                        narrowing = false;
                        x = hi;
                    }
                } else {
                    x *= 1.01;
                    s_hi = slope(x, e);
                }
                if !(s_hi > 0.0) {
                    break;
                }
            }
            hi = x;
        }
        while hi - lo > hk {
            let m = (hi + lo) * 0.5;
            let s_m = slope(m, e);
            let (n_hi_s, n_lo_s, n_hi, n_lo) = if s_lo * s_m < 0.0 { (s_m, s_lo, m, lo) } else { (s_hi, s_m, hi, m) };
            if s_m != 0.0 {
                s_hi = n_hi_s;
                s_lo = n_lo_s;
                hi = n_hi;
                lo = n_lo;
            } else {
                lo -= e;
            }
            if !(s_lo > 0.0) || !(s_hi < 0.0) {
                return None;
            }
        }
        found[k] = lo;
    }
    Some(found)
}

/// The first `count` modes at `length`, into `m`'s vectors (which hold at
/// least `count` entries). False when a resonance is lost or a quality is
/// not positive; the modes before it stay written.
fn solve(m: &mut Modes, p: &ModeParams, length: f64, count: usize) -> bool {
    let (r, t) = (p.radius, p.wall);
    let rt = r + t;
    let q = r / rt;
    let q5 = q.powf(5.0);
    let Some(resonances) = find_resonances(1e-4, p, length, count) else { return false };
    let hw = p.cutup * p.mouth_width;
    let am = (hw / PI).sqrt();
    let delta = ((r * 0.057) / rt).mul_add(1.0 - q5, q.mul_add(-0.21400000000000008, 0.811));
    let inv_z0 = 1.0 / ((p.air_density * p.sound_speed) / p.bore_area);
    let beta = (p.viscosity * 1.08) / (p.radius * (p.radius * (p.sound_speed * p.air_density)));
    let alpha = (((1.044 / p.sound_speed) / p.radius) * ((p.viscosity + p.viscosity) / p.air_density).sqrt())
        * std::f64::consts::FRAC_1_SQRT_2;
    let sc = p.sound_speed;
    for k in 0..count {
        let om = resonances[k] * TWO_PI;
        let (ze, dze) = match p.end {
            End::Stopped => (Complex64::new(0.0, std::f64::consts::FRAC_PI_2), Complex64::new(0.0, 0.0)),
            End::Open => {
                let y = (om * p.radius) / sc;
                let a = (y * y) * 0.25;
                let b = ((delta * om) * p.radius) / sc;
                let ze = Complex64::new(a, b).atanh();
                let z2 = Complex64::new(a, b) * Complex64::new(a, b);
                let rc = p.radius / sc;
                let da = (om * 0.5) * (rc * rc);
                let db = (delta * p.radius) / sc;
                (ze, Complex64::new(da, db) / Complex64::new(1.0 - z2.re, -z2.im))
            }
        };
        let so_sm = p.bore_area / hw;
        let ym = (am * om) / sc;
        let ma = (so_sm * 0.5) * (ym * ym);
        let mb = (am * ((om * so_sm) * 0.82)) / sc;
        let zm = Complex64::new(ma, mb).atanh();
        let m2 = Complex64::new(ma, mb) * Complex64::new(ma, mb);
        let ac = am / sc;
        let dma = (ac * ac) * (om * ((so_sm + so_sm) * 0.5));
        let dmb = (am * (so_sm * 0.82)) / sc;
        let dzm = Complex64::new(dma, dmb) / Complex64::new(1.0 - m2.re, -m2.im);
        // pow(ω, 0.5) as compiled: ∞ for −∞, else |√ω|.
        let sq = if om == f64::NEG_INFINITY { f64::INFINITY } else { om.sqrt().abs() };
        let g_re = alpha.mul_add(sq, beta);
        let g_im = alpha.mul_add(sq, om / sc);
        let pw = om.powf(-0.5);
        let w1 = Complex64::new(length * g_re + ze.re, ze.im + length * g_im);
        let (chw1, shw1) = (w1.cosh(), w1.sinh());
        let w3 = w1 + zm;
        let (chw3, shw3) = (w3.cosh(), w3.sinh());
        let (chm, shm) = (zm.cosh(), zm.sinh());
        let n = chw1 * chm;
        let g = (alpha * pw) * 0.5;
        let dw1 = Complex64::new(length * g + dze.re, dze.im + length * (g + 1.0 / sc));
        let y0 = n / shw3;
        let t1 = chm * (dw1 * shw1) / shw3;
        let t2 = shm * (dzm * chw1) / shw3;
        let dw3 = dw1 + dzm;
        let t3n = chw3 * (chm * (dw3 * chw1));
        let sh2 = shw3 * shw3;
        let y = y0 * inv_z0;
        let sum1 = t1 + t2;
        let t3 = t3n / sh2;
        let yp = Complex64::new(inv_z0 * (sum1.re - t3.re), inv_z0 * (sum1.im - t3.im));
        let yy = y / yp;
        // −Y².
        let neg = -(y * y);
        let residue = neg / yp;
        let pre = om + yy.re;
        let pim = yy.im;
        let mag = pre.hypot(pim);
        let w0 = (mag * mag - pim * pim).sqrt();
        let quality = w0 / (pim + pim);
        if quality <= 0.0 {
            return false;
        }
        let x1 = pim * residue.re - pre * residue.im;
        let x2 = pre * residue.im - pim * residue.re;
        let yq = Complex64::new((y.re * w0) / quality, (y.im * w0) / quality);
        let cv = (yq * ze.cosh() / chw1).re;
        let ev = ((p.air_density * sc) / hw) * (yq * w1.tanh()).re;
        let av = residue.im * -2.0;
        m.frequency[k] = (w0 * 0.5) / PI;
        m.quality[k] = quality;
        m.mouth_a[k] = av;
        m.mouth_b[k] = av / (quality + quality) + (x1 + x2) / w0;
        m.end_c[k] = cv;
        m.end_d[k] = 0.0;
        m.start_weight[k] = ev;
    }
    true
}

/// The pipe's modes, or None when the solver fails (the pipe is then
/// invalid).
pub fn build(p: &ModeParams) -> Option<Modes> {
    let n = p.count as usize;
    let zeros = vec![0.0f64; n];
    let mut m = Modes {
        frequency: zeros.clone(),
        quality: zeros.clone(),
        mouth_a: zeros.clone(),
        mouth_b: zeros.clone(),
        end_c: zeros.clone(),
        end_d: zeros.clone(),
        start_weight: zeros,
        length: p.length,
    };
    // Retune the length on mode 0.
    let tolerance = p.fundamental * 1e-4;
    if (tolerance + 1.0).abs() > tolerance {
        loop {
            let length = m.length;
            let ok = solve(&mut m, p, length, 1);
            let f = m.frequency[0];
            m.length = (f * m.length) / p.fundamental;
            if !(ok && (f - p.fundamental).abs() > tolerance) {
                break;
            }
        }
    }
    let length = m.length;
    if !solve(&mut m, p, length, n) {
        return None;
    }
    // Extrapolate the high modes' amplitudes along the low modes' line.
    if m.frequency[3] < p.band_limit {
        let (f, q, a) = (&m.frequency, &m.quality, &m.mouth_a);
        let mut cut_minus_one = n - 2;
        if n >= 5 {
            let mut previous = a[3] / ((f[3] * TWO_PI) * q[3]);
            let mut k = 4;
            while k < n {
                let rounded = previous as f32;
                let qk = a[k] / ((f[k] * TWO_PI) * q[k]);
                if qk > rounded as f64 || a[k] >= a[k - 1] {
                    break;
                }
                previous = qk;
                k += 1;
            }
            if k < n {
                cut_minus_one = k - 1;
            }
        }
        let cut = cut_minus_one + 1;
        let x = f[..cut].to_vec();
        let log_a: Vec<f64> = a[..cut].iter().map(|v| v.ln()).collect();
        let slope = least_squares_slope(&x, &log_a);
        if slope >= 0.0 {
            return None;
        }
        // fcvtzu(round_half_away(f(cut)·0.5) − 1).
        let first = ((cut as f32 * 0.5).round() - 1.0) as u32 as usize;
        if first < n {
            let (fm, lm) = (m.frequency[first - 1], log_a[first - 1]);
            for k in first..n {
                let s = slope.mul_add(m.frequency[k] - fm, lm).exp() / m.mouth_a[k];
                m.mouth_a[k] *= s;
                m.mouth_b[k] *= s;
                m.end_c[k] *= s;
                m.end_d[k] *= s;
                m.start_weight[k] *= s;
            }
        }
    }
    // Drop the modes above the band limit.
    let mut count = n;
    for k in 1..n {
        if m.frequency[k] > p.band_limit {
            count = k;
            break;
        }
    }
    for v in [
        &mut m.frequency,
        &mut m.quality,
        &mut m.mouth_a,
        &mut m.mouth_b,
        &mut m.end_c,
        &mut m.end_d,
        &mut m.start_weight,
    ] {
        v.truncate(count);
    }
    // Pre-warp for the semi-implicit oscillator.
    let period = 1.0 / p.sample_rate;
    let period2 = period * period;
    for k in 0..count {
        let om = m.frequency[k] * TWO_PI;
        let theta = period * om;
        let (s, cs) = theta.sin_cos();
        let warped = (((1.0 - cs) + (1.0 - cs)) / period2).sqrt();
        m.quality[k] *= warped / om;
        m.frequency[k] = (warped * 0.5) / PI;
        let h = (s / sin_alone(theta * 0.5)) * 0.5;
        m.mouth_a[k] *= h;
        m.mouth_b[k] *= h;
        m.end_c[k] *= h;
        m.end_d[k] *= h;
        m.start_weight[k] *= h;
    }
    // Normalise the shapes by the mouth area (and the open end's by the
    // bore area).
    let mouth_area = p.cutup * p.mouth_width;
    let end_area = if p.end_output_by_bore_area { (p.radius * p.radius) * PI } else { mouth_area };
    for k in 0..count {
        m.mouth_a[k] /= mouth_area;
        m.mouth_b[k] /= mouth_area;
        m.start_weight[k] /= mouth_area;
        m.end_c[k] /= end_area;
        m.end_d[k] /= end_area;
    }
    Some(m)
}

/// The slope of the least-squares line y ≈ a·x + b through the points
/// (x, y): Σ(x − x̄)(y − ȳ) / Σ(x − x̄)².
fn least_squares_slope(x: &[f64], y: &[f64]) -> f64 {
    let n = x.len() as f64;
    let mean_x = x.iter().sum::<f64>() / n;
    let mean_y = y.iter().sum::<f64>() / n;
    let (mut covariance, mut variance) = (0.0, 0.0);
    for (&xi, &yi) in x.iter().zip(y) {
        covariance += (xi - mean_x) * (yi - mean_y);
        variance += (xi - mean_x) * (xi - mean_x);
    }
    covariance / variance
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_line_is_fitted() {
        let x = [1.0, 2.0, 3.0, 4.0, 5.0];
        let y: Vec<f64> = x.iter().map(|v| 2.0 * v - 1.0).collect();
        assert!((super::least_squares_slope(&x, &y) - 2.0).abs() < 1e-12);
    }
}
