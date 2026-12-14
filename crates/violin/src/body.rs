//! The body: our own filter, plain or with a body's resonances.
//!
//! The reference's body is a convolution with an impulse response we do not read.
//! Its plain ("dry") body was measured from outside instead, as the level
//! it adds in each third-octave band of a played signal: a roll-off under
//! 60 Hz, about +2.3 dB through the middle, a little more around 3 kHz and
//! 4.4 dB less above 6 kHz. Counting the partials by their power or every
//! frequency alike gives the same figures within 0.9 dB, so there is no
//! finer shape between the partials to follow. The plain filter has that
//! shape and nothing else of it: a first-order high-pass, a peak, a high
//! shelf and a gain.
//!
//! A sounding body is a sum of resonances, each a mass on a spring with a
//! loss, driven at the bridge:
//!
//!   y = g · shelf(peak(d·x + Σₖ aₖ · Hₖ(x))),  Hₖ(s) = (s/Qₖ) / (s² + s/Qₖ + 1)
//!
//! with `s` in units of the mode's own frequency: `Hₖ` is 1 at the mode
//! and falls 6 dB an octave either side, so `aₖ` is the mode's level
//! where it rings, and two neighbours of the same sign leave a dip
//! between them where they pull against each other, as a body's
//! response has between its peaks. `d` is the part of the bridge's motion
//! that reaches the air without them. The modes of each body are the
//! instrument's data ([`crate::preset::Body`]); none of them is read from
//! the reference's impulse responses.

use crate::parts::{Biquad, highpass};
use dsp::design::cookbook::Shape;
use dsp::math::db_to_gain;
use dsp::signal::one_pole::OnePole;
use dsp::signal::ring::Ring;
use serde::{Deserialize, Serialize};

/// The most modes a body has: enough for a field of narrow ones that
/// overlap through the upper octaves.
pub const MODES: usize = 128;

/// One resonance of a body.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mode {
    /// Its frequency, in Hz.
    pub hz: f64,
    /// Its quality: its frequency over its half-power width.
    pub q: f64,
    /// Its level where it rings, 1 for the input's own; a negative one
    /// swings the other way. A mode at 0 is left out.
    pub level: f32,
}

/// The shape of the body's filter. The defaults fit the measured plain body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// The corner of the low roll-off, in Hz.
    pub low_corner: f64,
    /// The peak: its centre in Hz, its quality and its gain in dB.
    pub peak_centre: f64,
    pub peak_q: f64,
    pub peak_db: f64,
    /// The high shelf: its corner in Hz, its quality and its gain in dB.
    pub shelf_corner: f64,
    pub shelf_q: f64,
    pub shelf_db: f64,
    /// The gain of the middle, in dB.
    pub gain_db: f32,
    /// The time the body takes to answer, in seconds.
    pub delay: f64,
    /// The level of what passes beside the modes, and the modes.
    pub direct: f32,
    pub modes: [Mode; MODES],
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            low_corner: 55.0,
            peak_centre: 3680.0,
            peak_q: 0.78,
            peak_db: 1.5,
            shelf_corner: 5760.0,
            shelf_q: 0.55,
            shelf_db: -4.4,
            gain_db: 2.27,
            delay: 5.0 / 44_100.0,
            direct: 1.0,
            modes: [Mode::default(); MODES],
        }
    }
}

/// The body's filter: a high-pass, the modes beside the direct part, a
/// peak, a high shelf and a gain.
#[derive(Clone, Debug)]
pub struct Body {
    low: OnePole,
    direct: f32,
    /// Each mode's resonator and level.
    modes: Vec<(Biquad, f32)>,
    peak: Biquad,
    shelf: Biquad,
    gain: f32,
    line: Ring<f32>,
    delay: usize,
}

impl Body {
    /// The filter at rest, for signals at `rate` Hz.
    #[must_use]
    pub fn new(settings: Settings, rate: f64) -> Self {
        let delay = (settings.delay * rate).round() as usize;
        let shelf = Shape::HighShelf { gain_db: settings.shelf_db };
        let ringing = settings.modes.iter().filter(|mode| mode.level != 0.0);
        Body {
            low: highpass(settings.low_corner, rate),
            direct: settings.direct,
            modes: ringing.map(|mode| (Biquad::new(Shape::BandPass, mode.hz, mode.q, rate), mode.level)).collect(),
            peak: Biquad::new(Shape::Peak { gain_db: settings.peak_db }, settings.peak_centre, settings.peak_q, rate),
            shelf: Biquad::new(shelf, settings.shelf_corner, settings.shelf_q, rate),
            gain: db_to_gain(settings.gain_db),
            line: Ring::new(delay),
            delay,
        }
    }

    /// One sample through the body.
    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        let x = self.low.tick(x);
        let ringing: f32 = self.modes.iter_mut().map(|(mode, level)| *level * mode.pass(x)).sum();
        self.line.push(self.gain * self.shelf.pass(self.peak.pass(self.direct * x + ringing)));
        self.line.past(self.delay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    /// The level the reference's plain body adds per third-octave band, in dB: the
    /// output's power over the input's on played notes, the mean of the
    /// figure that counts the partials by their power
    /// and the one that counts every frequency alike.
    const MEASURED: [(f64, f64); 31] = [
        (20.0, -6.73),
        (25.0, -5.22),
        (31.5, -4.14),
        (40.0, -2.43),
        (50.0, -1.02),
        (63.0, 0.02),
        (80.0, 0.89),
        (100.0, 1.29),
        (125.0, 1.38),
        (160.0, 1.64),
        (200.0, 1.98),
        (250.0, 2.22),
        (315.0, 2.36),
        (400.0, 2.1),
        (500.0, 2.1),
        (630.0, 2.2),
        (800.0, 2.27),
        (1000.0, 2.77),
        (1250.0, 2.3),
        (1600.0, 2.68),
        (2000.0, 2.85),
        (2500.0, 2.54),
        (3150.0, 3.17),
        (4000.0, 2.36),
        (5000.0, 1.96),
        (6300.0, 0.3),
        (8000.0, -0.33),
        (10_000.0, -1.1),
        (12_500.0, -1.67),
        (16_000.0, -1.9),
        (20_000.0, -2.23),
    ];

    /// The body's gain on a sine of `f` Hz, in dB, once it has settled.
    fn gain_db(f: f64) -> f64 {
        let rate = 44_100.0;
        let mut body = Body::new(Settings::default(), rate);
        let periods = (rate / f).ceil() as usize;
        let (settle, measure) = (40 * periods, 10 * periods);
        let mut power = 0.0;
        for n in 0..settle + measure {
            let y = f64::from(body.tick((TAU * f * n as f64 / rate).sin() as f32));
            if n >= settle {
                power += y * y;
            }
        }
        10.0 * (2.0 * power / measure as f64).log10()
    }

    #[test]
    fn the_body_has_the_measured_tilt() {
        for (f, measured) in MEASURED {
            let ours = gain_db(f);
            assert!((ours - measured).abs() < 0.6, "{f} Hz: {ours:.2} dB against {measured} dB");
        }
    }
}
