//! `compare OURS.wav TRIAL.wav` prints one JSON object comparing a render of
//! ours with the 9.2.5 trial's render of the same preset and MIDI:
//!
//! * `level`: overall RMS difference per channel (dB, ours − trial);
//! * `thirds`: whole-file third-octave levels, 25 Hz–16 kHz (Welch, Hann
//!   8192), ours − trial per channel, bands within 70 dB of the loudest;
//! * `windows`: octave bands in 0.5 s windows where the trial's band is within
//!   60 dB of its loudest, reported as the median and 90th percentile of
//!   |ours − trial|;
//! * `envelope`: correlation of the two 10 ms dB envelopes (mono sum);
//! * `lag`: the envelope lag of ours against the trial (samples, + = late);
//! * `null`: the sample-by-sample residual ours − trial, unshifted: its
//!   energy against the trial's per channel (dB), the share of samples that
//!   are bit-identical, the largest |Δ|, and the time (s) of the first
//!   sample that differs at all and of the first that differs by more than
//!   1e-5 (−100 dBFS); a 1:1 render nulls completely. With `--midi`,
//!   `phases` splits the residual (both channels, dB against the trial)
//!   into attack (0–50 ms after a note-on), release (0–300 ms after a
//!   note-off, outside attacks) and sustain (the rest);
//! * `verdict`: "match", "close" or "off" from the thresholds below;
//! * `audible`: how audible the difference is, in just-noticeable
//!   differences ([`hearing`]): the `score` (the largest of its `loudness`,
//!   `level`, `onset`, `stereo` and, with `--midi`, `pitch` terms), where
//!   the loudness term peaks (`at` seconds, `hz`), what it is at the median
//!   moment (`typical`), and a `verdict`: "same" up to [`SAME`],
//!   "borderline" up to [`BORDERLINE`], "audible" beyond.
//!
//! With `--sections FILE` (start and name of each part of the test, as
//! `scripts/measure/make_midi.py` writes them) `audible.sections` holds the
//! score of each part heard on its own.
//!
//! With `--midi FILE` (the MIDI both were rendered from) it also measures,
//! as ours − trial (informational: not part of the verdict yet):
//!
//! * `partials` (held notes ≥ 1 s alone, the pitch wheel at rest): per
//!   partial the frequency (cents, to the peak in ours nearest the
//!   trial's; `missing` counts partials with no peak within 40 cents in
//!   ours), starting level, early (0.05–0.5 s) and late (from 0.8 s)
//!   decay rates and the beating (strongest 0.5–20 Hz modulation of its
//!   level, compared where the trial's is at least 1 dB deep), over
//!   partials within 40 dB of the note's strongest: [median, worst] |Δ|;
//! * `attack` (every onset, -5…+50 ms): 1 ms envelope correlation
//!   [median, lowest], envelope |Δ| dB, the rise time shift (ms) and
//!   octave levels over the first 50 ms;
//! * `stereo` (third octaves within 50 dB of the loudest): inter-channel
//!   coherence, level difference L − R and, per octave to 2 kHz, the lag of
//!   the channels' cross-correlation (samples).
//!
//! `COMPARE_DETAIL=1` prints each partial, onset and band on stderr.
//!
//! With `COMPARE_BAND=HZ` it also prints, on stderr, the third-octave band
//! around HZ per 8192-frame segment (ours, trial and the difference in dB,
//! per channel), to place a band error of `thirds` in time. With
//! `COMPARE_WINDOWS=DB` it prints every counted octave window of `windows`
//! that differs by more than DB.
mod analysis;
mod attack;
mod hearing;
mod midi;
mod partials;
mod stereo;

use analysis::{Spectra, band_power, corr, db, percentile, spread};
use omnicoustic::cli::Args;

/// Why a comparison could not be made.
#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("usage: compare OURS.wav TRIAL.wav [--midi FILE] [--sections FILE]")]
    Usage,
    #[error("sections file {0}")]
    Sections(String),
    #[error("{path}: {source}")]
    Wav { path: String, source: hound::Error },
    #[error("{path}: {source}")]
    ReadMidi { path: String, source: std::io::Error },
    #[error("{path}: {source}")]
    Midi { path: String, source: omnicoustic::Error },
    #[error("sample rates differ: {0} vs {1}")]
    Rates(f64, f64),
    #[error("{name} is non-finite from {seconds:.3} s")]
    NonFinite { name: &'static str, seconds: f64 },
}

/// The audibility score up to which two renders sound the same, and up to
/// which a trained listener might tell them apart side by side.
const SAME: f64 = 1.0;
const BORDERLINE: f64 = 2.0;
/// The smallest pitch change of a note heard, and of one partial against
/// the others, in cents.
const PITCH_JND_CENTS: f64 = 4.0;
const PARTIAL_JND_CENTS: f64 = 17.0;

const MATCH: Thresholds = Thresholds { level: 1.0, third: 2.0, p90: 3.0, env: 0.98 };
const CLOSE: Thresholds = Thresholds { level: 2.0, third: 4.0, p90: 6.0, env: 0.95 };

struct Thresholds {
    level: f64,
    third: f64,
    p90: f64,
    env: f64,
}

fn load(path: &str) -> Result<(Vec<Vec<f64>>, f64), Error> {
    let wav = |source| Error::Wav { path: path.to_owned(), source };
    let mut r = hound::WavReader::open(path).map_err(wav)?;
    let spec = r.spec();
    let ch = spec.channels as usize;
    let s: Vec<f64> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().map(|v| v.map(f64::from)).collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            let scale = 2f64.powi(spec.bits_per_sample as i32 - 1);
            r.samples::<i32>().map(|v| v.map(|x| x as f64 / scale)).collect::<Result<_, _>>()
        }
    }
    .map_err(wav)?;
    let mut out = vec![Vec::with_capacity(s.len() / ch); ch.min(2)];
    for f in s.chunks(ch) {
        for (c, o) in out.iter_mut().enumerate() {
            o.push(f[c.min(ch - 1)]);
        }
    }
    if out.len() == 1 {
        out.push(out[0].clone());
    }
    Ok((out, spec.sample_rate as f64))
}

/// The two renders, two channels each and of one length.
struct Pair {
    ours: Vec<Vec<f64>>,
    trial: Vec<Vec<f64>>,
    rate: f64,
}

impl Pair {
    /// Reads both files and cuts them to the shorter. A render that blew up
    /// has no meaningful measures (its NaNs read as a perfect null): it is
    /// refused, with the time it went non-finite.
    fn load(ours: &str, trial: &str) -> Result<Self, Error> {
        let (mut a, rate) = load(ours)?;
        let (mut b, rb) = load(trial)?;
        if rate != rb {
            return Err(Error::Rates(rate, rb));
        }
        let len = a[0].len().min(b[0].len());
        a.iter_mut().chain(b.iter_mut()).for_each(|c| c.truncate(len));
        for (name, x) in [("ours", &a), ("trial", &b)] {
            if let Some(i) = x.iter().filter_map(|c| c.iter().position(|v| !v.is_finite())).min() {
                return Err(Error::NonFinite { name, seconds: i as f64 / rate });
            }
        }
        Ok(Pair { ours: a, trial: b, rate })
    }

    fn len(&self) -> usize {
        self.ours[0].len()
    }
}

fn envelope(x: &[Vec<f64>], hop: usize) -> Vec<f64> {
    (0..x[0].len() / hop)
        .map(|i| {
            let e: f64 = (i * hop..(i + 1) * hop).map(|k| (x[0][k] + x[1][k]).powi(2)).sum();
            db(e / hop as f64).max(-120.0)
        })
        .collect()
}

/// The lag in `lags` at which `x` and `y` correlate best, with that
/// correlation. A positive lag drops the start of `x`, a negative one the
/// start of `y`; `better(best so far, candidate)` says whether a candidate
/// takes over.
fn best_lag(
    x: &[f64],
    y: &[f64],
    lags: std::ops::RangeInclusive<i64>,
    better: impl Fn((i64, f64), (i64, f64)) -> bool,
) -> (i64, f64) {
    let mut best = (0i64, f64::MIN);
    for l in lags {
        let (p, q): (&[f64], &[f64]) = if l >= 0 { (&x[l as usize..], y) } else { (x, &y[(-l) as usize..]) };
        let c = (l, corr(p, q));
        if better(best, c) {
            best = c;
        }
    }
    best
}

/// The lag of ours' 10 ms envelope against the trial's (samples, + = late)
/// and the envelopes' correlation.
fn envelope_match(p: &Pair) -> (i64, f64) {
    let hop = (p.rate * 0.01) as usize;
    let (ea, eb) = (envelope(&p.ours, hop), envelope(&p.trial, hop));
    let lag = best_lag(&ea, &eb, -20..=20, |best, c| c.1 > best.1);
    (lag.0 * hop as i64, corr(&ea, &eb))
}

/// Overall RMS difference per channel (dB, ours - trial).
fn levels(p: &Pair) -> Vec<f64> {
    (0..2)
        .map(|c| db(p.ours[c].iter().map(|v| v * v).sum::<f64>()) - db(p.trial[c].iter().map(|v| v * v).sum::<f64>()))
        .collect()
}

/// Whole-file third-octave levels, ours - trial per channel (`None` more
/// than 70 dB under the trial's loudest band).
struct Thirds {
    centres: Vec<f64>,
    bands: Vec<Vec<Option<f64>>>,
    /// The largest |difference| from 31 Hz to 12.6 kHz.
    worst: f64,
}

/// The edges of the third-octave band around `centre`.
fn third(centre: f64) -> (f64, f64) {
    (centre * 2f64.powf(-1.0 / 6.0), centre * 2f64.powf(1.0 / 6.0))
}

fn thirds(p: &Pair, sp: &mut Spectra) -> Thirds {
    let n = 8192;
    let (a, b, rate) = (&p.ours, &p.trial, p.rate);
    let centres: Vec<f64> = (-16..=10).map(|k| 1000.0 * 2f64.powf(k as f64 / 3.0)).collect();
    let mut bands = vec![Vec::new(); 2];
    let mut worst = 0f64;
    if let Some(fc) = std::env::var("COMPARE_BAND").ok().and_then(|v| v.parse::<f64>().ok()) {
        let (lo, hi) = third(fc);
        for start in (0..p.len().saturating_sub(n - 1)).step_by(n) {
            let row: Vec<String> = (0..2)
                .map(|c| {
                    let x = db(band_power(&sp.welch(&a[c][start..start + n], n), rate, n, lo, hi));
                    let y = db(band_power(&sp.welch(&b[c][start..start + n], n), rate, n, lo, hi));
                    format!("{x:7.1} {y:7.1} {:+5.1}", x - y)
                })
                .collect();
            eprintln!("{:6.2} | {}", start as f64 / rate, row.join(" | "));
        }
    }
    for c in 0..2 {
        let (pa, pb) = (sp.welch(&a[c], n), sp.welch(&b[c], n));
        let lv: Vec<(f64, f64)> = centres
            .iter()
            .map(|&f| {
                let (lo, hi) = third(f);
                (db(band_power(&pa, rate, n, lo, hi)), db(band_power(&pb, rate, n, lo, hi)))
            })
            .collect();
        let top = lv.iter().map(|v| v.1).fold(f64::MIN, f64::max);
        for (f, (x, y)) in centres.iter().zip(lv) {
            let d = if y > top - 70.0 { Some(x - y) } else { None };
            if let Some(d) = d
                && (31.0..=12600.0).contains(f)
            {
                worst = worst.max(d.abs());
            }
            bands[c].push(d);
        }
    }
    Thirds { centres, bands, worst }
}

/// |ours - trial| of every octave band in 0.5 s windows where the trial's
/// band is within 60 dB of its loudest (`COMPARE_WINDOWS=DB` prints those
/// above DB on stderr).
fn windows(p: &Pair, sp: &mut Spectra) -> Vec<f64> {
    let (a, b, rate) = (&p.ours, &p.trial, p.rate);
    let wn = 4096;
    let win = (rate * 0.5) as usize;
    let octaves: Vec<f64> = (0..10).map(|k| 31.25 * 2f64.powi(k)).collect();
    let mut wa = Vec::new();
    for c in 0..2 {
        let mut grid: Vec<Vec<(f64, f64)>> = Vec::new();
        for s in (0..p.len().saturating_sub(win)).step_by(win) {
            let (pa, pb) = (sp.welch(&a[c][s..s + win], wn), sp.welch(&b[c][s..s + win], wn));
            grid.push(
                octaves
                    .iter()
                    .map(|f| {
                        (
                            db(band_power(&pa, rate, wn, f / 2f64.sqrt(), f * 2f64.sqrt())),
                            db(band_power(&pb, rate, wn, f / 2f64.sqrt(), f * 2f64.sqrt())),
                        )
                    })
                    .collect(),
            );
        }
        let shown = std::env::var("COMPARE_WINDOWS").ok().and_then(|v| v.parse::<f64>().ok());
        for k in 0..octaves.len() {
            let top = grid.iter().map(|w| w[k].1).fold(f64::MIN, f64::max);
            for (j, w) in grid.iter().enumerate() {
                if w[k].1 > top - 60.0 {
                    wa.push((w[k].0 - w[k].1).abs());
                    if shown.is_some_and(|t| (w[k].0 - w[k].1).abs() > t) {
                        eprintln!(
                            "ch{c} {:5.2}s {:6.0} Hz  ours {:7.1} trial {:7.1} ({:+5.1}, {:+5.1} below the band's loudest)",
                            (j * win) as f64 / rate,
                            octaves[k],
                            w[k].0,
                            w[k].1,
                            w[k].0 - w[k].1,
                            w[k].1 - top
                        );
                    }
                }
            }
        }
    }
    wa
}

/// The `audible` field: the renders in step, then heard. Ours may start a
/// few milliseconds early or late, which nobody hears; the step is found on
/// 1 ms envelopes, within 30 ms. `cents` is the partials' frequency
/// difference (median, worst) when there is a MIDI file.
/// Seconds of what precedes a part of the test that its score hears first
/// and does not count ([`hearing::measure_from`]).
const SECTION_LEAD_S: f64 = 0.5;

fn audible(p: &Pair, cents: Option<(f64, f64)>, sections: &[(f64, String)]) -> String {
    let (a, b, rate) = (&p.ours, &p.trial, p.rate);
    let fine = ((rate * 0.001) as usize).max(1);
    let (fa, fb) = (envelope(a, fine), envelope(b, fine));
    let best = best_lag(&fa, &fb, -30..=30, |best, c| {
        c.1 > best.1 + 1e-9 || (c.1 > best.1 - 1e-9 && c.0.abs() < best.0.abs())
    });
    let shift = best.0 * fine as i64;
    let cut = |x: &[Vec<f64>], from: usize| x.iter().map(|c| c[from.min(c.len())..].to_vec()).collect::<Vec<_>>();
    let (mut ha, mut hb) =
        if shift >= 0 { (cut(a, shift as usize), cut(b, 0)) } else { (cut(a, 0), cut(b, (-shift) as usize)) };
    let heard_len = ha[0].len().min(hb[0].len());
    ha.iter_mut().chain(hb.iter_mut()).for_each(|c| c.truncate(heard_len));
    let mut sp = Spectra::new();
    let heard = hearing::measure(&ha, &hb, rate, &mut sp);
    // Each part of the test on its own, as long as it lasts, heard after a
    // lead-in of what precedes it.
    let parts: Vec<String> = sections
        .iter()
        .enumerate()
        .filter_map(|(i, (start, name))| {
            let end = sections.get(i + 1).map_or(heard_len, |next| (next.0 * rate) as usize).min(heard_len);
            let start = ((start * rate) as usize).min(end);
            let lead = start.saturating_sub((SECTION_LEAD_S * rate) as usize);
            let slice = |x: &[Vec<f64>]| x.iter().map(|c| c[lead..end].to_vec()).collect::<Vec<_>>();
            (end - start > (0.5 * rate) as usize).then(|| {
                let from = (start - lead) as f64 / rate;
                let h = hearing::measure_from(&slice(&ha), &slice(&hb), rate, &mut sp, from);
                format!("\"{name}\":{:.2}", h.score)
            })
        })
        .collect();
    let pitch = cents.map(|(median, worst)| (median / PITCH_JND_CENTS).max(worst / PARTIAL_JND_CENTS));
    let score = heard.score.max(pitch.unwrap_or(0.0));
    format!(
        "\"audible\":{{\"score\":{score:.2},\"verdict\":\"{}\",\"loudness\":{:.2},\"level\":{:.2},\"onset\":{:.2},\"stereo\":{:.2},\"balance\":{:.2},\"itd\":{:.2},\"tuning\":{:.2},\"pitch\":{},\"typical\":{:.2},\"at\":{:.2},\"hz\":{:.0},\"sections\":{{{}}}}}",
        if score <= SAME {
            "same"
        } else if score <= BORDERLINE {
            "borderline"
        } else {
            "audible"
        },
        heard.loudness,
        heard.level,
        heard.onset,
        heard.stereo,
        heard.balance,
        heard.itd,
        heard.tuning,
        pitch.map_or("null".to_string(), |p| format!("{p:.2}")),
        heard.typical,
        heard.at,
        heard.hz,
        parts.join(",")
    )
}

fn run() -> Result<(), Error> {
    let args = Args::from_env();
    let files = args.positional(&["--midi", "--sections"]);
    let [ours, trial, ..] = files.as_slice() else {
        return Err(Error::Usage);
    };
    let pair = Pair::load(ours, trial)?;
    let (a, b, rate) = (&pair.ours, &pair.trial, pair.rate);
    let notes = args.value("--midi").map(|m| midi::notes(&m)).transpose()?;
    let null = null_test(a, b, rate, notes.as_deref());
    let (lag, env) = envelope_match(&pair);
    let level = levels(&pair);
    let mut sp = Spectra::new();
    let thirds = thirds(&pair, &mut sp);
    let wa = windows(&pair, &mut sp);
    let (median, p90) = (percentile(wa.clone(), 0.5), percentile(wa, 0.9));
    let worst_level = level.iter().fold(0f64, |m, v| m.max(v.abs()));
    let pass = |t: &Thresholds| worst_level <= t.level && thirds.worst <= t.third && p90 <= t.p90 && env >= t.env;
    let verdict = if pass(&MATCH) {
        "match"
    } else if pass(&CLOSE) {
        "close"
    } else {
        "off"
    };
    let (extra, cents) = match &notes {
        Some(n) => {
            let (text, cents) = listening(a, b, rate, n);
            (format!(",{text}"), Some(cents))
        }
        None => (String::new(), None),
    };
    let sections = args.value("--sections").map(|f| read_sections(&f)).transpose()?.unwrap_or_default();
    let audible = audible(&pair, cents, &sections);
    let fmt = |v: &[Option<f64>]| {
        v.iter().map(|d| d.map_or("null".to_string(), |d| format!("{d:.2}"))).collect::<Vec<_>>().join(",")
    };
    println!(
        "{{\"verdict\":\"{verdict}\",\"level\":[{:.2},{:.2}],\"worst_third\":{:.2},\"window_median\":{median:.2},\"window_p90\":{p90:.2},\"envelope\":{env:.4},\"lag\":{lag},{audible},{null},\"third_centres\":[{}],\"thirds\":[[{}],[{}]]{extra}}}",
        level[0],
        level[1],
        thirds.worst,
        thirds.centres.iter().map(|f| format!("{f:.0}")).collect::<Vec<_>>().join(","),
        fmt(&thirds.bands[0]),
        fmt(&thirds.bands[1])
    );
    Ok(())
}

/// The parts of a test MIDI file: per line, the start (s), a tab, the name.
fn read_sections(path: &str) -> Result<Vec<(f64, String)>, Error> {
    let text = std::fs::read_to_string(path).map_err(|e| Error::Sections(format!("{path}: {e}")))?;
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let (t, name) = l.split_once('\t').ok_or_else(|| Error::Sections(format!("{path}: {l}")))?;
            let t = t.parse().map_err(|_| Error::Sections(format!("{path}: {l}")))?;
            Ok((t, name.to_string()))
        })
        .collect()
}

/// The `null` field (see the module notes).
fn null_test(a: &[Vec<f64>], b: &[Vec<f64>], rate: f64, notes: Option<&[midi::Note]>) -> String {
    let (mut exact, mut total, mut max) = (0usize, 0usize, 0f64);
    let (mut first, mut first_1e5) = (usize::MAX, usize::MAX);
    let mut ratio = [0.0; 2];
    for c in 0..2 {
        let (mut res, mut sig) = (0.0, 0.0);
        for (i, (x, y)) in a[c].iter().zip(&b[c]).enumerate() {
            let d = (x - y).abs();
            res += d * d;
            sig += y * y;
            total += 1;
            if x.to_bits() == y.to_bits() {
                exact += 1;
            } else {
                first = first.min(i);
            }
            if d > 1e-5 {
                first_1e5 = first_1e5.min(i);
            }
            max = max.max(d);
        }
        ratio[c] = if res == 0.0 { f64::NEG_INFINITY } else { db(res) - db(sig) };
    }
    let at = |i: usize| if i == usize::MAX { "null".to_string() } else { format!("{:.6}", i as f64 / rate) };
    let dbs = |v: f64| if v.is_finite() { format!("{v:.1}") } else { "null".to_string() };
    let phases = notes.map_or(String::new(), |notes| {
        // 0 attack, 1 sustain, 2 release; attack wins over release.
        let len = a[0].len();
        let mut phase = vec![1u8; len];
        let span = |t0: f64, d: f64| ((t0 * rate) as usize).min(len)..(((t0 + d) * rate) as usize).min(len);
        for n in notes {
            phase[span(n.off, 0.3)].iter_mut().for_each(|p| *p = 2);
        }
        for n in notes {
            phase[span(n.on, 0.05)].iter_mut().for_each(|p| *p = 0);
        }
        let (mut res, mut sig) = ([0.0; 3], [0.0; 3]);
        for c in 0..2 {
            for (i, (x, y)) in a[c].iter().zip(&b[c]).enumerate() {
                res[phase[i] as usize] += (x - y) * (x - y);
                sig[phase[i] as usize] += y * y;
            }
        }
        let p = |k: usize| {
            if sig[k] == 0.0 || res[k] == 0.0 { "null".to_string() } else { format!("{:.1}", db(res[k]) - db(sig[k])) }
        };
        format!(",\"phases\":{{\"attack\":{},\"sustain\":{},\"release\":{}}}", p(0), p(1), p(2))
    });
    format!(
        "\"null\":{{\"db\":[{},{}],\"exact\":{:.6},\"max\":{:e},\"first\":{},\"first_1e5\":{}{phases}}}",
        dbs(ratio[0]),
        dbs(ratio[1]),
        exact as f64 / total.max(1) as f64,
        max,
        at(first),
        at(first_1e5)
    )
}

/// The `partials`, `attack` and `stereo` fields (see the module notes).
/// With them, the partials' frequency difference in cents: (median, worst).
fn listening(a: &[Vec<f64>], b: &[Vec<f64>], rate: f64, notes: &[midi::Note]) -> (String, (f64, f64)) {
    let detail = std::env::var_os("COMPARE_DETAIL").is_some();
    let mut sp = Spectra::new();
    let pair = |v: (f64, f64)| format!("[{:.2},{:.2}]", v.0, v.1);
    let all: Vec<partials::Partial> =
        partials::measure(a, b, rate, notes, &mut sp).into_iter().filter(|p| p.rel > -40.0).collect();
    let missing: Vec<&partials::Partial> = all.iter().filter(|p| p.missing).collect();
    let ps: Vec<&partials::Partial> = all.iter().filter(|p| !p.missing).collect();
    if detail {
        eprintln!("key  k     Hz   cents  level  early(ours/trial)  late(ours/trial)  beat Hz/dB (ours | trial)");
        for p in &missing {
            eprintln!("{:3} {:2} {:7.1}  missing in ours", p.key, p.k, p.freq);
        }
        for p in &ps {
            let late = p.late.map_or("      -       ".into(), |l| format!("{:6.1}/{:6.1}", l.0, l.1));
            eprintln!(
                "{:3} {:2} {:7.1} {:+6.1} {:+6.2}  {:6.1}/{:6.1}   {late}   {:4.1}/{:4.1} | {:4.1}/{:4.1}",
                p.key,
                p.k,
                p.freq,
                p.cents,
                p.level,
                p.early.0,
                p.early.1,
                p.beat.0.0,
                p.beat.0.1,
                p.beat.1.0,
                p.beat.1.1
            );
        }
    }
    let beating: Vec<&&partials::Partial> = ps.iter().filter(|p| p.beat.1.1 >= 1.0).collect();
    let mut keys: Vec<u8> = all.iter().map(|p| p.key).collect();
    keys.dedup();
    let partials = format!(
        "\"partials\":{{\"notes\":{},\"count\":{},\"missing\":{},\"cents\":{},\"level\":{},\"early\":{},\"late\":{},\"beating\":{},\"beat_hz\":{},\"beat_depth\":{}}}",
        keys.len(),
        ps.len(),
        missing.len(),
        pair(spread(&ps.iter().map(|p| p.cents).collect::<Vec<_>>())),
        pair(spread(&ps.iter().map(|p| p.level).collect::<Vec<_>>())),
        pair(spread(&ps.iter().map(|p| p.early.0 - p.early.1).collect::<Vec<_>>())),
        pair(spread(&ps.iter().filter_map(|p| p.late.map(|l| l.0 - l.1)).collect::<Vec<_>>())),
        beating.len(),
        pair(spread(&beating.iter().map(|p| p.beat.0.0 - p.beat.1.0).collect::<Vec<_>>())),
        pair(spread(&beating.iter().map(|p| p.beat.0.1 - p.beat.1.1).collect::<Vec<_>>())),
    );
    let at = attack::measure(a, b, rate, notes, &mut sp);
    if detail {
        eprintln!("onset s   corr  env dB  shift ms  octaves 125..16k (ours - trial)");
        for x in &at {
            let o: Vec<String> = x.octaves.iter().map(|v| v.map_or("    -".into(), |d| format!("{d:+5.1}"))).collect();
            eprintln!("{:7.3} {:6.3} {:6.1} {:+8.0}  {}", x.at, x.corr, x.env_db, x.shift_ms, o.join(" "));
        }
    }
    let corrs: Vec<f64> = at.iter().map(|x| x.corr).collect();
    let corr = (percentile(corrs.clone(), 0.5), percentile(corrs, 0.0));
    let attack = format!(
        "\"attack\":{{\"onsets\":{},\"corr\":[{:.3},{:.3}],\"env_db\":{},\"shift_ms\":{:.0},\"octave_db\":{}}}",
        at.len(),
        corr.0,
        corr.1,
        pair(spread(&at.iter().map(|x| x.env_db).collect::<Vec<_>>())),
        spread(&at.iter().map(|x| x.shift_ms).collect::<Vec<_>>()).1,
        pair(spread(&at.iter().flat_map(|x| x.octaves.iter().flatten().copied()).collect::<Vec<_>>())),
    );
    let st = stereo::measure(a, b, rate, &mut sp);
    if detail {
        eprintln!("band Hz   coherence (ours/trial)   L-R dB (ours/trial)   lag (ours/trial)");
        for x in &st {
            let l = x.lag.map_or("".into(), |l| format!("{:+4.0}/{:+4.0}", l.0, l.1));
            eprintln!(
                "{:7.0}   {:.3}/{:.3}   {:+6.2}/{:+6.2}   {l}",
                x.centre, x.coherence.0, x.coherence.1, x.ild.0, x.ild.1
            );
        }
    }
    let stereo = format!(
        "\"stereo\":{{\"bands\":{},\"coherence\":{},\"ild\":{},\"lag\":{:.0}}}",
        st.len(),
        pair(spread(&st.iter().map(|x| x.coherence.0 - x.coherence.1).collect::<Vec<_>>())),
        pair(spread(&st.iter().map(|x| x.ild.0 - x.ild.1).collect::<Vec<_>>())),
        spread(&st.iter().filter_map(|x| x.lag.map(|l| l.0 - l.1)).collect::<Vec<_>>()).1,
    );
    (format!("{partials},{attack},{stereo}"), spread(&ps.iter().map(|p| p.cents).collect::<Vec<_>>()))
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
