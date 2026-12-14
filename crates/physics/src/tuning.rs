//! Note tuning for the default (scale-file, mode 0) path: key frequencies
//! from a scale in cents, the diapason normalization and the stretch step,
//! all with the host `exp2f`.

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    /// Unused (the host exp2f has no failure); kept for callers.
    #[error("out of range")]
    OutOfRange,
    #[error("invalid scale")]
    InvalidScale,
    #[error("a key maps to no scale degree")]
    UnmappedDegree,
}

/// The host's `exp2f`, as every tuning step calls it.
///
/// # Errors
///
/// Never: the host `exp2f` has no failure, so [`Error::OutOfRange`] is unused and kept for
/// callers.
pub fn exp2f(x: f32) -> Result<f32, Error> {
    Ok(x.exp2())
}

/// Scale table: entry i holds the cents of the scale
/// degree that keyboard-map slot i points to (degree 0 is 0 cents, degree
/// d > 0 is cents[d - 1]); the period is the last cents value.
#[derive(Debug, Clone)]
pub struct Scale {
    entries: Vec<(f32, i32)>,
    period: f32,
    base_key: i32,
    reverse: bool,
}

impl Scale {
    /// `mapping` is the keyboard map (an empty map becomes 0..cents.len()).
    /// Unmapped slots (-1) are interpolated by the source and rejected here.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidScale`] for no cents, no keyboard map, or a cents value that is not
    /// finite. [`Error::UnmappedDegree`] for a map slot that is -1 or past the cents.
    pub fn new(cents: &[f32], mapping: &[i32], base_key: i32, reverse: bool) -> Result<Self, Error> {
        let Some(&period) = cents.last() else { return Err(Error::InvalidScale) };
        if mapping.is_empty() || cents.iter().any(|c| !c.is_finite()) {
            return Err(Error::InvalidScale);
        }
        let mut entries = Vec::with_capacity(mapping.len());
        for &slot in mapping {
            if slot < 0 || slot as usize >= cents.len() {
                return Err(Error::UnmappedDegree);
            }
            let value = if slot == 0 { 0.0 } else { cents[slot as usize - 1] };
            entries.push((value, slot));
        }
        Ok(Self { entries, period, base_key, reverse })
    }

    /// Floored octave/slot split (`div` with the remainder corrected).
    fn split(&self, key: i32) -> (i32, usize) {
        let n = self.entries.len() as i32;
        let offset = if self.reverse { self.base_key - key } else { key - self.base_key };
        let (mut octave, mut slot) = (offset / n, offset % n);
        if slot < 0 {
            octave -= 1;
            slot += n;
        }
        (octave, slot as usize)
    }

    /// Cents of `key` relative to the base key, in f32.
    pub fn cents(&self, key: i32) -> f32 {
        let (octave, slot) = self.split(key);
        octave as f32 * self.period + self.entries[slot].0
    }

    /// Scale degree of `key`.
    pub fn degree(&self, key: i32) -> i32 {
        self.entries[self.split(key).1].1
    }
}

/// Note frequency (mode 0): the scale's degree-0 frequency is
/// `exp2f(cents(reference_key) / -1200) * reference_frequency`; each key is
/// `that * exp2f(cents(key) / 1200)`. Keys whose frequency falls outside
/// [4.087899, 13288.748] (float literals) get no descriptor.
///
/// # Errors
///
/// Never in practice: only [`exp2f`] can fail, and it does not.
pub fn key_frequency(
    scale: &Scale,
    reference_key: i32,
    reference_frequency: f32,
    key: i32,
) -> Result<Option<f32>, Error> {
    let cents_per_octave = 1.2e3_f32;
    let base = reference_frequency * exp2f(scale.cents(reference_key) / -cents_per_octave)?;
    let frequency = base * exp2f(scale.cents(key) / cents_per_octave)?;
    let (low, high) = (4.087899_f32, 13288.748_f32);
    Ok((low <= frequency && frequency <= high).then_some(frequency))
}

/// Normalization: every record frequency is multiplied by
/// `(float)(config * (double)(diapason / frequency_at_reference_key))`.
/// `config` is a protected value, read as 1.
pub fn diapason_factor(diapason: f32, reference_record_frequency: f32, config: f64) -> f32 {
    (config * (diapason / reference_record_frequency) as f64) as f32
}

/// Stretched fundamental = `exp2f(stretch(pitch) / 1200) * frequency`.
///
/// # Errors
///
/// Never in practice: only [`exp2f`] can fail, and it does not.
pub fn stretched_fundamental(stretch_cents: f32, frequency: f32) -> Result<f32, Error> {
    Ok(exp2f(stretch_cents / 1.2e3_f32)? * frequency)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp2f_is_the_host_exp2f() {
        for i in -12_800..=12_800 {
            let x = i as f32 * 0.01;
            assert_eq!(exp2f(x).unwrap().to_bits(), x.exp2().to_bits());
        }
    }

    fn twelve_tet() -> Scale {
        let cents: Vec<f32> = (1..=12).map(|i| i as f32 * 100.).collect();
        Scale::new(&cents, &(0..12).collect::<Vec<_>>(), 60, false).unwrap()
    }

    #[test]
    fn scale_lookup_floors_negative_offsets() {
        let s = twelve_tet();
        assert_eq!(s.cents(60), 0.);
        assert_eq!(s.cents(69), 900.);
        assert_eq!(s.cents(59), -100.);
        assert_eq!(s.cents(21), -3900.);
        assert_eq!(s.degree(48), 0);
        assert_eq!(s.degree(47), 11);
        let r = Scale::new(&[100., 1200.], &[0, 1], 60, true).unwrap();
        assert_eq!(r.cents(61), -1100.);
        assert!(Scale::new(&[100.], &[2], 60, false).is_err());
    }

    #[test]
    fn default_scale_is_equal_tempered_at_440() {
        let s = twelve_tet();
        for key in 21..=108 {
            let f = key_frequency(&s, 69, 440., key).unwrap().unwrap() as f64;
            let e = 440. * 2f64.powf((key - 69) as f64 / 12.);
            assert!(((f - e) / e).abs() < 3e-7, "{key}: {f} {e}");
        }
        let a4 = key_frequency(&s, 69, 440., 69).unwrap().unwrap();
        // f32 rounding leaves A4 one ulp low; the normalization rescales it.
        assert_eq!(a4, f32::from_bits(440f32.to_bits() - 1));
        let factor = diapason_factor(440., a4, 1.0);
        assert!(factor > 1.0 && factor < 1.000_001);
        let normalized = factor * a4;
        assert!((normalized - 440.).abs() <= 440f32 * f32::EPSILON);
        assert_eq!(stretched_fundamental(0., normalized).unwrap(), normalized);
        // Out-of-range frequencies produce no descriptor.
        assert!(key_frequency(&s, 69, 440., 0).unwrap().is_some());
        assert_eq!(key_frequency(&s, 69, 440., 200).unwrap(), None);
    }
}
