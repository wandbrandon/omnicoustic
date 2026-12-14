//! The stereo image per band over the whole file: inter-channel coherence,
//! level difference (L − R) and, up to 2 kHz, the lag of the channels'
//! cross-correlation.
use crate::analysis::{Spectra, db};
use rustfft::num_complex::Complex;

/// One band, (ours, trial).
pub(crate) struct Band {
    pub centre: f64,
    pub coherence: (f64, f64),
    pub ild: (f64, f64),
    /// Samples, + = right channel later; octaves up to 2 kHz where the
    /// trial's channels are coherent.
    pub lag: Option<(f64, f64)>,
}

struct Cross {
    xx: Vec<f64>,
    yy: Vec<f64>,
    xy: Vec<Complex<f64>>,
}

fn cross(x: &[Vec<f64>], n: usize, sp: &mut Spectra) -> Cross {
    let mut c =
        Cross { xx: vec![0.0; n / 2 + 1], yy: vec![0.0; n / 2 + 1], xy: vec![Complex::new(0.0, 0.0); n / 2 + 1] };
    let mut s = 0;
    while s + n <= x[0].len() {
        let (l, r) = (sp.spectrum(&x[0][s..s + n], n), sp.spectrum(&x[1][s..s + n], n));
        for k in 0..=n / 2 {
            c.xx[k] += l[k].norm_sqr();
            c.yy[k] += r[k].norm_sqr();
            c.xy[k] += l[k].conj() * r[k];
        }
        s += n / 2;
    }
    c
}

pub(crate) fn measure(a: &[Vec<f64>], b: &[Vec<f64>], rate: f64, sp: &mut Spectra) -> Vec<Band> {
    let n = 8192;
    let (ca, cb) = (cross(a, n, sp), cross(b, n, sp));
    let bin = rate / n as f64;
    let range =
        |f: f64, half: f64| (((f / half) / bin).ceil() as usize, (((f * half) / bin).floor() as usize).min(n / 2));
    let total = |c: &Cross, lo: usize, hi: usize| (lo..=hi).map(|k| c.xx[k] + c.yy[k]).sum::<f64>();
    let top = (0..=10).map(|j| 31.25 * 2f64.powi(j)).map(|f| {
        let (lo, hi) = range(f, 2f64.sqrt());
        db(total(&cb, lo, hi))
    });
    let top = top.fold(f64::MIN, f64::max);
    let stats = |c: &Cross, lo: usize, hi: usize| {
        let (xx, yy): (f64, f64) = (lo..=hi).fold((0.0, 0.0), |(p, q), k| (p + c.xx[k], q + c.yy[k]));
        let xy: Complex<f64> = (lo..=hi).map(|k| c.xy[k]).sum();
        (xy.norm_sqr() / (xx * yy).max(1e-300), db(xx) - db(yy))
    };
    // None when the strongest lag sits at the ±1.5 ms limit (no peak).
    let mut lag = |c: &Cross, lo: usize, hi: usize| {
        let mut buf = vec![Complex::new(0.0, 0.0); n];
        buf[lo..=hi].copy_from_slice(&c.xy[lo..=hi]);
        sp.inverse(&mut buf);
        let max = (rate * 0.0015) as i64;
        let l = (-max..=max)
            .max_by(|&i, &j| {
                buf[i.rem_euclid(n as i64) as usize].norm().total_cmp(&buf[j.rem_euclid(n as i64) as usize].norm())
            })
            .expect("-max..=max holds 0");
        (l.abs() < max).then_some(l as f64)
    };
    let mut out = Vec::new();
    for j in -12..=10 {
        let f = 1000.0 * 2f64.powf(j as f64 / 3.0);
        if f > rate * 0.45 {
            break;
        }
        let (lo, hi) = range(f, 2f64.powf(1.0 / 6.0));
        if lo > hi || db(total(&cb, lo, hi)) < top - 50.0 {
            continue;
        }
        let (sa, sb) = (stats(&ca, lo, hi), stats(&cb, lo, hi));
        // Octave-wide lags at the octave centres up to 2 kHz, where the
        // trial's channels are coherent (≥ 0.5) and both have a peak.
        let octave = j % 3 == 0 && f <= 2000.0 && sb.0 >= 0.5;
        let l = if octave {
            let (lo, hi) = range(f, 2f64.sqrt());
            lag(&ca, lo, hi).zip(lag(&cb, lo, hi))
        } else {
            None
        };
        out.push(Band { centre: f, coherence: (sa.0, sb.0), ild: (sa.1, sb.1), lag: l });
    }
    out
}
