//! Blooming: energy moved between a struck note's partials over time
//! (steelpans, Vintage Reeds, Syngular, the H. Ruckers II harpsichord).
//!
//! Every 64-frame block of a voice:
//! * the governor sets B, the envelope at `count · time_scale` (count =
//!   samples rendered, time_scale = 1 / (rate · inertia), the inertia drawn
//!   per strike), times (1 − a fade term, 0 in every trial run);
//! * the coefficient builder adds B·b_m to each mode's damping, with the
//!   per-mode profile b_m, then a common δ that keeps the summed mode
//!   energy over the block what it was without the profile terms (the same
//!   fold as the damper coupling).
//!
//! The envelope and the profile are keyed model data: a list of envelope
//! curves over normalised time and a list of curves over the frequency
//! ratio f_m / f_ref, each list indexed by key. A key between two entries
//! mixes the two curves linearly by key; keys outside take the end entries.
//! b_m = s · P(f_m / f_ref) with s the blooming energy times a per-key curve
//! at the strike value, over the inertia, and f_ref the reference row's
//! frequency.
//!
//! Once `count` reaches the envelope's last knot (keyed the same way) times
//! the inertia, B is held, and from the first block with
//! (high − low)·q < high + δ (δ of the previous block) it falls by
//! 6000 dB/s. Here q = min(fma(c1 · strike, energy, c0), 0.98), with the
//! strike value after the velocity curve and (c0, c1) a model curve at the
//! key ((0, 0.7) in most models, (0, 0.4) for the Steel Drum's C4..C5).
//! `low` and `high` are the profile's smallest and largest b_m times the
//! envelope's value at its last knot (swapped when that is negative), and
//! the first δ is −high: a constant envelope (Steel Drum) holds until its
//! energy has moved, an envelope ending at 0 (Spacedrum) until δ turns
//! positive.

use dsp::math::db_to_gain;
use library::{Boundary, Curve};

/// Two neighbouring entries of a keyed curve list and the key's weight.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyedCurve {
    pub low: Curve,
    pub high: Curve,
    pub weight: f32,
}

impl KeyedCurve {
    /// The entries bracketing `key` (`keys` ascending, one per curve).
    pub fn at(keys: &[f32], curves: &[Curve], key: f32) -> Option<Self> {
        let n = keys.len().min(curves.len());
        if n == 0 {
            return None;
        }
        if n == 1 || key <= keys[0] {
            return Some(Self { low: curves[0].clone(), high: curves[0].clone(), weight: 0.0 });
        }
        if key >= keys[n - 1] {
            return Some(Self { low: curves[n - 1].clone(), high: curves[n - 1].clone(), weight: 0.0 });
        }
        let mut j = 0;
        while keys[j + 1] < key {
            j += 1;
        }
        let w = (key - keys[j]) / (keys[j + 1] - keys[j]);
        Some(Self { low: curves[j].clone(), high: curves[j + 1].clone(), weight: w })
    }

    pub fn eval(&self, x: f32) -> f32 {
        let a = self.low.at_divided(x, Boundary::Clamp);
        if self.weight == 0.0 {
            return a;
        }
        a * (1.0 - self.weight) + self.high.at_divided(x, Boundary::Clamp) * self.weight
    }

    pub fn last_knot(&self) -> f32 {
        let last = |c: &Curve| c.knots.last().copied().unwrap_or(0.0);
        last(&self.low) * (1.0 - self.weight) + last(&self.high) * self.weight
    }
}

/// A key's blooming data.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyBlooming {
    pub envelope: KeyedCurve,
    pub profile: KeyedCurve,
}

/// Envelope state of one voice.
#[derive(Debug, Clone, PartialEq)]
pub struct Envelope {
    curve: KeyedCurve,
    /// 1 / (rate · inertia).
    time_scale: f32,
    /// Samples after which the value is held.
    end: f32,
    phase: Phase,
    value: f32,
    /// The profile's extremes scaled by the tail value, and q.
    low: f32,
    high: f32,
    fade_factor: f32,
}

/// Where an envelope is: following its curve, holding the curve's last
/// value once past its end, then falling once the voice has decayed far
/// enough.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Following,
    Holding,
    Falling,
}

/// The fall once the envelope has ended, dB per second.
const FALL_DB_PER_SECOND: f32 = 6000.0;

impl Envelope {
    /// `profile` is the voice's b_m, `fade_factor` is q.
    pub fn new(curve: KeyedCurve, inertia: f32, sample_rate: f32, profile: &[f32], fade_factor: f32) -> Self {
        let time_scale = 1.0 / (sample_rate * inertia);
        let last = curve.last_knot();
        let end = last / time_scale;
        let (min, max) = profile.iter().fold((1e6f32, -1e6f32), |(a, b), &x| (a.min(x), b.max(x)));
        let tail = curve.eval(last);
        let (low, high) = if min * tail <= max * tail { (min * tail, max * tail) } else { (max * tail, min * tail) };
        Self { curve, time_scale, end, phase: Phase::Following, value: 0.0, low, high, fade_factor }
    }

    /// δ before the first block.
    pub fn initial_delta(&self) -> f32 {
        -self.high
    }

    /// B for the block starting at `count` samples; `frames` is the
    /// previous block's length and `delta` the previous block's δ.
    pub fn step(&mut self, count: u64, frames: u32, sample_rate: f32, delta: f32) -> f32 {
        match self.phase {
            Phase::Following => {
                if self.end <= count as f32 {
                    self.phase = Phase::Holding;
                }
                self.value = self.curve.eval(self.time_scale * count as f32);
            }
            Phase::Holding => {
                if (self.high - self.low) * self.fade_factor < self.high + delta {
                    self.phase = Phase::Falling;
                }
            }
            Phase::Falling => {
                let db = frames as f32 * -FALL_DB_PER_SECOND * (1.0 / sample_rate);
                let v = self.value * db_to_gain(db);
                self.value = if 1e-10 <= v { v } else { 0.0 };
            }
        }
        self.value
    }

    pub fn value(&self) -> f32 {
        self.value
    }
}

/// b_m = s · P(f_m / f_ref).
pub fn profile(curve: &KeyedCurve, scale: f32, mode_hz: &[f32], reference_hz: f32) -> Vec<f32> {
    mode_hz.iter().map(|&f| scale * curve.eval(f / reference_hz)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spacedrum() -> (Vec<f32>, Vec<Curve>, Vec<f32>, Vec<Curve>) {
        let e = |k: &[f32], v: &[f32]| Curve::new(k.to_vec(), v.to_vec()).unwrap();
        let keys = vec![55.0, 60.0];
        let env = vec![
            e(&[0.0, 0.03, 0.12, 0.18, 0.4, 0.5, 0.6, 1.0], &[0.0, 1.0, 1.0, -0.1, -0.1, -0.1, -0.1, 0.0]),
            e(&[0.0, 0.03, 0.14, 0.19, 0.4, 0.5, 0.6, 1.0], &[0.0, 1.0, 1.0, 0.0, -0.1, -0.1, 0.0, 0.0]),
        ];
        let r: Vec<f32> = (1..=8).map(|i| i as f32).collect();
        let prof = vec![
            e(&r, &[60.0, 18.0, 12.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
            e(&r, &[60.0, -12.0, 6.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
        ];
        (keys.clone(), env, keys, prof)
    }

    /// The trial's profile for Spacedrum key 57 (between the 55 and 60
    /// entries) and its envelope's merged knots.
    #[test]
    fn keyed_profile_and_envelope_match_the_trial() {
        let (ek, env, pk, prof) = spacedrum();
        let p = KeyedCurve::at(&pk, &prof, 57.0).unwrap();
        let b = profile(&p, 0.347_496_5, &[220.013_63, 437.337_98, 652.318_2, 874.470_76], 220.013_63);
        let want = [20.849_79, 2.314_343_7, 3.292_055_6, 0.084_663_31];
        assert!(b.iter().zip(want).all(|(a, w)| (a - w).abs() < 1e-4), "{b:?}");
        let e = KeyedCurve::at(&ek, &env, 57.0).unwrap();
        assert!(
            (e.eval(0.14) - 0.78).abs() < 1e-5 && (e.eval(0.18) - 0.02).abs() < 1e-5,
            "{} {}",
            e.eval(0.14),
            e.eval(0.18)
        );
    }

    /// Spacedrum key 60: B per block as the trial reads it (inertia
    /// 2.480 704, 48 kHz).
    #[test]
    fn envelope_follows_the_trial() {
        let (ek, env, _, _) = spacedrum();
        let mut s = Envelope::new(
            KeyedCurve::at(&ek, &env, 60.0).unwrap(),
            1.0 / (48_000.0 * 8.3981e-6),
            48_000.0,
            &[20.85, -3.89, 2.05],
            0.639,
        );
        assert_eq!(s.initial_delta(), 0.0);
        let mut got = Vec::new();
        for (count, want) in [(64u64, 0.0179), (1536, 0.4300), (4736, 1.0), (22336, 0.0484), (51136, -0.1)] {
            got.push((s.step(count, 64, 48_000.0, -1.0), want));
        }
        assert!(got.iter().all(|(a, b)| (a - b).abs() < 2e-3), "{got:?}");
    }

    /// Steel Drum key 64: a constant envelope ends at once; the hold ends
    /// when (66.81 − 0.0047)·0.3512 < 66.81 + δ (q = 0.4 · input · energy).
    #[test]
    fn constant_envelope_holds_until_the_energy_has_moved() {
        let c = Curve::new(vec![0.0], vec![1.0]).unwrap();
        let k = KeyedCurve { low: c.clone(), high: c, weight: 0.0 };
        let mut s = Envelope::new(k, 1.25, 48_000.0, &[66.806, 22.247, 0.004_67], 0.3512);
        assert!((s.initial_delta() + 66.806).abs() < 1e-4);
        assert_eq!(s.step(0, 64, 48_000.0, -66.8), 1.0);
        assert_eq!(s.step(64, 64, 48_000.0, -66.79), 1.0);
        assert_eq!(s.step(128, 64, 48_000.0, -48.85), 1.0);
        assert_eq!(s.step(192, 64, 48_000.0, -43.0), 1.0);
        assert!(s.step(256, 64, 48_000.0, -43.0) < 0.5);
    }
}
