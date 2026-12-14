//! Tempo sync: a mode selects a note value, giving an LFO or delay rate.
//!
//! A mode `m` in 1..=30 encodes a note value:
//! `k = m - 1`, `beats = 2^(k/3) / 16`. Then `k % 3 == 2` multiplies by
//! 1.5 (dotted) and `k % 3 == 0` multiplies by 2/3 (triplet).
//! The result is `rate_hz = tempo / 60 * beats`. Other modes (0 among
//! them) are no sync.

/// One of the 30 note values a synced effect follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteValue(u32);

impl NoteValue {
    /// The note value of a stored mode, or `None` (no sync).
    pub fn from_mode(mode: i32) -> Option<NoteValue> {
        let k = mode.wrapping_sub(1) as u32;
        (k < 30).then_some(NoteValue(k))
    }

    /// Rate in Hz at `tempo_bpm`.
    pub fn rate(self, tempo_bpm: f32) -> f32 {
        let k = self.0;
        let mut beats = (1u32 << (k / 3)) as f32 / 16.0;
        let r = k % 3;
        if r == 2 {
            beats *= 1.5;
        }
        if r == 0 {
            beats *= 0.6666667_f32;
        }
        (tempo_bpm / 60.0) * beats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates() {
        let rate = |m: i32, t: f32| NoteValue::from_mode(m).map(|v| v.rate(t));
        assert_eq!(rate(0, 120.0), None);
        assert!(rate(1, 60.0).is_some() && rate(30, 60.0).is_some() && rate(31, 60.0).is_none());
        // m=2 -> k=1 -> 1/16 of a beat per second at 60 bpm.
        assert!((rate(2, 60.0).unwrap() - 0.0625).abs() < 1e-7);
        assert!((rate(3, 60.0).unwrap() - 0.09375).abs() < 1e-7);
    }
}
