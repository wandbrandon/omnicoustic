//! How audible the difference between two renders is, in just-noticeable
//! differences (JND): 1 is the smallest change a listener can pick out,
//! well below 1 cannot be heard, well above can.
//!
//! The model is the usual one for hearing, kept small:
//!
//! * **Bands.** Each ear's signal is split into bands one ERB wide (the
//!   ear's own filter width, Glasberg and Moore), 30 Hz to 16 kHz, from
//!   40 ms spectra. Only band power is kept: phase is not heard.
//! * **Level.** Full scale plays at [`FULL_SCALE_DB_SPL`], a loud setting,
//!   so nothing audible at an ordinary one is passed over.
//! * **Masking.** A band's excitation is its own power plus what its
//!   neighbours spread into it (more towards higher bands) and what the
//!   last moments leave behind (forward masking) and what the next few
//!   milliseconds bring (backward masking). A change is heard against
//!   that excitation and against the threshold of hearing in quiet.
//! * **Loudness term.** The difference of the two renders' band power, over
//!   [`LEVEL_JND_DB`], in dB over the band's floor (the masking from its
//!   neighbours and the last moments, and the threshold in quiet),
//!   averaged with its sign over [`HOLD_S`]: a difference has to last to
//!   count, and two takes of the same noise average out.
//! * **Level term.** The same for the whole spectrum at once.
//! * **Onset term.** Band power over the first 60 ms of each attack,
//!   against a wider step ([`ONSET_JND_DB`]).
//! * **Stereo term.** The difference between the ears' levels, band by
//!   band, against [`BALANCE_JND_DB`], and below [`ITD_TOP_HZ`] the
//!   difference of the phase between the ears (from their cross-spectrum),
//!   against [`IPD_JND_DEG`]; both only where the band stands out clearly.
//! * **Tuning term.** Each band's power-weighted frequency, from how far
//!   each bin's phase advances between frames, in cents between the
//!   renders, against [`PITCH_JND_CENTS`], where the band stands out of its
//!   excitation. Held like the loudness term.
//!
//! The score is the largest term. What it cannot see: anything the test
//! music does not play.

use crate::analysis::{Spectra, db, percentile};
use rustfft::num_complex::Complex;

/// The sound pressure level a full-scale sine plays at, dB SPL.
const FULL_SCALE_DB_SPL: f64 = 100.0;
/// The smallest level change heard in a band's excitation, dB.
const LEVEL_JND_DB: f64 = 1.0;
/// The same at an attack, where the ear has less time, dB.
const ONSET_JND_DB: f64 = 2.0;
/// The smallest change of the level difference between the ears, dB.
const BALANCE_JND_DB: f64 = 1.0;
/// How long a difference has to last to count, seconds.
const HOLD_S: f64 = 0.3;
/// The ear's integration time for loudness, seconds.
const INTEGRATION_S: f64 = 0.1;
/// How fast masking falls after a sound ends, dB per second.
const FORWARD_MASKING_DB_PER_S: f64 = 200.0;
/// How fast masking falls before a sound starts, dB per second: backward
/// masking reaches about 20 ms ahead of a loud sound.
const BACKWARD_MASKING_DB_PER_S: f64 = 1000.0;
/// A band's frequency change counts when its bins agree on it, and on their
/// own advance in each render (one tone, not several): the magnitude of
/// their sum over the sum of their magnitudes.
const TONE_COHERENCE: f64 = 0.8;
/// ... and when it is the same tone in both renders: the cosine of the
/// band's magnitude spectra. A detuned partial keeps its shape; another
/// note sounding in the band does not.
const SAME_TONE: f64 = 0.95;
/// A band holds one tone only if the spectrum resolves it: at least this
/// many bins (from about 640 Hz with 40 ms frames). Below, two partials share
/// a bin and their level balance moves its frequency and its phase between
/// the ears; a mistuned low note still shows in its upper partials. The
/// tuning and interaural phase terms use only such bands.
const MIN_TONE_BINS: usize = 4;
/// The smallest change of a steady pitch heard, cents (complex tones).
const PITCH_JND_CENTS: f64 = 5.0;
/// A band counts for the tuning and stereo terms when it is within this
/// much of its excitation, dB: it stands out rather than sits in masking.
const PROMINENCE_DB: f64 = 6.0;
/// ... and it is this far above the threshold in quiet, dB.
const CLEAR_DB: f64 = 30.0;
/// The smallest change of the phase between the ears heard, degrees
/// (Zwislocki and Feldman; about 11 us at 1 kHz).
const IPD_JND_DEG: f64 = 4.0;
/// The ear follows the waveform's phase up to about here, Hz.
const ITD_TOP_HZ: f64 = 1000.0;
/// The two ears' bands are taken as one sound (for the time between them)
/// above this coherence.
const ITD_COHERENCE: f64 = 0.7;
/// How fast a band's excitation falls off into the bands above and below
/// it, dB per ERB.
const SPREAD_UP_DB: f64 = 12.0;
const SPREAD_DOWN_DB: f64 = 25.0;
/// A rise of the whole level by this much within 20 ms is an attack, dB.
const ONSET_RISE_DB: f64 = 6.0;
/// The spectrum's length, seconds (rounded to a power of two in frames).
const WINDOW_S: f64 = 0.04;

/// The audibility of a difference, term by term.
pub(crate) struct Audible {
    /// The largest term.
    pub score: f64,
    pub loudness: f64,
    pub level: f64,
    pub onset: f64,
    /// The larger of `balance` (level between the ears) and `itd` (time).
    pub stereo: f64,
    pub balance: f64,
    pub itd: f64,
    pub tuning: f64,
    /// The loudness term of the median moment: how the two compare most of
    /// the time, where `loudness` is the worst 0.3 s.
    pub typical: f64,
    /// Where the loudness term is largest: time (s) and band centre (Hz).
    pub at: f64,
    pub hz: f64,
}

/// ERB-rate (Glasberg and Moore): the number of ear filters below `hz`.
fn erb_number(hz: f64) -> f64 {
    21.4 * (4.37 * hz / 1000.0 + 1.0).log10()
}

fn erb_to_hz(erb: f64) -> f64 {
    (10f64.powf(erb / 21.4) - 1.0) * 1000.0 / 4.37
}

/// The threshold of hearing in quiet at `hz`, dB SPL (Terhardt).
fn quiet_db_spl(hz: f64) -> f64 {
    let k = hz / 1000.0;
    (3.64 * k.powf(-0.8) - 6.5 * (-0.6 * (k - 3.3) * (k - 3.3)).exp() + 1e-3 * k.powi(4)).min(80.0)
}

/// One ERB-wide band: its centre, the spectrum bins it takes and how much
/// of each, and the power of the threshold in quiet there.
struct Band {
    centre: f64,
    bins: Vec<(usize, f64)>,
    quiet: f64,
}

fn bands(rate: f64, n: usize) -> Vec<Band> {
    let bin = rate / n as f64;
    let top = erb_number(16_000f64.min(rate * 0.45));
    let mut out = Vec::new();
    let mut e = erb_number(30.0) + 0.5;
    while e + 0.5 <= top {
        let (lo, hi) = (erb_to_hz(e - 0.5), erb_to_hz(e + 0.5));
        // Each bin covers its own width of the spectrum; a band takes the
        // share of it that lies inside the band.
        let bins = (((lo / bin - 0.5).floor().max(0.0)) as usize..=((hi / bin + 0.5).ceil() as usize).min(n / 2))
            .filter_map(|k| {
                let (a, b) = ((k as f64 - 0.5) * bin, (k as f64 + 0.5) * bin);
                let share = (b.min(hi) - a.max(lo)) / bin;
                (share > 0.0).then_some((k, share))
            })
            .collect();
        let centre = erb_to_hz(e);
        // A full-scale sine has a mean square of one half.
        let quiet = 10f64.powf((quiet_db_spl(centre) - FULL_SCALE_DB_SPL) / 10.0) * 0.5;
        out.push(Band { centre, bins, quiet });
        e += 1.0;
    }
    out
}

/// One render's ears, frame by frame: each ear's band power (mean square)
/// and the ears' cross-spectrum per band.
struct Ears {
    power: [Vec<Vec<f64>>; 2],
    cross: Vec<Vec<Complex<f64>>>,
}

/// Whether band `band` holds the same sound in `a` and `b` (one ear's
/// spectra of a frame): the cosine of its magnitude spectra.
fn same_sound(a: &[Complex<f64>], b: &[Complex<f64>], band: &Band) -> bool {
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for &(k, w) in &band.bins {
        let (x, y) = (a[k].norm(), b[k].norm());
        ab += w * x * y;
        aa += w * x * x;
        bb += w * y * y;
    }
    aa > 0.0 && bb > 0.0 && ab >= SAME_TONE * (aa * bb).sqrt()
}

/// The [`Ears`] of renders `a` and `b`, from Hann frames of `n` every
/// `hop`, and per ear, frame and band how much faster `a`'s phase turns
/// than `b`'s, as a frequency ratio in cents. A bin's phase advance between
/// frames is its frequency; summed over the band as one complex number
/// (each bin weighted by its power in both renders), the two renders'
/// advances compare like the band's frequency. NaN where the bins disagree
/// (no coherent tone: noise, a transient) or the band is silent.
fn ear_features(
    a: &[Vec<f64>],
    b: &[Vec<f64>],
    n: usize,
    hop: usize,
    _rate: f64,
    bands: &[Band],
    sp: &mut Spectra,
) -> (Ears, Ears, [Vec<Vec<Complex<f64>>>; 2], Vec<Vec<bool>>) {
    // Hann: the sum of its squares is 3n/8; one-sided power doubles.
    let scale = 2.0 / (n as f64 * n as f64 * 0.375);
    let len = a[0].len().min(b[0].len());
    let frames = len.saturating_sub(n) / hop + 1;
    let empty = || Ears { power: [Vec::new(), Vec::new()], cross: Vec::new() };
    let (mut ea, mut eb) = (empty(), empty());
    let mut tuning: [Vec<Vec<Complex<f64>>>; 2] = [Vec::new(), Vec::new()];
    let mut same: Vec<Vec<bool>> = Vec::new();
    let mut previous: Option<[Vec<Vec<Complex<f64>>>; 2]> = None;
    for t in 0..frames {
        let frame = |x: &[Vec<f64>], sp: &mut Spectra| -> Vec<Vec<Complex<f64>>> {
            (0..2).map(|c| sp.spectrum(&x[c][(t * hop).min(len)..(t * hop + n).min(len)], n)).collect()
        };
        let now = [frame(a, sp), frame(b, sp)];
        for (e, s) in [&mut ea, &mut eb].into_iter().zip(&now) {
            for c in 0..2 {
                e.power[c].push(
                    bands
                        .iter()
                        .map(|band| band.bins.iter().map(|&(k, w)| s[c][k].norm_sqr() * scale * w).sum())
                        .collect(),
                );
            }
            e.cross.push(
                bands
                    .iter()
                    .map(|band| band.bins.iter().map(|&(k, w)| s[0][k] * s[1][k].conj() * (scale * w)).sum())
                    .collect(),
            );
        }
        for c in 0..2 {
            tuning[c].push(
                bands
                    .iter()
                    .map(|band| {
                        let none = Complex::new(0.0, 0.0);
                        let Some(prev) = &previous else { return none };
                        // Too few bins to tell one tone from several.
                        if band.bins.len() < MIN_TONE_BINS {
                            return none;
                        }
                        let (mut sum, mut size) = (Complex::new(0.0, 0.0), 0.0);
                        // Each render's own advances: one tone turns every
                        // bin of the band alike, several tones do not.
                        let mut own = [(Complex::new(0.0, 0.0), 0.0); 2];
                        for &(k, w) in &band.bins {
                            let ra = now[0][c][k] * prev[0][c][k].conj();
                            let rb = now[1][c][k] * prev[1][c][k].conj();
                            for (o, r) in own.iter_mut().zip([ra, rb]) {
                                o.0 += r * w;
                                o.1 += r.norm() * w;
                            }
                            let z = ra * rb.conj() * w;
                            sum += z;
                            size += z.norm();
                        }
                        let coherent =
                            |(sum, size): (Complex<f64>, f64)| size > 0.0 && sum.norm() >= TONE_COHERENCE * size;
                        // And the same tone in both.
                        if !same_sound(&now[0][c], &now[1][c], band)
                            || !coherent((sum, size))
                            || !own.into_iter().all(coherent)
                        {
                            return none;
                        }
                        // The turn of `a` against `b` over one hop, of unit size.
                        sum / sum.norm()
                    })
                    .collect(),
            );
        }
        same.push(bands.iter().map(|band| (0..2).all(|c| same_sound(&now[0][c], &now[1][c], band))).collect());
        previous = Some(now);
    }
    (ea, eb, tuning, same)
}

/// `p` smoothed over the ear's integration time.
fn integrated(p: &[Vec<f64>], hop_s: f64) -> Vec<Vec<f64>> {
    let keep = (-hop_s / INTEGRATION_S).exp();
    let mut state = p.first().cloned().unwrap_or_default();
    p.iter()
        .map(|frame| {
            for (s, v) in state.iter_mut().zip(frame) {
                *s = keep * *s + (1.0 - keep) * v;
            }
            state.clone()
        })
        .collect()
}

/// The excitation each band is heard against: the mean of the two renders'
/// power, spread into the neighbouring bands, with what earlier frames
/// leave behind.
fn excitation(a: &[Vec<f64>], b: &[Vec<f64>], hop_s: f64) -> Vec<Vec<f64>> {
    let bands = a.first().map_or(0, Vec::len);
    let fall = |db_per_erb: f64, erbs: usize| 10f64.powf(-db_per_erb * erbs as f64 / 10.0);
    let left = 10f64.powf(-FORWARD_MASKING_DB_PER_S * hop_s / 10.0);
    let mut before = vec![0.0; bands];
    a.iter()
        .zip(b)
        .map(|(fa, fb)| {
            let mean: Vec<f64> = fa.iter().zip(fb).map(|(x, y)| 0.5 * (x + y)).collect();
            let spread: Vec<f64> = (0..bands)
                .map(|k| {
                    (0..bands)
                        .map(|j| mean[j] * if j <= k { fall(SPREAD_UP_DB, k - j) } else { fall(SPREAD_DOWN_DB, j - k) })
                        .sum::<f64>()
                })
                .collect();
            for (m, s) in before.iter_mut().zip(&spread) {
                *m = s.max(*m * left);
            }
            before.clone()
        })
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .scan(vec![0.0; bands], |after, frame: Vec<f64>| {
            let ahead = 10f64.powf(-BACKWARD_MASKING_DB_PER_S * hop_s / 10.0);
            for (m, v) in after.iter_mut().zip(&frame) {
                *m = v.max(*m * ahead);
            }
            Some(after.clone())
        })
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

/// The mean of each column of `q` over `hold` frames ending at each frame.
fn held(q: &[Vec<f64>], hold: usize) -> Vec<Vec<f64>> {
    let width = q.first().map_or(0, Vec::len);
    let mut sum = vec![0.0; width];
    (0..q.len())
        .map(|t| {
            for k in 0..width {
                sum[k] += q[t][k];
                if t >= hold {
                    sum[k] -= q[t - hold][k];
                }
            }
            let frames = (t + 1).min(hold) as f64;
            sum.iter().map(|s| s / frames).collect()
        })
        .collect()
}

/// The median of each column of `q` over `hold` frames ending at each
/// frame, over the cells that count (not NaN); 0 where fewer than half of
/// them count. A difference has to persist to be heard, and a few bad
/// estimates cannot make one.
fn held_median(q: &[Vec<f64>], hold: usize) -> Vec<Vec<f64>> {
    let width = q.first().map_or(0, Vec::len);
    (0..q.len())
        .map(|t| {
            let from = (t + 1).saturating_sub(hold);
            (0..width)
                .map(|k| {
                    let mut v: Vec<f64> = q[from..=t].iter().map(|f| f[k]).filter(|x| !x.is_nan()).collect();
                    if v.len() * 2 < hold {
                        return 0.0;
                    }
                    v.sort_by(f64::total_cmp);
                    v[v.len() / 2]
                })
                .collect()
        })
        .collect()
}

/// The fraction of a level that a change of `db` is.
fn weber(db: f64) -> f64 {
    10f64.powf(db / 10.0) - 1.0
}

/// How audible the difference between `a` and `b` is (two channels each,
/// equal lengths, time-aligned).
pub(crate) fn measure(a: &[Vec<f64>], b: &[Vec<f64>], rate: f64, sp: &mut Spectra) -> Audible {
    measure_from(a, b, rate, sp, 0.0)
}

/// [`measure`] counting only what is heard from `from_s` seconds on: the
/// signal before it is a lead-in, so the masking, the hold and the windows
/// have settled where a part of the test starts (a part scored from its
/// first sample hears an event on its edge with no context: 3.2 instead of
/// 0.47 on K2 Basic's pedal sweep, which opens on a pedal press).
pub(crate) fn measure_from(a: &[Vec<f64>], b: &[Vec<f64>], rate: f64, sp: &mut Spectra, from_s: f64) -> Audible {
    let n = ((WINDOW_S * rate) as usize).next_power_of_two();
    let hop = n / 4;
    let hop_s = hop as f64 / rate;
    let skip = (from_s / hop_s).round() as usize;
    let hold = ((HOLD_S / hop_s).round() as usize).max(1);
    let bands = bands(rate, n);
    let mut out = Audible {
        score: 0.0,
        loudness: 0.0,
        level: 0.0,
        onset: 0.0,
        stereo: 0.0,
        balance: 0.0,
        itd: 0.0,
        tuning: 0.0,
        typical: 0.0,
        at: 0.0,
        hz: 0.0,
    };
    let mut typical = Vec::new();
    let mut onsets = Vec::new();
    // Each ear's integrated band power and excitation, for the stereo terms.
    let mut ears: Vec<(Vec<Vec<f64>>, Vec<Vec<f64>>, Vec<Vec<f64>>)> = Vec::new();
    let (ea, eb, cents, same) = ear_features(a, b, n, hop, rate, &bands, sp);
    for c in 0..2 {
        let (pa, pb) = (ea.power[c].clone(), eb.power[c].clone());
        let (sa, sb) = (integrated(&pa, hop_s), integrated(&pb, hop_s));
        let heard = excitation(&sa, &sb, hop_s);
        // The signed difference in just-noticeable steps, held: the level
        // change in dB of what the band adds to its floor (the masking its
        // neighbours and the last moments leave, and the threshold in quiet
        // as the level a just-noticeable step there would need).
        let q: Vec<Vec<f64>> = (0..sa.len())
            .map(|t| {
                (0..bands.len())
                    .map(|k| {
                        let own = 0.5 * (sa[t][k] + sb[t][k]);
                        let floor = (heard[t][k] - own).max(0.0) + bands[k].quiet / weber(LEVEL_JND_DB);
                        (db(sa[t][k] + floor) - db(sb[t][k] + floor)) / LEVEL_JND_DB
                    })
                    .collect()
            })
            .collect();
        // The tuning: each band's frequency in cents between the renders,
        // where both hear it clearly and it stands out of its excitation.
        let prominent = 10f64.powf(-PROMINENCE_DB / 10.0);
        let turns: Vec<Vec<Complex<f64>>> = (0..sa.len().min(cents[c].len()))
            .map(|t| {
                (0..bands.len())
                    .map(|k| {
                        let clear = 10f64.powf(CLEAR_DB / 10.0) * bands[k].quiet;
                        let stands_out = pa[t][k].min(pb[t][k]) > (prominent * heard[t][k]).max(clear);
                        if stands_out { cents[c][t][k] } else { Complex::new(0.0, 0.0) }
                    })
                    .collect()
            })
            .collect();
        // Held: the mean turn over the hold, where the tone lasts at least
        // half of it and keeps turning the same way (a beat averages out to
        // its mean frequency; a detuned note keeps its offset).
        let tuning: Vec<Vec<f64>> = (0..turns.len())
            .map(|t| {
                let from = (t + 1).saturating_sub(hold);
                (0..bands.len())
                    .map(|k| {
                        let window = turns[from..=t].iter().map(|f| f[k]).filter(|z| z.norm() > 0.0);
                        let (sum, count) = window.fold((Complex::new(0.0, 0.0), 0), |(s, n), z| (s + z, n + 1));
                        if count * 2 < hold || sum.norm() < TONE_COHERENCE * count as f64 {
                            return 0.0;
                        }
                        let df = sum.arg() * rate / (std::f64::consts::TAU * hop as f64);
                        1200.0 * ((bands[k].centre + df) / bands[k].centre).log2() / PITCH_JND_CENTS
                    })
                    .collect()
            })
            .collect();
        // Per band, the 95th percentile over the moments it carries a tone:
        // a mistuned note lasts as long as the note, while a beating pair
        // passing through a null blurs its phase for an instant.
        for k in 0..bands.len() {
            let mut column: Vec<f64> = tuning.iter().skip(skip).map(|f| f[k].abs()).filter(|v| *v > 0.0).collect();
            column.sort_by(f64::total_cmp);
            if let Some(v) = column.get(column.len() * 95 / 100) {
                out.tuning = out.tuning.max(*v);
            }
        }
        for (t, frame) in held(&q, hold).iter().enumerate().skip(skip) {
            let (k, worst) =
                frame.iter().map(|v| v.abs()).enumerate().fold((0, 0.0), |m, v| if v.1 > m.1 { v } else { m });
            typical.push(worst);
            if worst > out.loudness {
                (out.loudness, out.at, out.hz) = (worst, (t - skip) as f64 * hop_s, bands[k].centre);
            }
        }
        // The whole level at once, where the render is within 50 dB of its loudest.
        let total = |p: &[Vec<f64>]| p.iter().map(|f| f.iter().sum::<f64>()).collect::<Vec<f64>>();
        let (ta, tb) = (total(&sa), total(&sb));
        let loudest = tb.iter().copied().fold(0.0, f64::max);
        let level: Vec<Vec<f64>> = ta
            .iter()
            .zip(&tb)
            .map(|(x, y)| vec![if *y > loudest * 1e-5 { (db(*x) - db(*y)) / LEVEL_JND_DB } else { f64::NAN }])
            .collect();
        // A level difference lasts; a single frame at an attack's edge does not.
        out.level = held_median(&level, hold).iter().skip(skip).fold(out.level, |m, f| m.max(f[0].abs()));
        // Attacks: the level rises by ONSET_RISE_DB within two frames; the
        // band power of the attack's first three frames is compared.
        let (ra, rb) = (total(&pa), total(&pb));
        let mut t = skip.max(2);
        while t + 2 < pb.len() {
            if rb[t] > loudest * 1e-4 && db(rb[t]) - db(rb[t - 2]) > ONSET_RISE_DB && ra[t] > 0.0 {
                let sum = |p: &[Vec<f64>], from: usize, k: usize| (from..from + 3).map(|u| p[u][k]).sum::<f64>() / 3.0;
                // A few milliseconds early or late is not heard: the attack
                // is taken a frame either side too, and the nearest counts.
                let worst = (t - 1..=t + 1)
                    .filter(|from| from + 3 <= pa.len())
                    .map(|from| {
                        (0..bands.len())
                            .map(|k| {
                                let (x, y) = (sum(&pa, from, k), sum(&pb, t, k));
                                let around = (t..t + 3).map(|u| heard[u][k]).fold(0.0, f64::max).max(0.5 * (x + y));
                                (x - y).abs() / (weber(ONSET_JND_DB) * around + bands[k].quiet)
                            })
                            .fold(0.0, f64::max)
                    })
                    .fold(f64::INFINITY, f64::min);
                onsets.push(worst);
                t += 3;
            }
            t += 1;
        }
        ears.push((sa, sb, heard));
    }
    // The stereo terms count where a band stands out clearly in both ears
    // of both renders: a masked or barely audible band has no direction.
    let frames = ears[0].0.len().min(ears[1].0.len());
    let prominent = 10f64.powf(-PROMINENCE_DB / 10.0);
    let heard_in_both = |t: usize, k: usize| {
        let clear = 10f64.powf(CLEAR_DB / 10.0) * bands[k].quiet;
        ears.iter().all(|(sa, sb, heard)| sa[t][k].min(sb[t][k]) > (prominent * heard[t][k]).max(clear))
    };
    // The balance between the ears.
    let balance: Vec<Vec<f64>> = (0..frames)
        .map(|t| {
            (0..bands.len())
                .map(|k| {
                    let cell = |ear: usize| (ears[ear].0[t][k], ears[ear].1[t][k]);
                    let ((al, bl), (ar, br)) = (cell(0), cell(1));
                    if heard_in_both(t, k) { ((db(al) - db(ar)) - (db(bl) - db(br))) / BALANCE_JND_DB } else { 0.0 }
                })
                .collect()
        })
        .collect();
    out.balance = held(&balance, hold).iter().skip(skip).flatten().fold(0.0, |m, v| m.max(v.abs()));
    // The time between the ears, where the ears hear one coherent sound.
    let smooth = |x: &[Vec<Complex<f64>>]| -> Vec<Vec<Complex<f64>>> {
        let re: Vec<Vec<f64>> = x.iter().map(|f| f.iter().map(|z| z.re).collect()).collect();
        let im: Vec<Vec<f64>> = x.iter().map(|f| f.iter().map(|z| z.im).collect()).collect();
        integrated(&re, hop_s)
            .iter()
            .zip(integrated(&im, hop_s))
            .map(|(r, i)| r.iter().zip(&i).map(|(&r, &i)| Complex::new(r, i)).collect())
            .collect()
    };
    let (xa, xb) = (smooth(&ea.cross), smooth(&eb.cross));
    let itd: Vec<Vec<f64>> = (0..frames.min(xa.len()).min(xb.len()))
        .map(|t| {
            (0..bands.len())
                .map(|k| {
                    // The phase between the ears of one resolved sound, the same
                    // in both renders, only (see [`MIN_TONE_BINS`]).
                    if bands[k].centre > ITD_TOP_HZ || bands[k].bins.len() < MIN_TONE_BINS || !same[t][k] {
                        return f64::NAN;
                    }
                    let coherent = |x: &Complex<f64>, l: f64, r: f64| x.norm() > ITD_COHERENCE * (l * r).sqrt();
                    let ((al, bl), (ar, br)) = ((ears[0].0[t][k], ears[0].1[t][k]), (ears[1].0[t][k], ears[1].1[t][k]));
                    if !heard_in_both(t, k) || !coherent(&xa[t][k], al, ar) || !coherent(&xb[t][k], bl, br) {
                        return f64::NAN;
                    }
                    // The change of the phase between the ears, taken as one
                    // phase so it cannot wrap.
                    (xa[t][k] * xb[t][k].conj()).arg().to_degrees() / IPD_JND_DEG
                })
                .collect()
        })
        .collect();
    out.itd = held_median(&itd, hold).iter().skip(skip).flatten().fold(0.0, |m, v| m.max(v.abs()));
    out.stereo = out.balance.max(out.itd);
    out.typical = percentile(typical, 0.5);
    // One attack differs by chance; most of them differing is heard.
    onsets.sort_by(f64::total_cmp);
    out.onset = onsets.get(onsets.len() * 9 / 10).or(onsets.last()).copied().unwrap_or(0.0);
    out.score = out.loudness.max(out.level).max(out.onset).max(out.stereo).max(out.tuning);
    out
}
