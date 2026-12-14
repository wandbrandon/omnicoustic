//! The closure grain: a short noise burst the reed's aux mode 3 retriggers
//! at each closure of the tongue (`ModeledPipeReed::noiseSpectrum`). Its
//! magnitude spectrum, over frequency bins from the lower band edge to
//! 18 kHz at a resolution tied to f₀'s period, is the spectral tilt of the
//! stop, a random ripple of ±3 dB per bin and Gaussian bumps of +8 dB at
//! three centres drawn from the pipe's seed. Each bin gets the phase of a
//! delay of an eighth of the grain's length with a random 10 % jitter; the
//! inverse transform is normalised to a peak of 1, resampled from 44.1 kHz
//! to the pipe's rate and faded in and out over at most a millisecond.
//!
//! The transform is the unscaled inverse real FFT of the half spectrum
//! (realfft over rustfft).
//!
//! The draws are a xorshift128 seeded from the pipe's seed by three steps of
//! the LCG that seeds the detune draw; the three centres are chosen among
//! ten candidates by the three smallest of ten uniform draws. With the
//! stop's spectrum style 0 the candidates are multiples of f₀ spread by a
//! random factor near 10; with style 1 they are a geometric series between
//! the band edges.

use crate::shared::draw_fraction;
use dsp::math::db_to_gain;
use dsp::rng::Xorshift128;
use library::Curve;

use crate::flue::setup::curve::held;
use realfft::RealFftPlanner;
use realfft::num_complex::Complex32;

/// The rate the grain's transform length is counted at, Hz.
const REFERENCE_RATE: f64 = 44100.0;

/// Why the spectrum cannot be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SpectrumError {
    #[error("the noise spectrum style is not 0 or 1")]
    Style,
    #[error(
        "the grain's transform is not a power of two of at least 32 samples (the pipe's frequency is above 2.6 kHz)"
    )]
    Length,
}

/// What the spectrum is built from.
#[derive(Debug, Clone, Copy)]
pub struct SpectrumInput {
    /// The band's edges, Hz (the upper one is capped at 15 kHz), and the
    /// spectral slope above the upper edge, dB.
    pub low_hz: f64,
    pub high_hz: f64,
    pub slope_db: f64,
    /// The pipe's frequency, Hz, and its noise seed (non-zero).
    pub frequency: f64,
    pub seed: u32,
    /// The stop's spectrum style, 0 or 1.
    pub style: u32,
    /// The pipe's internal sample rate, Hz.
    pub sample_rate: f64,
}

/// The spectrum vector (empty when the band is empty).
pub fn noise_spectrum(input: &SpectrumInput) -> Result<Vec<f32>, SpectrumError> {
    let (lower, bins_total, df, v, mut rng) = band_spectrum(input)?;
    if v.is_empty() && bins_total == 0 {
        return Ok(Vec::new());
    }
    grain(input, lower, bins_total, df, &v, &mut rng)
}

/// The magnitude spectrum in dB over the bins, with the generator left
/// where the grain's phases continue.
fn band_spectrum(input: &SpectrumInput) -> Result<(u64, u64, f64, Vec<f32>, Xorshift128), SpectrumError> {
    let f_lo = input.low_hz;
    let f_hi = input.high_hz.min(15000.0);
    if f_lo >= f_hi {
        return Ok((0, 0, 0.0, Vec::new(), Xorshift128::seeded(0)));
    }
    let f0 = input.frequency;
    // The tilt: 0 dB at the low edge, the slope at the high edge, and from
    // there a fall of 60 dB per f_hi to 18 kHz.
    let tilt_end = (-60.0 / f_hi).mul_add(18000.0 - f_hi, input.slope_db);
    let tilt = Curve {
        knots: vec![f_lo as f32, f_hi as f32, 18000.0],
        values: vec![0.0, input.slope_db as f32, tilt_end as f32],
    };
    // The bins: a power of two at least the samples of a period at 44.1 kHz.
    let n_period = ((1.0 / f0) * REFERENCE_RATE).floor() as u64;
    let bins_total = if n_period < 2 {
        if n_period == 1 { 1 } else { 2 }
    } else {
        let p = 63 - n_period.leading_zeros();
        if (1u64 << p) == n_period { 1u64 << p } else { 2u64 << p }
    };
    let df = REFERENCE_RATE / (bins_total as f64 - 1.0);
    let lower = ceil_u64(f_lo / df);
    let upper = ceil_u64(18000.0 / df);
    let count = upper.saturating_sub(lower) as usize;
    let mut rng = Xorshift128::seeded(input.seed);
    let mut v = vec![0.0f32; count];
    for (i, o) in v.iter_mut().enumerate() {
        *o = held(&tilt, (df * (lower + i as u64) as f64) as f32).unwrap_or(0.0);
    }
    // The ripple.
    for o in &mut v {
        let u = f64::from(rng.draw()) * (1.0 / 4_294_967_296.0);
        *o = ((u - 0.5).mul_add(6.0, f64::from(*o))) as f32;
    }
    let half = bins_total >> 1;
    if (count as u64) < half {
        for _ in 0..(half - count as u64) {
            rng.draw();
        }
    }
    let centres: [f32; 3] = match input.style {
        0 => {
            // Ten uniform draws after one that spreads the multiples.
            let lead = rng.draw();
            let mut u = [0.0f32; 10];
            for x in &mut u {
                *x = draw_fraction(&mut rng);
            }
            let order = argsort(&u);
            let spread = f0 * ((f64::from(lead) / 4_294_967_296.0 - 0.5) * 2.0 + 10.0);
            let pick = |k: usize| (((order[k] + 1) as f64) * spread) as f32;
            [pick(0), pick(1), pick(2)]
        }
        1 => {
            let lo = f_lo + 180.0;
            let r = ((f_hi - 180.0) / lo).powf(1.0 / 9.0);
            let mut e = [0.0f32; 10];
            let d0 = lo;
            let d2 = (r * r) * d0;
            let d3 = r * d2;
            let d4 = r * d3;
            let d5 = r * d4;
            let d6 = r * d5;
            let d7 = r * d6;
            let d8 = r * d7;
            let d9 = r * d8;
            e[0] = d0 as f32;
            e[1] = (r * d0) as f32;
            e[2] = d2 as f32;
            e[3] = d3 as f32;
            e[4] = d4 as f32;
            e[5] = d5 as f32;
            e[6] = d6 as f32;
            e[7] = d7 as f32;
            e[8] = d8 as f32;
            e[9] = d9 as f32;
            let mut u = [0.0f32; 10];
            for x in &mut u {
                *x = draw_fraction(&mut rng);
            }
            let order = argsort(&u);
            [e[order[0]], e[order[1]], e[order[2]]]
        }
        _ => return Err(SpectrumError::Style),
    };
    // The bumps: +8·exp(−(f − centre)²/64800) at each centre, each added
    // fused and rounded to float in turn.
    for (i, o) in v.iter_mut().enumerate() {
        let f = df * (lower + i as u64) as f64;
        let mut acc = *o;
        for c in centres {
            let d = f - f64::from(c);
            let arg = (d * -d) / 64800.0;
            acc = arg.exp().mul_add(8.0, f64::from(acc)) as f32;
        }
        *o = acc;
    }
    Ok((lower, bins_total, df, v, rng))
}

/// The grain from the magnitude spectrum `v` (dB, bins `lower..`).
fn grain(
    input: &SpectrumInput,
    lower: u64,
    n: u64,
    df: f64,
    v: &[f32],
    rng: &mut Xorshift128,
) -> Result<Vec<f32>, SpectrumError> {
    let n = n as usize;
    let t = n as f64 / REFERENCE_RATE;
    let tau = t * 0.125;
    // The original's transform takes powers of two from 32 samples.
    if n < 32 || !n.is_power_of_two() {
        return Err(SpectrumError::Length);
    }
    // The half spectrum, bins 0 to N/2; the Nyquist bin stays 0.
    let mut spectrum = vec![Complex32::new(0.0, 0.0); n / 2 + 1];
    for (i, &db) in v.iter().enumerate() {
        let k = lower as usize + i;
        let mag = if db != 0.0 { f64::from(db_to_gain(db)) * 0.5 } else { 0.5 };
        let u = f64::from(rng.draw()) * (1.0 / 4_294_967_296.0);
        let jitter = ((u - 0.5) * 0.1).mul_add(2.0, 1.0);
        let delay = (df * k as f64) * (tau * jitter);
        let phase = (delay + delay) * -std::f64::consts::PI;
        let (s, c) = phase.sin_cos();
        if k < n / 2 {
            spectrum[k] = Complex32::new((c * mag) as f32, (s * mag) as f32);
        }
    }
    // The DC bin is real: its delay phase is 0.
    spectrum[0].im = 0.0;
    let mut x = vec![0.0f32; n];
    RealFftPlanner::<f32>::new()
        .plan_fft_inverse(n)
        .process(&mut spectrum, &mut x)
        .expect("N/2 + 1 bins for N samples, the DC and Nyquist bins real");
    let peak = x.iter().fold(0.0f32, |m, &y| if y.abs() > m { y.abs() } else { m });
    let gain = 1.0f32 / peak;
    if gain != 1.0 {
        for y in &mut x {
            *y *= gain;
        }
    }
    let fs = input.sample_rate;
    if fs != REFERENCE_RATE {
        let ratio = (fs / REFERENCE_RATE) as f32;
        x = dsp::resample::polyphase::Resampler::new(ratio, 10).process(&x, 1);
    }
    let fade = (t * 0.2).min(0.001);
    let fade_frames = (fade * fs) as u64;
    let total = (t * fs) as i64;
    if (fade_frames as f64) < total as f64 && fade_frames != 0 {
        let fv = fade_frames as f32;
        for k in 0..fade_frames as usize {
            let xf = k as f32 / fv;
            let s = if xf > 0.0 {
                if xf < 1.0 {
                    let y = f64::from(xf);
                    y * y * y * ((y * 6.0 - 15.0) * y + 10.0)
                } else {
                    1.0
                }
            } else {
                0.0
            };
            x[k] = (s * f64::from(x[k])) as f32;
            if let Some(tail) = x.get_mut(n - fade_frames as usize + k) {
                *tail = ((1.0 - s) * f64::from(*tail)) as f32;
            }
        }
    }
    // The vector is padded to a whole number of 64-sample blocks.
    let padded = x.len().div_ceil(64) * 64;
    x.resize(padded, 0.0);
    Ok(x)
}

fn ceil_u64(x: f64) -> u64 {
    if !(x > 0.0) { 0 } else { x.ceil() as u64 }
}

/// The indices of `u` in ascending order of value (ties by index).
fn argsort(u: &[f32; 10]) -> [usize; 10] {
    let mut idx: [usize; 10] = std::array::from_fn(|i| i);
    idx.sort_by(|&a, &b| u[a].partial_cmp(&u[b]).unwrap_or(std::cmp::Ordering::Equal));
    idx
}
