//! The swell box: a high shelf (RBJ) and a gain on every pipe of the stops
//! in an expression box, both moving with the pedal (the trial's
//! `SwellFilter`).
//!
//! The pedal value v ∈ [0, 1] sets the gain and the shelf's A by linear
//! interpolation between the closed and open settings. When either target
//! moves, both glide there along exponential ramps whose length grows with
//! the change; while they glide the coefficients are redesigned every
//! sample.

use dsp::signal::ramp::Exp;

use crate::audio::AudioBuf;

/// One channel's filter state: y₁, y₂, x₁, x₂.
pub type ShelfState = [f32; 4];

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SwellFilter {
    /// One state per channel the filter runs on.
    pub states: Vec<ShelfState>,
    /// The expression box this filter follows.
    pub swell_box: u64,
    pub sample_rate: f32,
    pub sample_period: f32,
    /// Gain and shelf A with the box closed (v = 0) and open (v = 1).
    pub gain_closed: f32,
    pub gain_open: f32,
    pub shelf_closed: f32,
    pub shelf_open: f32,
    /// The shelf's target, the target its ramp was last aimed at, and the ramp.
    pub shelf_target: f32,
    pub shelf_aimed: f32,
    pub shelf: Exp,
    /// The same for the gain.
    pub gain_target: f32,
    pub gain_aimed: f32,
    pub gain: Exp,
    /// Ramp length per unit of change, in seconds.
    pub glide_time: f32,
    /// b0, b1, b2, a1, a2 (the feedback terms are subtracted).
    pub coefficients: [f32; 5],
    /// sin(ω₀)/Q, cos(ω₀), sin(ω₀) and Q of the shelf's corner.
    pub alpha: f32,
    pub cosine: f32,
    pub sine: f32,
    pub q: f32,
}

/// |x| < 1e-10, compared in double; a NaN is not.
#[inline]
fn is_negligible(x: f32) -> bool {
    (x.abs() as f64) < 1e-10
}

impl SwellFilter {
    /// The high shelf for A, as the original computes it:
    /// a₀ = (A+1) − (A−1)cos + √A·α and
    /// b0 = A((A+1)+(A−1)cos + √A·α)/a₀, b1 = −2A((A−1)+(A+1)cos)/a₀,
    /// b2 = A((A+1)+(A−1)cos − √A·α)/a₀, a1 = 2((A−1)−(A+1)cos)/a₀,
    /// a2 = ((A+1)−(A−1)cos − √A·α)/a₀.
    fn design(&mut self, a: f32) {
        let plus = a + 1.0;
        let root = a.sqrt();
        let minus = a - 1.0;
        let t = minus * self.cosine;
        let u0 = root * self.alpha;
        let u1 = plus * self.cosine;
        let low = plus - t;
        let denominator = low + u0;
        let last = low - u0;
        let high = plus + t;
        let inverse = 1.0 / denominator;
        self.coefficients = [
            (a * (high + u0)) * inverse,
            ((a * -2.0) * (minus + u1)) * inverse,
            (a * (high - u0)) * inverse,
            (2.0 * (minus - u1)) * inverse,
            last * inverse,
        ];
    }

    /// The pedal moved to `value`. A sounding pipe (`gliding`) leaves the
    /// glide to the next block; a silent one jumps there and redesigns now
    /// (the trial's `SwellFilter::computeCoeffs`).
    pub fn set_value(&mut self, value: f32, gliding: bool) {
        self.gain_target = (self.gain_open - self.gain_closed).mul_add(value, self.gain_closed);
        self.shelf_target = (self.shelf_open - self.shelf_closed).mul_add(value, self.shelf_closed);
        if gliding {
            return;
        }
        self.gain_aimed = self.gain_target;
        self.shelf_aimed = self.shelf_target;
        self.gain.set(self.gain_target, 0.0);
        self.shelf.set(self.shelf_target, 0.0);
        self.design(self.shelf.value);
    }

    /// One channel, one sample: fma chain b1·x₁ + b0·x + b2·x₂ − a1·y₁ − a2·y₂.
    #[inline]
    fn filter(c: &[f32; 5], s: &mut ShelfState, x: f32) -> f32 {
        let mut y = c[1] * s[2];
        y = c[0].mul_add(x, y);
        y = c[2].mul_add(s[3], y);
        y = (-c[3]).mul_add(s[0], y);
        y = (-c[4]).mul_add(s[1], y);
        *s = [y, s[0], x, s[2]];
        y
    }

    /// Filters a pipe's block in place (the trial's `SwellFilter::process`).
    pub fn process(&mut self, buffer: &mut AudioBuf) {
        if (buffer.channels as usize) < self.states.len() {
            // A buffer with too few channels (never the product's): cleared.
            self.states.fill([0.0; 4]);
            self.gain.set(1.0, 0.0);
            self.shelf.set(1.0, 0.0);
            return;
        }
        let (gain, shelf) = (self.gain_target, self.shelf_target);
        if gain != self.gain_aimed || shelf != self.shelf_aimed {
            self.gain_aimed = gain;
            self.shelf_aimed = shelf;
            let dg = (gain - self.gain.value).abs();
            let ds = (shelf - self.shelf.value).abs();
            let change = if dg < ds { ds } else { dg };
            let length = self.sample_rate * (self.glide_time * change);
            assert!((0.0..1e8).contains(&length), "swell glide of {length} samples");
            let steps = (length.ceil() as u32).clamp(1, 10_000) as f32;
            self.gain.set(gain, steps);
            self.shelf.set(self.shelf_target, steps);
        }

        let frames = buffer.frames as usize;
        let stride = buffer.frames as usize;
        if self.gain.count == 0 && self.shelf.count == 0 {
            let c = self.coefficients;
            for (k, s) in self.states.iter_mut().enumerate() {
                if is_negligible(s[0]) {
                    s[0] = 0.0;
                }
                for x in &mut buffer.data[k * stride..k * stride + frames] {
                    *x = Self::filter(&c, s, *x) * self.gain.value;
                }
            }
            return;
        }
        for n in 0..frames {
            self.design(self.shelf.value);
            self.gain.advance();
            self.shelf.advance();
            let c = self.coefficients;
            for (k, s) in self.states.iter_mut().enumerate() {
                if is_negligible(s[0]) {
                    s[0] = 0.0;
                }
                let x = &mut buffer.data[k * stride + n];
                *x = Self::filter(&c, s, *x) * self.gain.value;
            }
        }
    }
}
