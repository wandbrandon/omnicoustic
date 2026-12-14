//! Parametric equalizer band kinds, and the design of one band as a normalised biquad section.

use crate::math::db_to_gain;
use std::f32::consts::FRAC_1_SQRT_2;

/// Band kinds as the `type` field stores them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum BandKind {
    #[default]
    Bypass = 0,
    Peak = 1,
    LowShelf = 2,
    HighShelf = 3,
    LowPass = 4,
    HighPass = 5,
    BandPass = 6,
    Notch = 7,
    AllPass = 8,
    /// First-order kinds 9..11: `tanf(w0/2)` in float.
    LowPass1 = 9,
    HighPass1 = 10,
    AllPass1 = 11,
    /// 12: low-pass, Q = 0.5. 13: high-pass, Q = 0.5, inverted polarity.
    /// 14: low-pass, Q = 1/sqrt2. 15: high-pass, Q = 1/sqrt2.
    /// 16: low shelf at twice the gain, times 10^(-gain/20) (a tilt).
    LowPassHalfQ = 12,
    HighPassHalfQInverted = 13,
    LowPassButterworth = 14,
    HighPassButterworth = 15,
    Tilt = 16,
}

impl BandKind {
    /// The kind a stored code names. Codes outside 0..=16 bypass, as the
    /// design treats them.
    pub fn from_code(code: i32) -> BandKind {
        use BandKind::*;
        match code {
            1 => Peak,
            2 => LowShelf,
            3 => HighShelf,
            4 => LowPass,
            5 => HighPass,
            6 => BandPass,
            7 => Notch,
            8 => AllPass,
            9 => LowPass1,
            10 => HighPass1,
            11 => AllPass1,
            12 => LowPassHalfQ,
            13 => HighPassHalfQInverted,
            14 => LowPassButterworth,
            15 => HighPassButterworth,
            16 => Tilt,
            _ => Bypass,
        }
    }

    /// The kind of a band row's fourth float (truncated, as the readers do).
    pub fn from_stored(value: f32) -> BandKind {
        BandKind::from_code(value as i32)
    }

    /// Whether the kind has a gain control: peak, the two shelves and the tilt.
    pub fn has_gain_control(self) -> bool {
        matches!(self, BandKind::Peak | BandKind::LowShelf | BandKind::HighShelf | BandKind::Tilt)
    }
}

/// One designed section: overall gain `b0*k/a0` and the normalised
/// `[b1/b0, b2/b0, a1/a0, a2/a0]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Section {
    pub gain: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
}

/// A section that passes its input unchanged.
const BYPASS: Section = Section { gain: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

/// One section before normalisation:
/// `H(z) = mult·(b0 + b1·z⁻¹ + b2·z⁻²) / (a0 + a1·z⁻¹ + a2·z⁻²)`.
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a0: f32,
    a1: f32,
    a2: f32,
    mult: f32,
}

/// Designs one section. `f` is frequency/Nyquist, `q` is the quality factor,
/// and `gain_db` is the band gain. All of the arithmetic is f32 except the
/// `w0` product.
///
/// Every filter is an analog prototype `H(s)`, with `s` normalised so the
/// corner is at 1, through the bilinear transform
/// `s → (1/tan(w0/2))·(1 − z⁻¹)/(1 + z⁻¹)`, which maps `s = j` to `w0`. With
/// `w0 = π·f`, `A = 10^(gain/40)` and `alpha = sin(w0)/(2Q)`, the second-order
/// results are those of the RBJ audio-EQ cookbook.
pub fn design(kind: BandKind, f: f32, q: f32, gain_db: f32) -> Section {
    use BandKind::*;
    let (kind, q) = match kind {
        LowPassHalfQ => (LowPass, 0.5),
        HighPassHalfQInverted => {
            let mut s = design(HighPass, f, 0.5, gain_db);
            s.gain = -s.gain;
            return s;
        }
        LowPassButterworth => (LowPass, FRAC_1_SQRT_2),
        HighPassButterworth => (HighPass, FRAC_1_SQRT_2),
        Tilt => {
            let mut s = design(LowShelf, f, q, gain_db + gain_db);
            let ng = -gain_db;
            s.gain *= db_to_gain(ng);
            return s;
        }
        _ => (kind, q),
    };
    // A quality of zero or less has no bandwidth: the band passes the signal as it is.
    if !(q > 0.0) {
        return BYPASS;
    }
    let fc = f.max(3.0e-5_f32);
    let fc = 0.99997_f32.min(fc);
    let w0 = (fc as f64 * std::f64::consts::PI) as f32;
    let a = db_to_gain(gain_db * 0.5);
    let alpha = w0.sin() / (q + q);
    match kind {
        Peak => peak(w0, a, alpha),
        LowShelf => low_shelf(w0, a, alpha),
        HighShelf => high_shelf(w0, a, alpha),
        LowPass | HighPass | BandPass | Notch | AllPass => second_order(kind, w0, a, alpha),
        LowPass1 | HighPass1 | AllPass1 => first_order(kind, w0, a),
        Bypass => return BYPASS,
        LowPassHalfQ | HighPassHalfQInverted | LowPassButterworth | HighPassButterworth | Tilt => {
            unreachable!("mapped above")
        }
    }
    .normalised()
}

/// `H(s) = (s² + s·A/Q + 1) / (s² + s/(A·Q) + 1)`: gain `A²` at `w0`, unity far from it.
fn peak(w0: f32, a: f32, alpha: f32) -> Biquad {
    let c = w0.cos() * -2.0;
    Biquad {
        b0: a * alpha + 1.0,
        b1: c,
        b2: 1.0 - a * alpha,
        a0: alpha / a + 1.0,
        a1: c,
        a2: 1.0 - alpha / a,
        mult: 1.0,
    }
}

/// `H(s) = A·(s² + s·√A/Q + A) / (A·s² + s·√A/Q + 1)`: gain `A²` at DC, unity at Nyquist.
fn low_shelf(w0: f32, a: f32, alpha: f32) -> Biquad {
    let s = a.sqrt();
    let t = (s + s) * alpha;
    let c = w0.cos();
    let am1 = a - 1.0;
    let ap1 = a + 1.0;
    let n = ap1 - am1 * c;
    let d = am1 * c + ap1;
    Biquad {
        b0: (n + t) * a,
        b1: (a + a) * (am1 - ap1 * c),
        b2: (n - t) * a,
        a0: d + t,
        a1: (ap1 * c + am1) * -2.0,
        a2: d - t,
        mult: 1.0,
    }
}

/// `H(s) = A·(A·s² + s·√A/Q + 1) / (s² + s·√A/Q + A)`: unity at DC, gain `A²` at Nyquist.
fn high_shelf(w0: f32, a: f32, alpha: f32) -> Biquad {
    let s = a.sqrt();
    let ap1 = a + 1.0;
    let t = (s + s) * alpha;
    let c = w0.cos();
    let am1 = a - 1.0;
    let x = am1 - ap1 * c;
    let n = am1 * c + ap1;
    let d = ap1 - am1 * c;
    Biquad {
        b0: (n + t) * a,
        b1: (ap1 * c + am1) * a * -2.0,
        b2: (n - t) * a,
        a0: d + t,
        a1: x + x,
        a2: d - t,
        mult: 1.0,
    }
}

/// The kinds over the denominator `s² + s/Q + 1`, with output gain `A²`, by
/// numerator: low-pass `1`, high-pass `s²`, band-pass `s/Q` (0 dB at the
/// peak), notch `s² + 1` and all-pass `s² − s/Q + 1`.
fn second_order(kind: BandKind, w0: f32, a: f32, alpha: f32) -> Biquad {
    let c = w0.cos();
    let (b0, b1, b2) = match kind {
        BandKind::LowPass => {
            let v = 1.0 - c;
            (v * 0.5, v, v * 0.5)
        }
        BandKind::HighPass => {
            let v = c + 1.0;
            (v * 0.5, -v, v * 0.5)
        }
        BandKind::BandPass => (alpha, 0.0, -alpha),
        BandKind::Notch => (1.0, c * -2.0, 1.0),
        // All-pass.
        _ => (1.0 - alpha, c * -2.0, alpha + 1.0),
    };
    Biquad { b0, b1, b2, a0: alpha + 1.0, a1: c * -2.0, a2: 1.0 - alpha, mult: a * a }
}

/// The first-order kinds over `s + 1`, with output gain `A²`. With
/// `t = tan(w0/2)` and `p = (t − 1)/(t + 1)` the transform gives, by numerator:
/// low-pass `1`: `((1 + p)/2)·(1 + z⁻¹)/(1 + p·z⁻¹)`;
/// high-pass `s`: `((1 − p)/2)·(1 − z⁻¹)/(1 + p·z⁻¹)`;
/// all-pass `1 − s`: `(p + z⁻¹)/(1 + p·z⁻¹)`.
fn first_order(kind: BandKind, w0: f32, a: f32) -> Biquad {
    let t = (w0 * 0.5).tan();
    let p = -2.0 / (t + 1.0) + 1.0;
    let (b0, b1) = match kind {
        BandKind::LowPass1 => ((p + 1.0) * 0.5, (p + 1.0) * 0.5),
        BandKind::HighPass1 => ((1.0 - p) * 0.5, -(1.0 - p) * 0.5),
        // First-order all-pass.
        _ => (p, 1.0),
    };
    Biquad { b0, b1, b2: 0.0, a0: 1.0, a1: p, a2: 0.0, mult: a * a }
}

impl Biquad {
    /// To the stored form: the gain `b0·mult/a0` and `[b1/b0, b2/b0, a1/a0, a2/a0]`.
    /// When `b0` vanishes the numerator shifts one sample earlier first, losing
    /// its delay; a section with no usable `b0` or `a0` is silent.
    fn normalised(self) -> Section {
        let Biquad { b0, b1, b2, a0, a1, a2, mult } = self;
        let (mut nb0, mut nb1, mut nb2) = (b0, b1, b2);
        if (nb0.abs() as f64) <= 1.0e-20 {
            nb2 = 0.0;
            nb0 = b1;
            nb1 = b2;
        }
        if (nb0.abs() as f64) > 1.0e-20 && (a0.abs() as f64) > 1.0e-20 {
            let inv_a0 = 1.0 / a0;
            Section {
                gain: nb0 * mult * inv_a0,
                b1: (1.0 / nb0) * nb1,
                b2: (1.0 / nb0) * nb2,
                a1: inv_a0 * a1,
                a2: inv_a0 * a2,
            }
        } else {
            Section { gain: 0.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peak_design_has_unit_gain_away_from_its_centre() {
        let s = design(BandKind::Peak, 0.25, 2.0, 12.0);
        let dc = s.gain * (1.0 + s.b1 + s.b2) / (1.0 + s.a1 + s.a2);
        assert!((dc - 1.0).abs() < 1e-4, "{dc}");
    }

    #[test]
    fn high_shelf_design_reaches_its_gain_at_nyquist() {
        // −40 dB above the corner: the Nyquist gain is 10^(−2).
        let s = design(BandKind::HighShelf, 7000.0 / 24000.0, 1.0, -40.0);
        let ny = s.gain * (1.0 - s.b1 + s.b2) / (1.0 - s.a1 + s.a2);
        assert!((ny - 0.01).abs() < 1e-4, "{ny}");
    }
}
