//! The bow: stick-slip friction between the bow hair and the string (the reference
//! tick `0x169f0c`, stage H).
//!
//! All signals are velocities. With `v` the string's free velocity at the
//! bow and `v_b` the bow's, the relative velocity is `Δ = 0.905·v + k·v_b`.
//! While the hair holds the string (stick) the bow returns `Δ` itself, which
//! pulls the string to the bow's speed. When `|Δ|` passes the static
//! threshold the string lets go (slip) and the bow returns only
//! `A·(1 − d·μ(|Δ| − Δ₀))`, with `μ(x) = x / (x + 0.23)` falling friction;
//! it holds again once `|Δ|` drops under the dynamic level.
//!
//! The thresholds follow the bow force and are refreshed every third step;
//! the slowest values every ninth.

use crate::STRING_RATE;
use crate::parts::{Slew, lowpass, noise, retune_lowpass};
use crate::string::Touch;
use dsp::design::eq::{BandKind, design};
use dsp::rng::Xorshift128;
use dsp::signal::biquad::Biquad;
use dsp::signal::one_pole::OnePole;

/// Steps between two refreshes of the thresholds, and refreshes between two
/// of the slowest values.
const SLOW_STEPS: u32 = 3;
/// Below this force the bow is off the string.
const LIFTED: f32 = 0.0002;
/// The resting value of the friction scale.
const HOLD: f32 = 0.047;
/// The ceiling of the slip-loss smoother, and its value in the first cycles.
const SLIP_LOSS: f32 = 0.022;
const PEAK_Q: f32 = 0.9;
/// The fastest the bow's output moves, per second: the violin's 34000 and
/// 2000 more, which the reference sets at start-up over the 45000 it is built with
/// (Bow+0x24 in every recording). It rounds the corner of each release and
/// capture, the more the harder the bow is pressed.
const OUTPUT_RATE: f64 = 36_000.0;

/// Falling friction while slipping: 0 at rest, 0.813 at `x = 1`. `x` runs
/// to 1 at an excess velocity of 200/201.
fn friction(excess: f32) -> f32 {
    let x = (excess * 1.005).min(1.0);
    x / (x + 0.23)
}

/// What the controller sets on the bow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BowControl {
    /// The bow's velocity along its stroke, signed, about −1..1.
    pub velocity: f32,
    /// The bow force on this string; under 0.0002 the bow is lifted.
    pub force: f32,
    /// How firmly the bow holds the string, 0..1 (as the string's).
    pub contact: f32,
    /// The target of the stick level, 0..1.3.
    pub stick: f32,
    /// The smoothed bow force parameter, 0..1.
    pub force_level: f32,
    /// The rosin parameter less ½.
    pub rosin: f32,
    /// The bow noise parameter, 0..1.
    pub noise: f32,
    /// The note's frequency in Hz and period in string steps.
    pub frequency: f32,
    pub period_steps: f32,
    /// The bow's distance from the bridge over the open string's length.
    pub position: f32,
    /// A finger resting on the string, for a harmonic.
    pub touch: Option<Touch>,
    /// Two constants of the instrument: the gain of the hair's push and of
    /// the output peak (0.13 and 0.558 on the violin).
    pub hair: f32,
    pub peak: f32,
}

/// The bow's two outputs for one step, fed to the string one step later.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BowOut {
    /// The friction's velocity, added to both travelling waves.
    pub force: f32,
    /// The bow hair's push, added towards the bridge.
    pub push: f32,
}

/// One string's bow: the stick-slip friction between hair and string.
#[derive(Clone, Debug)]
pub struct Bow {
    velocity_smooth: OnePole,
    hold: OnePole,
    slip_loss: OnePole,
    speed_noise: OnePole,
    peak: Biquad,
    output: Slew,
    direction: Slew,
    direction_follow: Slew,
    stick: Slew,
    roughness_fade: Slew,

    slipping: bool,
    /// The bow was on the string at the last step: its next step without
    /// force lifts it. A new bow counts as one, as the reference builds them
    /// (Bow+0x438 = 1 on every string at load), so a string whose first
    /// step comes before its force does starts its first stroke lifted.
    bowing: bool,
    /// Steps since the last release, and since the last direction reset.
    since_release: u32,
    since_reset: u32,
    /// Releases counted while the bow holds firmly, up to 5.
    settled_cycles: u32,
    /// The length of the last stick-slip cycle, in steps.
    slip_period: f32,
    steps_to_slow: u32,
    slows_to_slowest: u32,

    /// The static threshold and the dynamic level of `|Δ|`.
    static_threshold: f32,
    dynamic_level: f32,
    /// The slip law's amplitude `A`, depth `d` and offset `Δ₀`.
    slip_amplitude: f32,
    slip_depth: f32,
    slip_offset: f32,
    /// The friction amplitude the thresholds scale with, and a random factor
    /// near 1 redrawn at each release and capture.
    amplitude: f32,
    cycle_jitter: f32,
    jitter_range: f32,
    /// The bow velocity's weight in `Δ`.
    velocity_gain: f32,
    /// The share of `|Δ|` taken off in the first part of a cycle.
    early_loss: f32,
    /// The stroke direction signal: it rises to 1 and restarts from −1.
    stroke: f32,
    hair_push: f32,
    hair_noise: f32,
    roughness: f32,
    damping: f32,
    random: Xorshift128,
}

impl Bow {
    /// A lifted bow; `seed` starts its noise and jitter.
    #[must_use]
    pub fn new(seed: u32) -> Self {
        let rate = STRING_RATE;
        let slow_rate = STRING_RATE / SLOW_STEPS as f64;
        Bow {
            velocity_smooth: lowpass(33.0, rate),
            // A bow that has not played yet holds nothing, sticks to
            // nothing and loses nothing in a slip: the three come in over
            // its first stroke, unless it is lifted before (`bowing`). A
            // lifted bow starts from its rest values. These smoothers step
            // once per refresh of the thresholds.
            hold: lowpass(8.0, slow_rate),
            slip_loss: lowpass(1.3, slow_rate),
            speed_noise: lowpass(2000.0, slow_rate),
            peak: Self::peak(4000.0, 2.0),
            output: Slew::new(0.0, OUTPUT_RATE, OUTPUT_RATE, rate),
            // These three step once per refresh of the thresholds.
            direction: Slew::new(0.0, 800.0, f64::INFINITY, slow_rate),
            direction_follow: Slew::new(0.0, 8000.0, 8000.0, rate),
            stick: Slew::new(0.0, 150.0, 150.0, slow_rate),
            roughness_fade: Slew::new(0.0, f64::INFINITY, 5.0, slow_rate),
            slipping: false,
            bowing: true,
            since_release: 0,
            since_reset: 0,
            settled_cycles: 0,
            slip_period: 0.0,
            steps_to_slow: 0,
            slows_to_slowest: 0,
            static_threshold: 0.8,
            dynamic_level: 0.6,
            slip_amplitude: 0.1,
            slip_depth: 0.18,
            slip_offset: 0.0,
            amplitude: 0.0,
            cycle_jitter: 1.0,
            jitter_range: 0.03,
            velocity_gain: 1.0,
            early_loss: 0.0,
            stroke: 0.0,
            hair_push: 0.0,
            hair_noise: 0.0,
            roughness: 1.0,
            damping: 0.89,
            random: Xorshift128::seeded(seed),
        }
    }

    fn peak(frequency: f32, gain_db: f32) -> Biquad {
        let nyquist = (STRING_RATE / 2.0) as f32;
        Biquad::from_section(design(
            BandKind::Peak,
            frequency.clamp(0.1, 0.999_998 * nyquist) / nyquist,
            PEAK_Q,
            gain_db,
        ))
    }

    /// Stick-slip cycles the bow has settled into while it holds firmly,
    /// 0..5; the controller reads it.
    #[must_use]
    pub fn settled_cycles(&self) -> u32 {
        self.settled_cycles
    }

    /// The length of the last stick-slip cycle, in steps.
    #[must_use]
    pub fn slip_period(&self) -> f32 {
        self.slip_period
    }

    /// How firmly the hair holds the string: a harmonic is held more
    /// lightly.
    fn hold(touch: Option<Touch>) -> f32 {
        match touch {
            None => HOLD,
            Some(touch) if touch.node >= 0.5 => 0.029,
            Some(_) => 0.028,
        }
    }

    /// The bow leaves the string: every state returns to rest, the hold
    /// to what the string asks for now, the stick level to a half and the
    /// slip loss to its ceiling.
    fn lift(&mut self, touch: Option<Touch>) {
        let random = self.random;
        *self = Bow::new(0);
        self.hold.y1 = Self::hold(touch);
        self.stick.value = 0.5;
        self.slip_loss.y1 = SLIP_LOSS;
        self.random = random;
        self.bowing = false;
    }

    /// The slowest values: the slip depth, the stroke's speed, the hair's
    /// push and the peak filter on the output.
    fn slowest(&mut self, c: &BowControl, speed: f32, stick: f32) {
        let f0 = c.frequency;
        self.slip_depth = (0.07 * speed + 0.12).clamp(0.14, 0.19);
        let stroke_rate = (2.0 * f0).clamp(40.0, 6000.0);
        self.direction.set_rise(stroke_rate as f64);
        let follow = (stroke_rate / c.position.max(0.0001) + 1.0).clamp(100.0, OUTPUT_RATE as f32);
        self.direction_follow.set_rise(follow as f64);
        self.direction_follow.set_fall(follow as f64);
        self.hair_push =
            stick.clamp(0.14, 0.51) * c.force.copysign(c.velocity) * (1.66 - c.force_level).clamp(0.5, 1.0) * c.hair;

        let weak = ((2.03 - c.force) - stick.max(0.39)).max(0.0);
        let gain_db = ((0.5 * c.noise + 0.5) + weak * (self.roughness + 1.6)) * c.contact * c.peak;
        let centre = (f0 + 430.0) * (1.0 + c.contact * (speed + 1.1 - self.roughness));
        let state = self.peak.state;
        self.peak = Self::peak(centre, gain_db);
        self.peak.state = state;

        let u = 0.7 * c.noise + 0.4;
        self.jitter_range = 0.04 * u / (speed + 0.35).clamp(0.5, 1.1);
        retune_lowpass(&mut self.speed_noise, f0 as f64 + 1000.0, STRING_RATE / SLOW_STEPS as f64);
    }

    /// The thresholds, from the force, the stick level and where the cycle
    /// stands.
    fn slow(&mut self, c: &BowControl, relative_speed: f32) {
        let speed = c.velocity.abs();
        if speed < 0.01 {
            self.settled_cycles = 0;
        }
        let hold = self.hold.tick(Self::hold(c.touch));
        let stick = self.stick.next(c.stick as f64) as f32;
        let u = 0.7 * c.noise + 0.4;

        let pitch = ((c.frequency + 5000.0) / 5400.0).clamp(0.9, 1.1);
        let grip = ((0.12 * c.force + 0.84 + stick) * self.cycle_jitter).min(2.1);
        let rosin_term = (1.1 - c.rosin) * hold * stick + 0.004;
        let slack = (hold * (stick - 0.76)).max(0.0);
        let wander = self.speed_noise.tick(noise(&mut self.random) * 0.16 * u * c.contact);
        self.velocity_gain = (1.0 + wander) * (1.003 - slack).max(0.9);
        self.amplitude = hold * grip * 10.5 * (c.rosin + 5.5) * pitch * (c.force + 0.026 * c.contact);

        if self.slows_to_slowest == 0 {
            self.slowest(c, speed, stick);
            self.slows_to_slowest = SLOW_STEPS;
        }
        self.slows_to_slowest -= 1;

        // The hair's noise comes in once the motion has settled, and the
        // roughness of the first cycles fades.
        if self.settled_cycles < 3 {
            self.hair_noise = 0.0;
            self.roughness_fade.next(1.0);
        } else {
            self.hair_noise = noise(&mut self.random) * 0.007 * u * c.contact;
            self.roughness = c.contact * self.roughness_fade.next(0.0) as f32;
        }
        self.damping = (c.contact + 0.63).min(0.995);

        // Early in a cycle the string is held harder, so one slip a period
        // wins over two.
        let shortest = (0.982 * c.period_steps - 1.0).max(2.0);
        let age = self.since_release as f32;
        let mut hold_gain = rosin_term + 0.055 * stick * stick + 1.02;
        self.early_loss = 0.0;
        let mut loss_target = if c.touch.is_some() { 0.022 } else { 0.11 };
        if c.touch.is_none() && age < 1.82 * shortest - 1.0 {
            if age < shortest {
                self.early_loss = 0.02;
                hold_gain += rosin_term;
            }
            hold_gain += rosin_term;
            if age < 0.79 * c.period_steps {
                loss_target = 0.006;
            }
        }
        let loss = if self.settled_cycles < 4 {
            self.slip_loss.tick(SLIP_LOSS);
            SLIP_LOSS
        } else {
            self.slip_loss.tick(loss_target).min(SLIP_LOSS)
        };

        let level = ((1.0 - loss) - 0.1 * (stick - 0.8).max(0.0)).clamp(0.94, 0.986) * self.amplitude;
        let rough = 0.011 * self.roughness;
        let before = self.dynamic_level;
        self.dynamic_level = rough + 0.003 + level;
        self.static_threshold = rough + 0.019 + hold_gain * self.amplitude * (rough + 1.0) + self.damping * rosin_term;
        if relative_speed < self.dynamic_level.min(before) {
            self.slip_amplitude = (0.85 - rough) * self.damping * level;
        }
        self.stroke = self.direction.next(1.0) as f32;
    }

    /// One step: `at_bow` is the string's free velocity at the bow.
    #[inline]
    pub fn step(&mut self, c: &BowControl, at_bow: f32) -> BowOut {
        if c.force < LIFTED {
            if self.bowing {
                self.lift(c.touch);
            }
            return BowOut::default();
        }
        self.bowing = true;
        self.since_release = (self.since_release + 1).min(1_000_000);
        self.since_reset = (self.since_reset + 1).min(1_000_000);

        let smoothed = self.velocity_smooth.tick(c.velocity);
        let relative = 0.905 * at_bow + self.velocity_gain * 0.5 * (c.velocity + smoothed);
        if self.steps_to_slow == 0 {
            self.slow(c, relative.abs());
            self.steps_to_slow = SLOW_STEPS;
        }
        self.steps_to_slow -= 1;

        let speed = relative.abs() * (1.0 - self.early_loss * c.contact);
        if !self.slipping && self.static_threshold < speed {
            self.slipping = true;
            if c.contact > 0.8 && self.settled_cycles < 5 {
                self.settled_cycles += 1;
            }
            let shortest = (0.982 * c.period_steps - 1.0).max(2.0);
            // The stroke starts again once a period has passed; under a
            // harmonic, once its part of the period has, and at every
            // slip on the quarter node.
            let (again, counted) = match c.touch {
                None => (shortest <= self.since_reset as f32, true),
                Some(touch) if touch.node <= 0.26 => (true, false),
                Some(touch) => (touch.node as f32 * shortest <= self.since_reset as f32, true),
            };
            if again {
                self.direction.value = -1.0;
                self.stroke = -1.0;
                if counted {
                    self.since_reset = 0;
                }
            }
            self.slip_offset = speed.min(self.dynamic_level);
            self.cycle_jitter = 1.0 + 0.5 * self.jitter_range * noise(&mut self.random);
            self.slip_period = self.since_release as f32;
            self.since_release = 0;
        } else if self.slipping && speed < self.dynamic_level {
            self.slipping = false;
            self.cycle_jitter = 1.0 + self.jitter_range * noise(&mut self.random);
        }
        let friction = if self.slipping {
            self.slip_amplitude * (1.0 - self.slip_depth * friction((speed - self.slip_offset).max(0.0)))
        } else {
            speed
        };

        let follow = self.direction_follow.next(self.stroke as f64) as f32;
        let push = self.hair_noise + self.hair_push * (self.stroke + follow);
        let held = friction.min(speed).copysign(relative);
        let out = self.output.next(((push + held) * self.damping) as f64) as f32;
        BowOut { force: self.peak.tick(out), push: 1.4 * push }
    }
}
