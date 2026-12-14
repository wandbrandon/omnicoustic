//! The pluck: what sets a string moving without the bow, for pizzicato and
//! col legno (the reference tick `0x169f0c`, stage D; decoded and checked against
//! recordings).
//!
//! Two milliseconds after the key a ramp runs from 0 to 1 in `2/f` seconds,
//! with `f = 1/T + 140` Hz for a string of period `T`, through a band-pass
//! at `centre·f`. When the ramp snaps back to 0 the band-pass rings out,
//! and that ring is the pulse `p` that plucks the string. Each string step
//! the string is fed
//!
//! ```text
//! u = 0.32·w·p + g·soft(w) + n,
//! ```
//!
//! low-passed at 12 kHz, where `w` is the string's own signal, `g` a small
//! feedback gain that damps a pizzicato once its key is up, and `n` the
//! pulse times the strength with its noise: a little added noise for a
//! finger, a random factor on a weaker pulse for the wood of the bow.
//!
//! The wood's noise also carries a comb: when the pulse is over its floor
//! in the step the ramp ends (the top notes of the range), an envelope
//! that runs up to 2 and back at 40 000 a second, times the strength,
//! feeds a comb half the bow-to-bridge trip long,
//! `c[n] = x[n] + 0.85·lp(c[n − D])` with a 5 kHz low-pass, whose output
//! joins the pulse under the random factor.

use crate::STRING_RATE;
use crate::parts::{Biquad, Delay, Interpolation, Slew, lowpass, noise};
use dsp::design::cookbook::Shape;
use dsp::rng::Xorshift128;
use dsp::signal::one_pole::OnePole;
use dsp::signal::ring::Ring;
use serde::{Deserialize, Serialize};

/// String steps from the key to the ramp's start: 2 ms.
const WAIT: usize = 264;
/// The band-pass's quality.
const BAND_Q: f64 = 0.8;
/// The pulse feeds the string only while it is larger than this.
const PULSE_FLOOR: f32 = 0.01;
/// The longest the struck wood's comb can be, in string steps.
const LONGEST_COMB: usize = 60_000;
/// What the comb keeps of a trip.
const COMB_FEEDBACK: f32 = 0.85;
/// The string's feedback gain while it is damped and while it rings.
const DAMPED: f64 = 0.045;
const RINGING: f64 = 0.001;

/// What sets the string moving.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// A finger plucks it.
    Pizzicato,
    /// The wood of the bow strikes it.
    ColLegno,
}

/// How the strings are played.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Play {
    /// With the bow.
    Bow,
    /// Plucked or struck: every key is one pluck, and the string rings
    /// until it is damped.
    Plucked(Kind),
}

/// The player's settings for plucked and struck strings. The defaults are
/// the reference's.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub strength: Strength,
    /// The tone, 0..1: higher is softer.
    pub tone: f32,
    /// How far a string's own swing bends its pitch, −1..1, as a string
    /// that touches the fingerboard does.
    pub interference: f32,
    pub crossing: Crossing,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { strength: Strength::Velocity, tone: 0.5, interference: 0.6, crossing: Crossing::Rings }
    }
}

impl Settings {
    /// The part of a string's signal that bends its period:
    /// `0.0012·i + 0.0003·sign(i)` at the interference `i`.
    #[must_use]
    pub fn bend(&self) -> f32 {
        0.0012 * self.interference + 0.0003 * self.interference.signum()
    }
}

/// What sets a pluck's strength.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Strength {
    /// The key's velocity.
    Velocity,
    /// The expression as the key goes down.
    Expression,
}

/// What a line does to the string it leaves for another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Crossing {
    /// The string rings on.
    Rings,
    /// The left hand damps it as the bowed line's muting says, and a slur
    /// that glides is not plucked again.
    Damped,
}

/// One pluck, as the player asks for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Strike {
    /// The strength, 0..127: the key's velocity or the expression.
    pub strength: f32,
    /// The band-pass's centre over the ramp's frequency `f`: lower for a
    /// softer, wider pulse.
    pub centre: f32,
}

impl Strike {
    /// The strike at `strength` with the tone setting `tone`, 0..1: the
    /// centre is `0.8·(1.5 − tone)`, or `0.8·(1.5 − 0.4·tone)` on a string
    /// a finger rests on for a harmonic.
    #[must_use]
    pub fn new(strength: f32, tone: f32, harmonic: bool) -> Self {
        let reach = if harmonic { 0.4 } else { 1.0 };
        Strike { strength, centre: 0.8 * (1.5 - reach * tone) }
    }

    /// The pulse's gain.
    fn gain(self) -> f32 {
        0.06 * self.strength
    }

    /// A strong pluck (velocity 97 and up) has a higher ramp and a longer
    /// feedback tail.
    fn strong(self) -> bool {
        self.gain() > 5.8
    }
}

/// What the generator gives in one string step.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PluckOut {
    /// The signal fed to the string.
    pub to_string: f32,
    /// The size of the pulse, held and let fall slowly: the weight of the
    /// pluck's noise after the strings.
    pub noise: f32,
}

/// One string's pluck generator.
#[derive(Clone, Debug)]
pub struct Pluck {
    kind: Kind,
    strike: Strike,
    /// A key has asked for a pluck; the asking of the last [`WAIT`] steps.
    asked: bool,
    waiting: Ring<bool>,
    /// The ramp runs, and has yet to take its speed from the string.
    running: bool,
    fresh: bool,
    ramp: Slew,
    level: f32,
    height: f32,
    band: Biquad,
    feedback: Slew,
    smooth: OnePole,
    tail: Slew,
    /// The pulse of the last step.
    pulse: f32,
    /// The struck wood's comb is fed, by an envelope that runs to its
    /// target and back.
    fed: bool,
    envelope: Slew,
    envelope_target: f32,
    comb: Delay,
    comb_loss: OnePole,
    random: Xorshift128,
}

impl Pluck {
    /// A generator at rest; `seed` starts its noise.
    #[must_use]
    pub fn new(seed: u32) -> Self {
        Pluck {
            kind: Kind::Pizzicato,
            strike: Strike { strength: 0.0, centre: 0.8 },
            asked: false,
            waiting: Ring::new(WAIT),
            running: false,
            fresh: false,
            ramp: Slew::new(0.0, 800.0, 8000.0, STRING_RATE),
            level: 0.0,
            height: 1.8,
            band: Biquad::new(Shape::BandPass, 2000.0, BAND_Q, STRING_RATE),
            feedback: Slew::new(0.0, 1000.0, 1000.0, STRING_RATE),
            smooth: lowpass(12_000.0, STRING_RATE),
            tail: Slew::new(0.0, f64::INFINITY, 92.0, STRING_RATE),
            pulse: 0.0,
            fed: false,
            envelope: Slew::new(0.0, 40_000.0, 40_000.0, STRING_RATE),
            envelope_target: 2.0,
            comb: Delay::new(LONGEST_COMB, Interpolation::Linear),
            comb_loss: lowpass(5000.0, STRING_RATE),
            random: Xorshift128::seeded(seed),
        }
    }

    /// Asks for a pluck: it starts 2 ms on, unless the ramp of
    /// an earlier one still runs.
    pub fn strike(&mut self, kind: Kind, strike: Strike) {
        self.kind = kind;
        self.strike = strike;
        self.asked = true;
    }

    /// The pulse's noise as the chain after the strings weighs it: a soft
    /// pizzicato counts 0.4, col legno a half.
    #[must_use]
    pub fn weight(&self) -> f32 {
        match (self.kind, self.strike.strong()) {
            (Kind::Pizzicato, true) => 1.0,
            (Kind::Pizzicato, false) => 0.4,
            (Kind::ColLegno, _) => 0.5,
        }
    }

    /// One string step. `period` is the string's and `to_bridge` the
    /// trip from the striking point to the bridge, in seconds; `held`
    /// tells whether a key (or the pedal) is down; `string` is the
    /// string's own signal of the step before.
    pub fn step(&mut self, period: f64, to_bridge: f64, held: bool, string: f32) -> PluckOut {
        let due = self.waiting.past(WAIT - 1);
        self.waiting.push(std::mem::take(&mut self.asked));
        if due && !self.running {
            self.running = true;
            self.fresh = true;
            self.level = 0.0;
            self.ramp.value = 0.0;
            self.tail.value = 0.0;
            self.fed = false;
            self.envelope.value = 0.0;
            self.envelope_target = 2.0;
        }
        let pizzicato = self.kind == Kind::Pizzicato;
        let mut gain = RINGING;
        if self.running {
            if pizzicato {
                gain = DAMPED;
            }
            if std::mem::take(&mut self.fresh) {
                let f = if period >= 1e-4 { 1.0 / period.min(0.1) + 140.0 } else { 10_140.0 };
                self.ramp.set_rise(0.5 * f);
                self.ramp.set_fall(0.5 * f);
                self.band.retune(Shape::BandPass, f64::from(self.strike.centre) * f, BAND_Q, STRING_RATE);
                let (height, fall) = if pizzicato && self.strike.strong() { (2.1, 0.005) } else { (1.8, 0.01) };
                self.height = height;
                self.feedback.set_rise(f);
                self.feedback.set_fall(fall * f);
            }
            if self.level >= 1.0 {
                self.ramp.value = 0.0;
                self.level = 0.0;
                self.running = false;
                self.fed = true;
            } else {
                self.level = self.ramp.next(2.0) as f32;
                self.fed = false;
            }
        }
        if pizzicato && !held {
            gain = DAMPED;
        }

        // The pulse is the band-pass's negative swing, squared off a
        // little: p = −y·(½ + ½·|y|) for y under 0.001.
        let y = self.band.pass(self.level * self.height).min(0.001);
        let pulse = -y * (0.5 + 0.5 * y.abs());
        self.pulse = pulse;
        let soft = if string.abs() >= 0.15 { string } else { 0.16 * string };
        let feedback = self.feedback.next(gain) as f32;
        let strength = self.strike.gain();
        let excitation = if pulse.abs() <= PULSE_FLOOR {
            self.fed = false;
            0.0
        } else {
            let n = noise(&mut self.random);
            match self.kind {
                Kind::Pizzicato => (pulse + 0.05 * self.height * n) * strength,
                Kind::ColLegno => {
                    let fed = if self.fed { 1.0 } else { 0.0 };
                    if self.envelope_target <= self.envelope.value as f32 {
                        self.envelope_target = 0.0;
                    }
                    let envelope = self.envelope.next(f64::from(self.envelope_target * fed)) as f32;
                    self.comb.set_length(0.5 * to_bridge * STRING_RATE);
                    let combed = self.comb_loss.tick(self.comb.read());
                    self.comb.write(strength * envelope + COMB_FEEDBACK * combed);
                    0.7 * (1.0 + n) * (0.5 * pulse * strength + combed * fed)
                }
            }
        };
        PluckOut {
            to_string: self.smooth.tick(0.32 * string * pulse + soft * feedback + excitation),
            noise: strength * self.tail.next(f64::from(pulse)) as f32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pulse of a pluck on a silent string, per string step.
    fn pulse(kind: Kind, strength: f32, period: f64) -> Vec<f32> {
        let mut pluck = Pluck::new(1);
        pluck.strike(kind, Strike::new(strength, 0.5, false));
        (0..3000).map(|_| pluck.step(period, 0.1 * period, true, 0.0).to_string).collect()
    }

    #[test]
    fn a_pluck_waits_two_milliseconds_and_swings_once() {
        // A4 on the D string: f = 580 Hz, so the ramp takes 3.4 ms.
        let out = pulse(Kind::Pizzicato, 100.0, 1.0 / 440.0);
        assert!(out[..WAIT].iter().all(|&x| x == 0.0), "nothing sounds before the wait is over");
        let (at, peak) =
            out.iter().copied().enumerate().fold((0, 0.0f32), |a, (i, x)| if x > a.1 { (i, x) } else { a });
        let ramp_end = WAIT + (2.0 / 580.0 * STRING_RATE) as usize;
        assert!((ramp_end..ramp_end + 200).contains(&at), "the pulse peaks at step {at}, the ramp ends at {ramp_end}");
        // The pulse is about 1.2 times the gain 0.06·100.
        assert!((6.0..9.0).contains(&peak), "the pulse peaks at {peak}");
    }

    #[test]
    fn the_woods_comb_is_fed_only_by_the_brightest_top_note() {
        // The comb is fed if the pulse is over its floor in the step the
        // ramp ends: only the band-pass of the highest note at the
        // brightest tone has swung back by then.
        let fed = |note: i32, tone: f32| {
            let period = 1.0 / (440.0 * (f64::from(note - 69) / 12.0).exp2());
            let mut pluck = Pluck::new(1);
            pluck.strike(Kind::ColLegno, Strike::new(127.0, tone, false));
            let mut ran = false;
            for _ in 0..6000 {
                pluck.step(period, 0.1 * period, true, 0.0);
                if ran && !pluck.running {
                    return pluck.fed;
                }
                ran = pluck.running;
            }
            unreachable!("the ramp of note {note} ends")
        };
        assert!((55..=100).all(|note| !fed(note, 0.0)));
        assert!((55..=101).all(|note| !fed(note, 0.5)));
        assert!(fed(101, 0.0));
    }

    #[test]
    fn the_wood_strikes_softer_than_the_finger() {
        let peak = |kind| pulse(kind, 100.0, 1.0 / 440.0).into_iter().fold(0.0f32, f32::max);
        let (finger, wood) = (peak(Kind::Pizzicato), peak(Kind::ColLegno));
        assert!(wood < 0.6 * finger, "col legno {wood} against pizzicato {finger}");
    }
}
