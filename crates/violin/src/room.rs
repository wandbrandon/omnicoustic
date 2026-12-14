//! The output stage: the dry signal becomes two channels through a short
//! all-pass, one early reflection per side and a small room (the reference tick
//! `0x169f0c`, the stereo branch, and the room `0x44c44`; decoded).
//!
//! The room is a Schroeder-Moorer reverberator: per side four parallel
//! combs whose feedback passes a one-pole low-pass, then two all-passes in
//! series; the two sides are mixed by the width and added to the input.
//!
//! Last comes the plug-in's master stage, which sits outside the decoded
//! model: the main volume and, per side, a first-order high-pass and
//! low-pass. Its corners are measured, as the transfer from the model's
//! recorded output to the plug-in's (a fit within 0.05 % at every partial
//! of two recordings), not read from the code.
//!
//! Between the two sits the activity meter (process call `0x1a942c`, read
//! from the running plug-in): once per host block it takes the peak of
//! each side of the model's output, lets its level jump up to a peak and
//! fall 0.1 a second towards a lower one, and calls the instrument active
//! while the level after the left side plus the level after the right is
//! above 1e-4. While it is not, the reflections and the room are left out;
//! the instrument reads it to stop when no key is down.

use crate::controller::MODEL_RATE;
use crate::parts::{Delay, Interpolation, highpass, lowpass};
use dsp::math::db_to_gain;
use dsp::signal::one_pole::OnePole;
use dsp::signal::ring::Ring;
use serde::{Deserialize, Serialize};

/// The all-pass ahead of the reflections: its delay in samples and gain.
const SMEAR: usize = 13;
const SMEAR_GAIN: f32 = 0.65;
/// The corner of the reflections' low-pass, in Hz.
const REFLECTION_CORNER: f64 = 7000.0;
/// The room's comb and all-pass lengths, left then right, in samples.
const COMBS: [[usize; 4]; 2] = [[1188, 1277, 1356, 1422], [1210, 1299, 1378, 1444]];
const ALL_PASSES: [[usize; 2]; 2] = [[441, 341], [463, 363]];
/// The room's input gain, and the gain on what it passes straight on.
const ROOM_FEED: f32 = 0.015;
const ROOM_DRY: f32 = 1.08;
/// The output never reaches full scale.
const CEILING: f32 = 0.9999;
/// The activity meter: how fast its level falls, per second and side, and
/// the sum of the two sides' levels the instrument is active above.
const METER_FALL: f64 = 0.1;
const ACTIVE_ABOVE: f64 = 1e-4;

/// The output stage's settings. The defaults are the reference's.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The early reflections' level, 0..1, and their delays left and
    /// right, in seconds.
    pub early_reflections: f32,
    pub reflection_delays: [f64; 2],
    /// The gain of each side: half each in the middle, `½·(1 ∓ p)` with
    /// the pan `p` in −1..1 (see [`Settings::pan`]).
    pub side_gains: [f32; 2],
    /// The room: its share of the output in per cent, its time (0..1), the
    /// loss of highs in its combs (0..1) and its width (0..1).
    pub room_mix: f32,
    pub room_time: f32,
    pub room_damping: f32,
    pub room_width: f32,
    /// The model's output level.
    pub level: f32,
    /// The main volume, in dB, and the corners of the master stage's
    /// high-pass and low-pass, in Hz.
    pub volume_db: f32,
    pub master_band: [f64; 2],
    /// The host's block length in samples: the activity meter reads the
    /// output once per block.
    pub host_block: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            early_reflections: 0.5,
            reflection_delays: [0.03, 1_563.545_214 / MODEL_RATE],
            side_gains: [0.5; 2],
            room_mix: 18.0,
            room_time: 0.6,
            room_damping: 0.12,
            room_width: 0.8,
            level: 1.0,
            volume_db: -3.0,
            master_band: [36.0, 18_000.0],
            host_block: 256,
        }
    }
}

impl Settings {
    /// The settings with the instrument panned to `p`, −1 (left) to 1
    /// (right): the sides' gains are `½·(1 − p)` and `½·(1 + p)`, as
    /// measured on the reference's pan (all four of its pan types, room simulator
    /// off).
    #[must_use]
    pub fn pan(self, p: f32) -> Self {
        Settings { side_gains: [0.5 * (1.0 - p), 0.5 * (1.0 + p)], ..self }
    }

    /// The main volume in dB at the position `x` of its control, 0..1:
    /// `100·(x^0.2 − 1)`, as the reference's control shows it (−3 dB at 0.8587).
    #[must_use]
    pub fn volume_at(x: f32) -> f32 {
        100.0 * (x.powf(0.2) - 1.0)
    }
}

/// A comb whose feedback passes a one-pole low-pass:
/// `y[n] = x[n − N] + g·L(y[n − N])`.
#[derive(Clone, Debug)]
struct DampedComb {
    line: Ring<f32>,
    length: usize,
    damped: f32,
}

impl DampedComb {
    fn new(length: usize) -> Self {
        DampedComb { line: Ring::new(length), length, damped: 0.0 }
    }

    #[inline]
    fn tick(&mut self, x: f32, feedback: f32, damping: f32) -> f32 {
        let y = self.line.past(self.length - 1);
        self.damped = (1.0 - damping) * y + damping * self.damped;
        self.line.push(x + feedback * self.damped);
        y
    }
}

/// The all-pass `y[n] = v[n − N] − x[n]`, `v[n] = x[n] + ½·v[n − N]`.
#[derive(Clone, Debug)]
struct AllPass {
    line: Ring<f32>,
    length: usize,
}

impl AllPass {
    fn new(length: usize) -> Self {
        AllPass { line: Ring::new(length), length }
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let back = self.line.past(self.length - 1);
        self.line.push(x + 0.5 * back);
        back - x
    }
}

/// One side of the room.
#[derive(Clone, Debug)]
struct Side {
    combs: [DampedComb; 4],
    all_passes: [AllPass; 2],
    low_cut: OnePole,
    high_cut: OnePole,
}

impl Side {
    fn new(combs: [usize; 4], all_passes: [usize; 2]) -> Self {
        Side {
            combs: combs.map(DampedComb::new),
            all_passes: all_passes.map(AllPass::new),
            low_cut: highpass(150.0, MODEL_RATE),
            high_cut: lowpass(8000.0, MODEL_RATE),
        }
    }

    /// The side's reverberation of `x`.
    #[inline]
    fn reverberate(&mut self, x: f32, feedback: f32, damping: f32) -> f32 {
        let sum: f32 = self.combs.iter_mut().map(|comb| comb.tick(x, feedback, damping)).sum();
        self.all_passes.iter_mut().fold(sum, |y, all_pass| all_pass.tick(y))
    }

    /// The side's share of the mix, with its lows and highs cut.
    #[inline]
    fn colour(&mut self, wet: f32) -> f32 {
        self.high_cut.tick(self.low_cut.tick(wet))
    }
}

/// A reflection's delay line, `seconds` long.
fn reflection(seconds: f64) -> Delay {
    let samples = seconds * MODEL_RATE;
    let mut line = Delay::new(samples.ceil() as usize + 1, Interpolation::Linear);
    line.set_length(samples);
    line
}

/// The output stage's delays, room and master filters.
#[derive(Clone, Debug)]
pub struct Room {
    settings: Settings,
    smear: Ring<f32>,
    reflections: [Delay; 2],
    reflection_loss: [OnePole; 2],
    reflection_gain: f32,
    sides: [Side; 2],
    /// The room's feedback, and the gains of a side's own reverberation
    /// and of the other side's in its output.
    feedback: f32,
    own: f32,
    other: f32,
    master: [[OnePole; 2]; 2],
    volume: f32,
    /// The activity meter: the peak of each side of the model's output in
    /// the block under way, the samples of that block so far, the level,
    /// and what the last block made of it.
    peaks: [f32; 2],
    block_samples: usize,
    meter: f64,
    active: bool,
}

impl Room {
    /// A silent output stage.
    #[must_use]
    pub fn new(settings: Settings) -> Self {
        let mut room = Room {
            settings,
            smear: Ring::new(SMEAR),
            reflections: settings.reflection_delays.map(reflection),
            reflection_loss: [lowpass(REFLECTION_CORNER, MODEL_RATE); 2],
            reflection_gain: 0.0,
            sides: [Side::new(COMBS[0], ALL_PASSES[0]), Side::new(COMBS[1], ALL_PASSES[1])],
            feedback: 0.0,
            own: 0.0,
            other: 0.0,
            master: [[highpass(settings.master_band[0], MODEL_RATE), lowpass(settings.master_band[1], MODEL_RATE)]; 2],
            volume: 0.0,
            peaks: [0.0; 2],
            block_samples: 0,
            meter: 0.0,
            active: false,
        };
        room.set_gains();
        room
    }

    /// Changes the settings while it sounds. The reflections' delays and
    /// the master stage's corners start afresh if they change; the rest
    /// carries on.
    pub fn set_settings(&mut self, settings: Settings) {
        if settings.reflection_delays != self.settings.reflection_delays {
            self.reflections = settings.reflection_delays.map(reflection);
        }
        if settings.master_band != self.settings.master_band {
            let [low, high] = settings.master_band;
            self.master = [[highpass(low, MODEL_RATE), lowpass(high, MODEL_RATE)]; 2];
        }
        self.settings = settings;
        self.set_gains();
    }

    /// The gains the settings give.
    fn set_gains(&mut self) {
        let s = &self.settings;
        let wet = 0.03 * s.room_mix;
        self.reflection_gain = 0.3 * s.early_reflections + 0.15;
        self.feedback = 0.7 + 0.28 * s.room_time;
        self.own = wet * 0.5 * (1.0 + s.room_width);
        self.other = wet * 0.5 * (1.0 - s.room_width);
        self.volume = db_to_gain(s.volume_db);
    }

    /// Whether the last host block's output kept the instrument active.
    #[must_use]
    pub fn active(&self) -> bool {
        self.active
    }

    /// One sample of the dry signal in, the left and right outputs.
    pub fn tick(&mut self, dry: f32) -> [f32; 2] {
        let mut sides = self.settings.side_gains.map(|gain| gain * dry);
        if self.active {
            // The all-pass: v[n] = x[n] − g·v[n − N], y[n] = v[n − N] + g·v[n].
            let back = self.smear.past(SMEAR - 1);
            let v = dry - SMEAR_GAIN * back;
            self.smear.push(v);
            let smeared = back + SMEAR_GAIN * v;
            for (i, side) in sides.iter_mut().enumerate() {
                let reflection = self.reflection_loss[i].tick(self.reflections[i].tick(smeared));
                *side += self.settings.side_gains[i] * self.reflection_gain * reflection;
            }
        }
        if self.active && self.own + self.other > 0.003 {
            let s = self.settings;
            let feed = ROOM_FEED * (sides[0] + sides[1]);
            let [left, right] = &mut self.sides;
            let wet = [
                left.reverberate(feed, self.feedback, s.room_damping),
                right.reverberate(feed, self.feedback, s.room_damping),
            ];
            sides[0] = ROOM_DRY * sides[0] + left.colour(self.own * wet[0] + self.other * wet[1]);
            sides[1] = ROOM_DRY * sides[1] + right.colour(self.own * wet[1] + self.other * wet[0]);
        }
        self.master(sides.map(|side| (side * self.settings.level).clamp(-CEILING, CEILING)))
    }

    /// One sample while the instrument is stopped: the model gives
    /// nothing and the master stage rings out.
    pub fn rest(&mut self) -> [f32; 2] {
        self.master([0.0; 2])
    }

    /// The master stage on one sample of the model's output, which the
    /// activity meter reads on the way.
    fn master(&mut self, model: [f32; 2]) -> [f32; 2] {
        for (peak, side) in self.peaks.iter_mut().zip(model) {
            *peak = peak.max(side.abs());
        }
        self.block_samples += 1;
        if self.block_samples >= self.settings.host_block {
            self.end_block();
        }
        let mut out = [0.0; 2];
        for ((out, side), [low_cut, high_cut]) in out.iter_mut().zip(model).zip(&mut self.master) {
            *out = self.volume * high_cut.tick(low_cut.tick(side));
        }
        out
    }

    /// The host's block ends: the meter's level takes the left side's
    /// peak and then the right side's, and the two levels are summed.
    fn end_block(&mut self) {
        let fall = METER_FALL * self.block_samples as f64 / MODEL_RATE;
        let mut sum = 0.0;
        for peak in std::mem::take(&mut self.peaks) {
            self.meter = f64::from(peak).max(self.meter - fall);
            sum += self.meter;
        }
        self.active = sum > ACTIVE_ABOVE;
        self.block_samples = 0;
    }
}
