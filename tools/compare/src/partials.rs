//! Per-partial comparison of held notes: frequency, starting level, the
//! two decay stages and the beating of each partial.
//!
//! A note is measured when it is held at least 1 s with no other note
//! overlapping it, the pitch wheel rests at centre throughout (a bent
//! note's average spectrum has no one peak per partial, in either render)
//! and the trial plays it (its first 0.5 s within 40 dB of the loudest
//! such note: keys outside an instrument's range are silent).
//! Partials are found in the trial's render (the first within 150 cents of
//! the key's equal-tempered pitch at A 440, by harmonic fit; the rest along
//! k·f1·√((1 + B·k²)/(1 + B)) with the inharmonicity B refitted as they are
//! found) and the same partial is then looked for in ours: the peak nearest
//! the trial's within 40 cents, among those within 12 dB of the strongest
//! there.
use crate::analysis::{Spectra, db, nearest_peak, peak, polyfit};
use crate::midi::Note;

/// One partial, ours against the trial's.
pub(crate) struct Partial {
    pub key: u8,
    pub k: usize,
    pub freq: f64,
    /// No peak within 40 cents of the trial's partial in ours: the other
    /// fields are then meaningless.
    pub missing: bool,
    /// ours − trial, cents.
    pub cents: f64,
    /// Level relative to the note's strongest partial (trial), dB.
    pub rel: f64,
    /// Starting level, ours − trial, dB.
    pub level: f64,
    /// Decay over 0.05–0.5 s and from 0.8 s, (ours, trial) in dB/s, over
    /// the frames where the trial's partial is within 50 dB of its start.
    pub early: (f64, f64),
    pub late: Option<(f64, f64)>,
    /// Strongest amplitude modulation 0.5–20 Hz: (Hz, depth dB), (ours, trial).
    pub beat: ((f64, f64), (f64, f64)),
}

const MAX_PARTIALS: usize = 16;

pub(crate) fn measure(a: &[Vec<f64>], b: &[Vec<f64>], rate: f64, notes: &[Note], sp: &mut Spectra) -> Vec<Partial> {
    let held: Vec<&Note> = notes
        .iter()
        .enumerate()
        .filter(|&(i, n)| {
            n.steady
                && n.off - n.on >= 1.0
                && notes.iter().enumerate().all(|(j, m)| j == i || m.off <= n.on || m.on >= n.off)
        })
        .map(|(_, n)| n)
        .collect();
    let energy = |n: &Note| {
        let (s0, s1) = ((n.on * rate) as usize, (((n.on + 0.5) * rate) as usize).min(b[0].len()));
        db(b.iter().map(|c| c[s0.min(s1)..s1].iter().map(|v| v * v).sum::<f64>()).sum())
    };
    let loudest = held.iter().map(|n| energy(n)).fold(f64::MIN, f64::max);
    held.into_iter().filter(|n| energy(n) > loudest - 40.0).flat_map(|n| note(a, b, rate, n, sp)).collect()
}

fn note(a: &[Vec<f64>], b: &[Vec<f64>], rate: f64, n: &Note, sp: &mut Spectra) -> Vec<Partial> {
    let len = a[0].len();
    let on = (n.on * rate) as usize;
    let end = ((n.off - 0.02) * rate) as usize;
    if end > len || end <= on {
        return Vec::new();
    }
    // Frequencies from the average spectrum of the first second, zero-padded.
    let (w, z) = (8192, 65536);
    let bin = rate / z as f64;
    let avg = |x: &[Vec<f64>], sp: &mut Spectra| {
        let (s0, s1) = (on + (0.05 * rate) as usize, (on + (1.05 * rate) as usize).min(end));
        let mut p = vec![0.0; z / 2 + 1];
        let mut s = s0;
        while s + w <= s1 {
            for (acc, v) in p.iter_mut().zip(sp.power(x, s, w, z)) {
                *acc += v;
            }
            s += w / 2;
        }
        p
    };
    let (pa, pb) = (avg(a, sp), avg(b, sp));
    let top = db(pb.iter().take((rate * 0.45 / bin) as usize).copied().fold(0.0, f64::max));
    let f0 = 440.0 * 2f64.powf((n.key as f64 - 69.0) / 12.0);
    // The fundamental within 150 cents of equal temperament at A 440 (room
    // for stretch tuning and historical pitch, e.g. A 415): of the local
    // maxima there and the halves of those around 2·f0, the one whose first
    // six harmonics (±0.5 %) carry the most power. Its own level counts
    // only when it is a peak of its own (a missing fundamental is not
    // measured).
    let wide = 2f64.powf(150.0 / 1200.0);
    let maxima = |lo: f64, hi: f64| -> Vec<(f64, f64)> {
        let (a, b) = (((lo / bin).ceil() as usize).max(1), ((hi / bin).floor() as usize).min(pb.len() - 2));
        (a..=b)
            .filter(|&k| pb[k] > pb[k - 1] && pb[k] > pb[k + 1])
            .filter_map(|k| peak(&pb, bin, (k as f64 - 1.0) * bin, (k as f64 + 1.0) * bin))
            .collect()
    };
    let score = |f: f64| {
        (1..=6)
            .map(|h| peak(&pb, bin, h as f64 * f * 0.995, h as f64 * f * 1.005).map_or(0.0, |p| 10f64.powf(p.1 / 10.0)))
            .sum::<f64>()
    };
    let own = maxima(f0 / wide, f0 * wide);
    let candidates = own
        .iter()
        .map(|p| (p.0, p.1))
        .chain(maxima(2.0 * f0 / wide, 2.0 * f0 * wide).into_iter().map(|p| (p.0 / 2.0, f64::MIN)));
    let Some((f1, l1)) = candidates.max_by(|x, y| score(x.0).total_cmp(&score(y.0))) else { return Vec::new() };
    let l1 = if l1 > top - 60.0 { l1 } else { f64::MIN };
    let nyq = (rate * 0.45).min(16000.0);
    let mut found: Vec<(usize, f64, f64, f64)> = Vec::new(); // (k, trial f, trial dB, ours f)
    let mut inh = 0.0f64;
    for k in 1..=MAX_PARTIALS {
        let kf = k as f64;
        let pred = kf * f1 * ((1.0 + inh * kf * kf) / (1.0 + inh)).sqrt();
        if pred + 0.3 * f1 > nyq {
            break;
        }
        let Some((ft, lt)) = (if k == 1 {
            (l1 > f64::MIN).then_some((f1, l1))
        } else {
            peak(&pb, bin, pred - 0.3 * f1, pred + 0.3 * f1)
        }) else {
            continue;
        };
        if lt < top - 70.0 {
            continue;
        }
        // Ours: the peak within 40 cents nearest the trial's, among those
        // within 12 dB of the strongest there (NaN when none).
        let near = 2f64.powf(40.0 / 1200.0);
        let fo = nearest_peak(&pa, bin, ft / near, ft * near, ft, 12.0).map_or(f64::NAN, |p| p.0);
        found.push((k, ft, lt, fo));
        let bs: Vec<f64> = found
            .iter()
            .filter(|p| p.0 >= 2)
            .map(|p| {
                let (kf, r) = (p.0 as f64, (p.1 / (p.0 as f64 * f1)).powi(2));
                ((1.0 - r) / (r - kf * kf)).max(0.0)
            })
            .collect();
        if !bs.is_empty() {
            inh = bs.iter().sum::<f64>() / bs.len() as f64;
        }
    }
    let strongest = found.iter().map(|p| p.2).fold(f64::MIN, f64::max);
    // Level tracks: 10 ms frames, power within two bins of each partial.
    let w2 = if f1 < 150.0 { 8192 } else { 4096 };
    let hop = (rate * 0.01) as usize;
    let bin2 = rate / w2 as f64;
    let frames: Vec<usize> = (on..end.saturating_sub(w2)).step_by(hop).collect();
    let times: Vec<f64> = frames.iter().map(|&s| (s + w2 / 2 - on) as f64 / rate).collect();
    let spec = |x: &[Vec<f64>], sp: &mut Spectra| frames.iter().map(|&s| sp.power(x, s, w2, w2)).collect::<Vec<_>>();
    let (sa, sb) = (spec(a, sp), spec(b, sp));
    let track = |s: &[Vec<f64>], f: f64| -> Vec<f64> {
        let c = (f / bin2).round() as usize;
        s.iter().map(|p| db((c.saturating_sub(2)..=(c + 2).min(p.len() - 1)).map(|k| p[k]).sum())).collect()
    };
    let dur = n.off - n.on - 0.02;
    found
        .iter()
        .map(|&(k, ft, lt, fo)| {
            let missing = fo.is_nan();
            let (ya, yb) = (track(&sa, if missing { ft } else { fo }), track(&sb, ft));
            let window = |lo: f64, hi: f64| -> Vec<usize> {
                (0..times.len()).filter(|&i| times[i] >= lo && times[i] <= hi).collect()
            };
            let initial =
                window(0.05, 0.15).iter().map(|&i| yb[i]).sum::<f64>() / window(0.05, 0.15).len().max(1) as f64;
            let span = |lo: f64, hi: f64| -> Vec<usize> {
                window(lo, hi).into_iter().filter(|&i| yb[i] > initial - 50.0).collect()
            };
            let slope = |y: &[f64], idx: &[usize]| {
                let (t, v): (Vec<f64>, Vec<f64>) = idx.iter().map(|&i| (times[i], y[i])).unzip();
                polyfit(&t, &v, 1)[1]
            };
            let mean = |y: &[f64], idx: &[usize]| idx.iter().map(|&i| y[i]).sum::<f64>() / idx.len().max(1) as f64;
            let start = span(0.05, 0.15);
            let early = span(0.05, 0.5);
            let late = span(0.8, dur - 0.05);
            let whole = span(0.1, dur - 0.05);
            Partial {
                key: 0,
                k,
                freq: ft,
                missing,
                cents: if missing { 0.0 } else { 1200.0 * (fo / ft).log2() },
                rel: lt - strongest,
                level: mean(&ya, &start) - mean(&yb, &start),
                early: (slope(&ya, &early), slope(&yb, &early)),
                late: (late.len() > 20).then(|| (slope(&ya, &late), slope(&yb, &late))),
                beat: (beat(&times, &ya, &whole), beat(&times, &yb, &whole)),
            }
        })
        .map(|mut p| {
            p.key = n.key;
            p
        })
        .collect()
}

/// The strongest amplitude modulation of a level track between 0.5 and
/// 20 Hz after a quadratic detrend: (frequency, peak-to-peak depth in dB).
fn beat(times: &[f64], y: &[f64], idx: &[usize]) -> (f64, f64) {
    if idx.len() < 50 {
        return (0.0, 0.0);
    }
    let (t, v): (Vec<f64>, Vec<f64>) = idx.iter().map(|&i| (times[i], y[i])).unzip();
    let c = polyfit(&t, &v, 2);
    let r: Vec<f64> = t.iter().zip(&v).map(|(x, y)| y - (c[0] + c[1] * x + c[2] * x * x)).collect();
    let mut best = (0.0, 0.0);
    let mut f = 0.5;
    while f <= 20.0 {
        let w = 2.0 * std::f64::consts::PI * f;
        let (re, im) =
            t.iter().zip(&r).fold((0.0, 0.0), |(a, b), (x, y)| (a + y * (w * x).cos(), b + y * (w * x).sin()));
        let amp = 2.0 * (re * re + im * im).sqrt() / r.len() as f64;
        if amp > best.1 {
            best = (f, amp);
        }
        f += 0.05;
    }
    (best.0, 2.0 * best.1)
}
