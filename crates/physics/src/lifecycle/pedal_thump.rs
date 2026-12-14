//! The sustain pedal's thump: a pedal that reaches the end of its travel
//! knocks against its stop, and the knock is louder the faster the pedal
//! was moving.
//!
//! * The pedal works between MIDI 25 and 95: its position along that
//!   travel is `x = clamp((v − 25/127) / (70/127), 0, 1)`, 0 up, 1 down.
//! * Speed is only known from a pedal that sends the points in between.
//!   Until one arrives the pedal is taken for an on/off switch, whose
//!   jumps carry no speed, so it never thumps.
//! * When `x` reaches an end, the speed `s` is the fastest average approach
//!   over the last 50 ms (and at least over the last step), as a fraction
//!   of a full stroke in 30 ms, at most 1. On a continuous pedal a jump
//!   straight from the other end, more than 10 ms after the last change, is
//!   a full-speed stroke. A direct jump over more than 0.6 of the travel
//!   carries no speed and gives no thump.
//! * The thump's level is `10^(A·(s − 1)/20)`: 0 dB at full speed, falling
//!   A dB to standstill, with A = 40 dB pressing down and 30 dB letting up.
use std::collections::VecDeque;

/// The pedal's working travel in MIDI values.
const TRAVEL_START: f32 = 25.0 / 127.0;
const TRAVEL_END: f32 = 95.0 / 127.0;
/// A full stroke this fast is the loudest thump, seconds.
const FULL_STROKE_SECONDS: f64 = 0.03;
/// The approach is looked at over this long, seconds.
const APPROACH_SECONDS: f64 = 0.05;
/// A jump between the ends sooner than this after the last change is no
/// stroke, seconds.
const MIN_STROKE_SECONDS: f64 = 0.01;
/// A direct jump over more than this share of the travel carries no speed.
const JUMP: f32 = 0.6;
/// The thump's range from full speed to standstill, dB.
const PRESS_RANGE_DB: f32 = 40.0;
const RELEASE_RANGE_DB: f32 = 30.0;
/// Points kept: far more than a stroke over 50 ms leaves.
const HISTORY: usize = 64;

/// A thump to play: which way the pedal moved and the level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thump {
    /// Pressed down (else let up).
    pub press: bool,
    pub level: f32,
}

/// The pedal's recent positions along its travel.
#[derive(Debug, Clone)]
pub struct PedalTravel {
    /// (time s, position clamped to the travel, position unclamped),
    /// oldest first; only changes of the clamped position are kept.
    history: VecDeque<(f64, f32, f32)>,
    /// No value between up and down has arrived yet.
    switch: bool,
}

impl Default for PedalTravel {
    fn default() -> Self {
        Self { history: VecDeque::with_capacity(HISTORY), switch: true }
    }
}

impl PedalTravel {
    /// The pedal moved to `value` (0..=1) at `time` (s): the thump it gives,
    /// if any.
    pub fn move_to(&mut self, time: f64, value: f32) -> Option<Thump> {
        if value != 0.0 && value != 1.0 {
            self.switch = false;
        }
        let raw = (value - TRAVEL_START) / (TRAVEL_END - TRAVEL_START);
        let x = raw.clamp(0.0, 1.0);
        if self.history.back().is_some_and(|&(_, last, _)| last == x) {
            return None;
        }
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back((time, x, raw));
        let at_end = x == 0.0 || x == 1.0;
        let n = self.history.len();
        if n < 3 || !at_end {
            return None;
        }
        let (t_prev, x_prev, _) = self.history[n - 2];
        let speed = if !self.switch && (x_prev == 0.0 || x_prev == 1.0) {
            // A continuous pedal jumping from end to end: a full stroke.
            (time - t_prev > MIN_STROKE_SECONDS).then_some(1.0)?
        } else {
            // The approach: the points before, each farther from here.
            let mut reach = 0f32;
            let mut points = 1;
            for &(_, xk, _) in self.history.iter().rev().skip(1) {
                let d = (xk - x).abs();
                if d < reach {
                    break;
                }
                reach = d;
                points += 1;
            }
            if reach > JUMP && points < 3 {
                return None;
            }
            // The fastest average speed into the end: from the last point,
            // and from any point within the last 50 ms.
            let speed_from = |&(tk, _, rk): &(f64, f32, f32)| {
                let dt = time - tk;
                if dt <= 0.0 { 0.0 } else { ((raw - rk).abs() as f64 * FULL_STROKE_SECONDS / dt).min(1.0) as f32 }
            };
            let last = speed_from(&self.history[n - 2]);
            self.history
                .iter()
                .rev()
                .skip(2)
                .take_while(|&&(tk, _, _)| time - tk <= APPROACH_SECONDS)
                .map(speed_from)
                .fold(last, f32::max)
        };
        if speed <= 0.0 {
            return None;
        }
        let press = x == 1.0;
        let range = if press { PRESS_RANGE_DB } else { RELEASE_RANGE_DB };
        Some(Thump { press, level: 10f32.powf(range * (speed - 1.0) / 20.0) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_switch_pedal_never_thumps() {
        let mut p = PedalTravel::default();
        for (i, v) in [1.0, 0.0, 1.0, 0.0, 1.0].into_iter().enumerate() {
            assert_eq!(p.move_to(i as f64, v), None);
        }
    }

    #[test]
    fn a_continuous_pedal_thumps_at_full_level_on_a_jump() {
        let mut p = PedalTravel::default();
        assert_eq!(p.move_to(0.3, 0.5), None);
        assert_eq!(p.move_to(0.4, 0.0), None);
        assert_eq!(p.move_to(1.0, 1.0), Some(Thump { press: true, level: 1.0 }));
        assert_eq!(p.move_to(3.0, 0.0), Some(Thump { press: false, level: 1.0 }));
    }

    #[test]
    fn a_slow_stroke_is_quieter() {
        let mut p = PedalTravel::default();
        // Down over 0.3 s through the travel: a tenth of full speed.
        let steps = 10;
        let mut last = None;
        for i in 0..=steps {
            let v = TRAVEL_START + (TRAVEL_END - TRAVEL_START) * i as f32 / steps as f32;
            last = p.move_to(0.03 * i as f64, v);
        }
        let t = last.expect("the end of the travel thumps");
        assert!(t.press);
        // 40 dB · (0.1 − 1) below full: −36 dB.
        assert!((20.0 * t.level.log10() + 36.0).abs() < 0.5, "{}", 20.0 * t.level.log10());
    }
}
