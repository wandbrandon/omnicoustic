//! Spectral and order-statistic helpers shared by the measures.
use rustfft::{FftPlanner, num_complex::Complex};

pub(crate) fn db(x: f64) -> f64 {
    10.0 * x.max(1e-30).log10()
}

pub(crate) fn hann(n: usize) -> Vec<f64> {
    (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()).collect()
}

/// Forward transforms of any size, planned once.
pub(crate) struct Spectra {
    planner: FftPlanner<f64>,
}

impl Spectra {
    pub(crate) fn new() -> Self {
        Self { planner: FftPlanner::new() }
    }

    /// The Hann-windowed spectrum of `seg` zero-padded to `z` points
    /// (bins 0..=z/2).
    pub(crate) fn spectrum(&mut self, seg: &[f64], z: usize) -> Vec<Complex<f64>> {
        let w = hann(seg.len());
        let mut buf: Vec<Complex<f64>> =
            (0..z).map(|i| Complex::new(if i < seg.len() { seg[i] * w[i] } else { 0.0 }, 0.0)).collect();
        self.planner.plan_fft_forward(z).process(&mut buf);
        buf.truncate(z / 2 + 1);
        buf
    }

    /// Welch power spectrum of `x` (Hann of `n` points, half overlap, the
    /// last segment zero-padded), per bin 0..=n/2.
    pub(crate) fn welch(&mut self, x: &[f64], n: usize) -> Vec<f64> {
        let fft = self.planner.plan_fft_forward(n);
        let w = hann(n);
        let mut acc = vec![0.0; n / 2 + 1];
        let mut buf = vec![Complex::new(0.0, 0.0); n];
        let mut start = 0;
        let mut frames = 0;
        while start < x.len() {
            for i in 0..n {
                buf[i] = Complex::new(x.get(start + i).copied().unwrap_or(0.0) * w[i], 0.0);
            }
            fft.process(&mut buf);
            for (a, b) in acc.iter_mut().zip(&buf) {
                *a += b.norm_sqr();
            }
            frames += 1;
            if start + n >= x.len() {
                break;
            }
            start += n / 2;
        }
        for a in &mut acc {
            *a /= frames.max(1) as f64;
        }
        acc
    }

    /// Power of `spectrum`, summed over the channels.
    pub(crate) fn power(&mut self, chans: &[Vec<f64>], start: usize, len: usize, z: usize) -> Vec<f64> {
        let mut p = vec![0.0; z / 2 + 1];
        for c in chans {
            let end = (start + len).min(c.len());
            if start >= end {
                continue;
            }
            for (a, s) in p.iter_mut().zip(self.spectrum(&c[start..end], z)) {
                *a += s.norm_sqr();
            }
        }
        p
    }

    /// Inverse transform of `n` points (unscaled).
    pub(crate) fn inverse(&mut self, buf: &mut [Complex<f64>]) {
        self.planner.plan_fft_inverse(buf.len()).process(buf);
    }
}

/// The strongest bin of `p` between `lo` and `hi` Hz, refined by a parabola
/// through the dB values around it: (frequency, dB). None when that bin is
/// not a local maximum (the window's edge on a slope).
pub(crate) fn peak(p: &[f64], bin_hz: f64, lo: f64, hi: f64) -> Option<(f64, f64)> {
    let a = ((lo / bin_hz).ceil() as usize).max(1);
    let b = ((hi / bin_hz).floor() as usize).min(p.len() - 2);
    if a > b {
        return None;
    }
    let k = (a..=b).max_by(|&i, &j| p[i].total_cmp(&p[j]))?;
    if p[k] <= p[k - 1] || p[k] <= p[k + 1] {
        return None;
    }
    let (l, c, r) = (db(p[k - 1]), db(p[k]), db(p[k + 1]));
    let den = l - 2.0 * c + r;
    let d = if den < 0.0 { (0.5 * (l - r) / den).clamp(-0.5, 0.5) } else { 0.0 };
    Some(((k as f64 + d) * bin_hz, c - 0.25 * (l - r) * d))
}

/// The peak of `p` between `lo` and `hi` Hz nearest to `target`, among the
/// local maxima within `within_db` of the strongest one there: (frequency,
/// dB), refined as [`peak`]. Where two modes share the window (a bar's
/// neighbouring modes, a string pair), the one at the target is the same
/// partial; the strongest may be the other.
pub(crate) fn nearest_peak(
    p: &[f64],
    bin_hz: f64,
    lo: f64,
    hi: f64,
    target: f64,
    within_db: f64,
) -> Option<(f64, f64)> {
    let a = ((lo / bin_hz).ceil() as usize).max(1);
    let b = ((hi / bin_hz).floor() as usize).min(p.len() - 2);
    if a > b {
        return None;
    }
    let maxima = || (a..=b).filter(|&k| p[k] > p[k - 1] && p[k] > p[k + 1]);
    let strongest = maxima().map(|k| p[k]).fold(f64::MIN, f64::max);
    let floor = strongest * 10f64.powf(-within_db / 10.0);
    let k = maxima()
        .filter(|&k| p[k] >= floor)
        .min_by(|&i, &j| (i as f64 * bin_hz - target).abs().total_cmp(&(j as f64 * bin_hz - target).abs()))?;
    peak(p, bin_hz, (k as f64 - 1.0) * bin_hz, (k as f64 + 1.0) * bin_hz)
}

/// Least-squares polynomial of degree 1 or 2 through (t, y): coefficients
/// from the constant term up.
pub(crate) fn polyfit(t: &[f64], y: &[f64], degree: usize) -> Vec<f64> {
    let n = degree + 1;
    let mut m = vec![vec![0.0; n + 1]; n];
    for (&x, &v) in t.iter().zip(y) {
        let pw: Vec<f64> = (0..2 * n).map(|k| x.powi(k as i32)).collect();
        for i in 0..n {
            for j in 0..n {
                m[i][j] += pw[i + j];
            }
            m[i][n] += pw[i] * v;
        }
    }
    for i in 0..n {
        let p = (i..n).max_by(|&a, &b| m[a][i].abs().total_cmp(&m[b][i].abs())).expect("i < n");
        m.swap(i, p);
        if m[i][i].abs() < 1e-300 {
            return vec![0.0; n];
        }
        for r in 0..n {
            if r != i {
                let f = m[r][i] / m[i][i];
                for c in i..=n {
                    m[r][c] -= f * m[i][c];
                }
            }
        }
    }
    (0..n).map(|i| m[i][n] / m[i][i]).collect()
}

/// The power of `p` (bins `n / 2 + 1` of an `n`-point transform at `rate`)
/// between `lo` and `hi` Hz, with a floor that keeps its dB finite.
pub(crate) fn band_power(p: &[f64], rate: f64, n: usize, lo: f64, hi: f64) -> f64 {
    let bin = rate / n as f64;
    let (a, b) = ((lo / bin).ceil() as usize, ((hi / bin).floor() as usize).min(p.len() - 1));
    (a..=b).map(|k| p[k]).sum::<f64>() + 1e-30
}

/// Pearson correlation of `a` and `b` over the length of the shorter.
pub(crate) fn corr(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len().min(b.len());
    let (ma, mb) = (a[..n].iter().sum::<f64>() / n as f64, b[..n].iter().sum::<f64>() / n as f64);
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for i in 0..n {
        let (x, y) = (a[i] - ma, b[i] - mb);
        sab += x * y;
        saa += x * x;
        sbb += y * y;
    }
    sab / (saa * sbb).sqrt().max(1e-30)
}

/// The value `q` (0..=1) of the way through `v` sorted: 0 is the smallest,
/// 0.5 the median (the upper one of two), 1 the largest; 0 when empty.
pub(crate) fn percentile(mut v: Vec<f64>, q: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    at_rank(&v, q)
}

/// `percentile` of values already sorted.
fn at_rank(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() - 1) as f64 * q).round() as usize]
}

/// (median, largest) of |v|; (0, 0) when empty.
pub(crate) fn spread(v: &[f64]) -> (f64, f64) {
    let mut a: Vec<f64> = v.iter().map(|x| x.abs()).collect();
    a.sort_by(f64::total_cmp);
    (at_rank(&a, 0.5), at_rank(&a, 1.0))
}
