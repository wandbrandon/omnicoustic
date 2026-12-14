//! The attack of every onset: the first 50 ms after each note-on (notes
//! starting within 5 ms count as one onset), where hammer contact and the
//! start of the pitch glide sit and whole-file averages see little. Onsets
//! the trial plays more than 40 dB below its loudest are left out (keys
//! outside an instrument's range).
use crate::analysis::{Spectra, corr, db};
use crate::midi::Note;

/// One onset, ours against the trial's.
pub(crate) struct Attack {
    pub at: f64,
    /// Correlation of the 1 ms dB envelopes over -5…+50 ms (where the
    /// trial's is within 40 dB of its peak).
    pub corr: f64,
    /// Largest envelope difference there, dB.
    pub env_db: f64,
    /// When each envelope first comes within 20 dB of its peak, ours − trial (ms).
    pub shift_ms: f64,
    /// Octave levels 125 Hz–16 kHz over 0–50 ms, ours − trial (None where
    /// the trial's band is more than 40 dB below its loudest).
    pub octaves: Vec<Option<f64>>,
}

pub(crate) const OCTAVES: [f64; 8] = [125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];

pub(crate) fn measure(a: &[Vec<f64>], b: &[Vec<f64>], rate: f64, notes: &[Note], sp: &mut Spectra) -> Vec<Attack> {
    let mut onsets: Vec<f64> = Vec::new();
    for n in notes {
        if onsets.last().is_none_or(|&t| n.on - t > 0.005) {
            onsets.push(n.on);
        }
    }
    let ms = (rate * 0.001) as usize;
    let len = a[0].len();
    let measured: Vec<(Attack, f64)> = onsets
        .into_iter()
        .filter_map(|t| {
            let s0 = ((t - 0.005) * rate).max(0.0) as usize;
            let s1 = ((t + 0.05) * rate) as usize;
            if s1 > len {
                return None;
            }
            let env = |x: &[Vec<f64>]| -> Vec<f64> {
                (s0..s1)
                    .step_by(ms)
                    .map(|s| {
                        db(x.iter().map(|c| c[s..(s + ms).min(len)].iter().map(|v| v * v).sum::<f64>()).sum::<f64>()
                            / ms as f64)
                    })
                    .collect()
            };
            let (ea, eb) = (env(a), env(b));
            let pk = |e: &[f64]| e.iter().copied().fold(f64::MIN, f64::max);
            let (pa, pb) = (pk(&ea), pk(&eb));
            let idx: Vec<usize> = (0..eb.len()).filter(|&i| eb[i] > pb - 40.0).collect();
            let (x, y): (Vec<f64>, Vec<f64>) = idx.iter().map(|&i| (ea[i], eb[i])).unzip();
            let rise = |e: &[f64], p: f64| e.iter().position(|v| *v > p - 20.0).unwrap_or(0) as f64;
            let on = (t * rate) as usize;
            let seg = (0.05 * rate) as usize;
            let (qa, qb) = (sp.power(a, on, seg, 8192), sp.power(b, on, seg, 8192));
            let bin = rate / 8192.0;
            let band = |p: &[f64], f: f64| {
                let (lo, hi) = (
                    ((f / 2f64.sqrt()) / bin).ceil() as usize,
                    (((f * 2f64.sqrt()) / bin).floor() as usize).min(p.len() - 1),
                );
                db((lo..=hi).map(|k| p[k]).sum())
            };
            let lb: Vec<f64> = OCTAVES.iter().map(|&f| band(&qb, f)).collect();
            let top = lb.iter().copied().fold(f64::MIN, f64::max);
            Some((
                Attack {
                    at: t,
                    corr: corr(&x, &y),
                    env_db: x.iter().zip(&y).map(|(p, q)| (p - q).abs()).fold(0.0, f64::max),
                    shift_ms: rise(&ea, pa) - rise(&eb, pb),
                    octaves: OCTAVES
                        .iter()
                        .zip(&lb)
                        .map(|(&f, &l)| (l > top - 40.0 && f < rate * 0.45).then(|| band(&qa, f) - l))
                        .collect(),
                },
                pb,
            ))
        })
        .collect();
    let loudest = measured.iter().map(|m| m.1).fold(f64::MIN, f64::max);
    measured.into_iter().filter(|m| m.1 > loudest - 40.0).map(|m| m.0).collect()
}
