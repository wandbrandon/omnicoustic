//! The voice equalizer of kind-5 models, run on the first plane's bus right
//! after the pickup chain's preamp.
//!
//! On these models (the MKII) the preset's spectrum profile (dB per
//! partial) does not shape the timbre directly; it becomes one peaking band
//! per non-zero entry i, for the first min(32, profile, rows) rows of the
//! mode table: at row i's frequency f, the gain clamped to ±20 dB, and a
//! bandwidth of 0.4·f₀/f octave (f₀ = row 0) turned into a Q by the
//! cookbook's digital bandwidth relation 1/Q = 2·sinh(ln 2/2 · w/sin w ·
//! bw), w = π·f/(fs/2). High keys have few rows, so no band reaches
//! Nyquist. Example (MKII Dogs EP, profile 5.64 / 0 / 1.8 dB) at C2 … C5:
//! two bands, at f₀ with Q 3.5952 … 3.5924 and at 3·f₀ with Q 10.816 …
//! 10.740.
use effects::eq::{BandKind, BandSpec, EqSpec};

/// The most bands made.
const MAX_BANDS: usize = 32;

/// The Q of the band at row frequency `f` (the arithmetic order, double then
/// float, is part of the match).
fn q(f: f32, f0: f32, sample_rate: f32) -> f32 {
    let w = ((std::f64::consts::PI * f as f64) / (sample_rate * 0.5) as f64) as f32;
    let x = (w * 0.3465736_f32) / w.sin();
    let bw = (((f0 / f) as f64) * 0.4) as f32;
    let s = (x * bw).sinh();
    1.0 / (s + s)
}

/// The equalizer for a note with spectrum profile `db` and mode-table row
/// frequencies `rows`, or `None` when no band is made.
pub(crate) fn spectrum_eq(db: &[f32], rows: &[f32], sample_rate: f32) -> Option<EqSpec> {
    let f0 = *rows.first()?;
    let bands: Vec<BandSpec> = db
        .iter()
        .zip(rows)
        .take(MAX_BANDS)
        .filter(|(g, _)| **g != 0.0)
        .map(|(&g, &f)| BandSpec::new(BandKind::Peak, f, g.clamp(-20.0, 20.0), q(f, f0, sample_rate)))
        .collect();
    (!bands.is_empty()).then_some(EqSpec { master_gain: 1.0, bands, zero_gain_without_gain_control: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_match_the_trial_captures() {
        // MKII Dogs EP at C5 (f0 523.38 Hz) and C2 (65.21 Hz), 48 kHz.
        let rows = |f0: f32| [f0, 2.0 * f0, 3.0 * f0];
        let e = spectrum_eq(&[5.64, 0.0, 1.8], &rows(523.381_35), 48000.0).unwrap();
        assert_eq!(e.bands.len(), 2);
        assert!((e.bands[0].q - 3.592_380_8).abs() < 3e-4);
        assert!((e.bands[1].q - 10.740_317).abs() < 3e-3);
        let e = spectrum_eq(&[5.64, 0.0, 1.8], &rows(65.207_12), 48000.0).unwrap();
        assert!((e.bands[0].q - 3.595_167).abs() < 3e-4);
        assert!((e.bands[1].q - 10.815_642).abs() < 3e-3);
        assert!(spectrum_eq(&[0.0, 0.0], &rows(261.0), 48000.0).is_none());
        // One band per row: a profile longer than the rows stops at them.
        assert_eq!(spectrum_eq(&[3.0; 8], &rows(3136.0), 48000.0).unwrap().bands.len(), 3);
        assert_eq!(spectrum_eq(&[30.0], &rows(261.0), 48000.0).unwrap().bands[0].gain_db, 20.0);
    }
}
