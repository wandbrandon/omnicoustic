//! The plane delay lines: each generator plane, after the bank render,
//! becomes `g(t)·x + d·x[n − N]`, the direct gain `g` ramping from 1 down
//! to a target and the delayed copy joining once the line has seen N
//! samples.
//!
//! * [`Record`]: per key, the ramp time and delay in seconds, the
//!   frequency picking the mode, and the target in dB at strike values
//!   ¼ and ¾.
//! * [`Setup::new`] runs at note-on for each of the key's planes.
//! * [`Line::process`] runs in the voice process after the plane transfer,
//!   with the [`Exp`] ramp.

use dsp::math::db_to_gain;
use dsp::signal::ramp::Exp;

/// The plane-delay parameters of a key that has a plane delay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Record {
    pub ramp_seconds: f32,
    pub delay_seconds: f32,
    pub mode_hz: f32,
    pub db: [f32; 2],
}

/// What setup leaves in a line: its length N, the delayed copy's
/// gain and the direct gain's ramp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Setup {
    pub length: u32,
    pub delayed_gain: f32,
    pub ramp: Exp,
}

impl Setup {
    /// `frequency` holds the strike's mode table (row r, component c at
    /// `r·components + c`), `rows` its primary rows, `positions` each row's
    /// partial number, `strike` the strike position and `rate` the sample
    /// rate. `None` for a table without components, where the trial leaves
    /// the line off.
    pub fn new(
        r: &Record,
        frequency: &[f32],
        components: usize,
        rows: usize,
        positions: &[f32],
        strike: f32,
        rate: f32,
    ) -> Option<Setup> {
        if components == 0 {
            return None;
        }
        let c = if 0.25 <= strike { strike } else { 0.25 };
        let c = if c <= 0.75 { c } else { 0.75 };
        // The row whose component-0 frequency is nearest `mode_hz`; a tie
        // keeps the earlier row.
        let mut best = 0;
        for i in 0..rows {
            if !((r.mode_hz - frequency[components * best]).abs() <= (r.mode_hz - frequency[components * i]).abs()) {
                best = i;
            }
        }
        let f0 = frequency[components * best] / *positions.get(best)?;
        // The delay is a whole number of periods of f0 (at least one),
        // at most 0.1 s; N and the ramp length round to nearest.
        let periods = (r.delay_seconds * f0).round().max(1.0);
        let delay = periods / f0;
        let delay = if delay > 0.1 { 0.1_f32 } else { delay };
        let ramp_samples = (r.ramp_seconds * rate).round() as u32;
        let length = (rate * delay).round() as u32;
        let db = (r.db[1] - r.db[0]).mul_add((c + -0.25) + (c + -0.25), r.db[0]);
        let target = db_to_gain(-db);
        let mut ramp = Exp::default();
        ramp.set(1.0, 0.0);
        ramp.set(target, ramp_samples as f32);
        Some(Setup { length, delayed_gain: 1.0 - ramp.target, ramp })
    }
}

/// One plane's line: its setup, phase, the ring of delayed samples and
/// the ring position.
#[derive(Debug, Clone)]
pub struct Line {
    setup: Setup,
    phase: LinePhase,
    ring: Vec<f32>,
    pos: usize,
}

/// Whether the delayed copy has joined.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinePhase {
    /// A line of length 0 leaves the plane as it is.
    Off,
    /// The ring is filling: the direct gain holds and nothing is delayed yet.
    Filling,
    /// The ring has gone round once: the ramp runs and the copy is added.
    Joined,
}

impl Line {
    pub fn new(setup: Setup) -> Line {
        let phase = if setup.length == 0 { LinePhase::Off } else { LinePhase::Filling };
        Line { setup, phase, ring: vec![0.0; setup.length as usize], pos: 0 }
    }

    /// One block of a plane, in place.
    pub fn process(&mut self, x: &mut [f32]) {
        let n = self.ring.len();
        let next = |p: usize| if p + 1 < n { p + 1 } else { 0 };
        let d = self.setup.delayed_gain;
        let mut pos = self.pos;
        match self.phase {
            LinePhase::Off => return,
            LinePhase::Joined if self.setup.ramp.count == 0 => {
                let g = self.setup.ramp.value;
                for s in x.iter_mut() {
                    let v = *s;
                    *s = g * v + self.ring[pos];
                    self.ring[pos] = v * d;
                    pos = next(pos);
                }
            }
            _ => {
                for s in x.iter_mut() {
                    let v = *s;
                    *s = v * self.setup.ramp.value;
                    if self.phase == LinePhase::Joined {
                        self.setup.ramp.advance();
                        *s += self.ring[pos];
                    }
                    self.ring[pos] = v * d;
                    pos = next(pos);
                    if pos == 0 {
                        self.phase = LinePhase::Joined;
                    }
                }
            }
        }
        self.pos = pos;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// NY Steinway D C4 at strike 0.7043, from the trial: N 545, delayed gain 0.055939138, the ramp from 1 to
    /// 0.94406086 by 0.999988 over 4800 samples, bit for bit.
    #[test]
    fn steinway_d_c4_setup() {
        let r = Record { ramp_seconds: 0.1, delay_seconds: 0.01, mode_hz: 2000.0, db: [0.5, 0.5] };
        let f: Vec<f32> =
            [261.62692, 523.199, 785.30707, 1048.6414, 1312.8751, 1578.4196, 1845.7753, 2114.7722, 2386.2805]
                .iter()
                .flat_map(|&v| [v, v, v])
                .collect();
        let pos: Vec<f32> = (1..=9).map(|k| k as f32).collect();
        let s = Setup::new(&r, &f, 3, 9, &pos, 0.70434356, 48000.0).unwrap();
        assert_eq!(s.length, 545);
        assert_eq!(s.delayed_gain.to_bits(), 0x3d65_2070);
        assert_eq!((s.ramp.value, s.ramp.target.to_bits(), s.ramp.count), (1.0, 0x3f71_adf9, 4800));
        assert_eq!(s.ramp.step.to_bits(), 0x3f7f_ff37);
    }

    #[test]
    fn delayed_copy_joins_after_the_length() {
        let s = Setup { length: 3, delayed_gain: 0.5, ramp: Exp { value: 1.0, target: 1.0, step: 1.0, count: 0 } };
        let mut line = Line::new(s);
        let mut x = [1.0, 2.0, 3.0, 4.0, 5.0];
        line.process(&mut x[..2]);
        line.process(&mut x[2..]);
        assert_eq!(x, [1.0, 2.0, 3.0, 4.5, 6.0]);
    }
}
