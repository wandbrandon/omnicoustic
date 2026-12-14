//! Time-varying voice parameters: the pitch glide and the onset envelope.
use dsp::signal::one_pole::OnePole;

/// Samples per governor run: the generator recomputes its coefficients
/// at most once per block of this many samples.
pub const GLIDE_BLOCK: u32 = 64;

/// The strike's pitch glide. Each governor block multiplies the frequency
/// factor of every mode (1 without a pitch bend) by `1 + g`,
/// g = A·B²/(1 + C·t), with B replaced by B·e^(-d·t) in the exponential
/// case. t is the voice's age in seconds. Once |g| ≤ 1e-5 the glide ends for
/// good and the factor stays where the last recomputation left it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PitchGlide {
    /// From a model curve, adjusted by strikes above 1 (see
    /// [`PitchGlide::at_strike`]).
    pub a: f32,
    /// The strike's level gain.
    pub b: f32,
    /// From a model curve, adjusted like `a`.
    pub c: f32,
    /// Damping d of the merged table's reference row, component 0.
    pub damping: f32,
    /// Selects the B·e^(−d·t) form of the glide.
    pub exponential: bool,
    /// The frequency factor a non-exponential glide ends on once the
    /// damper engages (the Clavinet's string off its tangent), from a model
    /// curve.
    pub released: f32,
}

impl PitchGlide {
    /// For strike values above 1 (NaN not) A and C blend toward A + 0.01 and 20 with weight
    /// `w = x < 0 ? 0 : min(x, 1)/0.1`, `x = strike − 1.2` (NaN passes the
    /// selects): `A' = fma(A, 1 − w, (A + 0.01)·w)`, `C' = fma(C, 1 − w,
    /// 20·w)`.
    pub fn at_strike(a: f32, c: f32, strike: f32, gain: f32, damping: f32, exponential: bool, released: f32) -> Self {
        let (mut a, mut c) = (a, c);
        if strike > 1.0 {
            let x = strike + (-1.2_f32);
            let w = x.clamp(0.0, 1.0) / 0.1_f32;
            let lw = 1.0 - w;
            let a2 = a + 0.01_f32;
            a = a.mul_add(lw, a2 * w);
            c = c.mul_add(lw, 20.0 * w);
        }
        PitchGlide { a, b: gain, c, damping, exponential, released }
    }

    /// The governor's term at `count` samples into the voice, or `None`
    /// once it no longer exceeds 1e-5.
    pub fn term(&self, count: u32, per_sample: f32) -> Option<f32> {
        let t = count as f32 * per_sample;
        let g = if self.exponential {
            if self.a == 0.0 {
                return None;
            }
            // a·B·e·B·e, multiplied left to right as the governor does
            // (0x100297764).
            let e = (-(self.damping * t)).exp();
            (self.a * self.b * e * self.b * e) / t.mul_add(self.c, 1.0)
        } else {
            (self.a * self.b * self.b) / t.mul_add(self.c, 1.0)
        };
        ((g.abs() as f64) > 1e-5).then_some(g)
    }

    /// The frequency factor for the block starting at `count`.
    pub fn factor(&self, count: u32, per_sample: f32) -> Option<f32> {
        self.term(count, per_sample).map(|g| g + 1.0)
    }
}

/// The window a new voice's string output is multiplied by: a quarter sine
/// over `n` samples (`n` = periods of the fundamental at the strike,
/// see [`OnsetEnvelope::new`]), squared or smoothed (`OnsetShape`).
/// Exactly 1 afterwards.
#[derive(Debug, Clone, PartialEq)]
pub struct OnsetEnvelope {
    /// Samples left, the smoothed shape's tail included.
    pub(crate) left: u32,
    /// The rotating pair (sin, cos of the step count·θ), and sin θ, cos θ.
    pub(crate) s: f64,
    pub(crate) c: f64,
    pub(crate) sin: f64,
    pub(crate) cos: f64,
    pub(crate) shape: OnsetShape,
}

/// How the quarter sine becomes the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum OnsetShape {
    /// Squared.
    Squared,
    /// Followed by [`SMOOTHED_TAIL`] samples of 1 and smoothed by a
    /// bilinear one-pole lowpass at min(4000 Hz, fs/3).
    Smoothed(OnePole),
}

/// The plain 1s a smoothed window feeds its lowpass at the end.
pub(crate) const SMOOTHED_TAIL: u32 = 6;

impl OnsetEnvelope {
    /// `n = trunc(fs · periods / f0) + 1`, θ = (π/2)/n in double.
    /// `periods` is the window length in periods, `f0` the mean frequency
    /// of the table's reference row.
    pub fn new(periods: f32, f0: f32, sample_rate: f32, square: bool) -> Self {
        let n = ((periods / f0) * sample_rate) as i32 + 1;
        let theta = std::f64::consts::FRAC_PI_2 / n as f64;
        let shape = if square {
            OnsetShape::Squared
        } else {
            OnsetShape::Smoothed(OnePole::lowpass(((4000.0f32 / (sample_rate * 0.5)).min(0.6666667_f32)) as f64))
        };
        OnsetEnvelope {
            left: n.max(0) as u32 + shape.tail(),
            s: 0.0,
            c: 1.0,
            sin: theta.sin(),
            cos: theta.cos(),
            shape,
        }
    }

    /// The next sample of the window.
    pub fn next(&mut self) -> f32 {
        if self.left == 0 {
            return 1.0;
        }
        let mut d = 1.0f64;
        if self.shape.tail() <= self.left {
            let (s, c) = (self.s, self.c);
            self.c = self.cos * c - s * self.sin;
            d = s * self.cos + c * self.sin;
        }
        self.s = d;
        let mut f = d as f32;
        match &mut self.shape {
            OnsetShape::Squared => f = f * f,
            OnsetShape::Smoothed(filter) => f = filter.tick(f),
        }
        self.left -= 1;
        f
    }

    pub fn finished(&self) -> bool {
        self.left == 0
    }
}

impl OnsetShape {
    /// The plain 1s fed at the end.
    pub(crate) fn tail(&self) -> u32 {
        match self {
            OnsetShape::Squared => 0,
            OnsetShape::Smoothed(_) => SMOOTHED_TAIL,
        }
    }
}
