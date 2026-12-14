//! One string voice: the bow and the string in their loop, or the string
//! and its pluck, three steps per output sample, running while it is
//! played and until it has rung out (the reference tick `0x169f0c`, stages B, D, E,
//! J and L).

use crate::bow::{Bow, BowControl, BowOut};
use crate::notes::Slur;
use crate::parts::{Slew, pole};
use crate::pluck::{Kind, Pluck, PluckOut, Strike};
use crate::string::{BowedString, Drive, FingerSide, StringControl};
use crate::{STEPS, STRING_RATE};

/// A string and its bow, with the follower that tells when it has rung out.
#[derive(Clone, Debug)]
pub struct Voice {
    string: BowedString,
    bow: Bow,
    /// The bow's outputs of the step before.
    fed: BowOut,
    pluck: Pluck,
    /// The pluck's output of the step before, and the string's signal it
    /// reads.
    plucked: PluckOut,
    signal: f32,
    /// The size of the string's signal, followed by a 5 Hz low-pass.
    level: f64,
    /// The follower's pole.
    level_pole: f64,
    ran: bool,
    /// The last step did not run: the voice starts afresh.
    stopped: bool,
    /// What moves the string, from the bow (0) to the pluck (1): a
    /// string that rings through a change of the way of playing crosses
    /// over in 10 ms, one that starts afresh is there at once.
    mover: Slew,
}

/// The follower's corner, in Hz.
const LEVEL_CORNER: f64 = 5.0;
/// A released voice runs on while its followed level is above this
/// (−192 dB).
const RUNS_ABOVE: f64 = 2.511_887e-10;
/// How fast a ringing string passes from the bow to the pluck or back,
/// per second.
const MOVER_RATE: f64 = 100.0;
/// The pluck's generator runs while the string is this far over to it.
const PLUCKS_ABOVE: f32 = 0.001;
/// A follower whose input and level are both at or under this is at rest.
const AT_REST: f64 = 1e-6;

impl Voice {
    /// A voice at rest; `seed` starts its string's and bow's noise.
    #[must_use]
    pub fn new(seed: u32) -> Self {
        Voice {
            string: BowedString::new(seed),
            bow: Bow::new(seed.wrapping_add(1)),
            fed: BowOut::default(),
            pluck: Pluck::new(seed.wrapping_add(100)),
            plucked: PluckOut::default(),
            signal: 0.0,
            level: 0.0,
            level_pole: f64::from(pole(LEVEL_CORNER, STRING_RATE)),
            ran: false,
            stopped: true,
            mover: Slew::new(0.0, MOVER_RATE, MOVER_RATE, STRING_RATE),
        }
    }

    /// Stick-slip cycles the bow has settled into, 0..5.
    #[must_use]
    pub fn settled_cycles(&self) -> u32 {
        self.bow.settled_cycles()
    }

    /// The length of the bow's last stick-slip cycle, in string steps.
    #[must_use]
    pub fn slip_period(&self) -> f32 {
        self.bow.slip_period()
    }

    /// Sets what the string's finger side is made of.
    pub fn set_finger_side(&mut self, side: FingerSide) {
        self.string.set_finger_side(side);
    }

    /// A wide slur is handed over to a fresh length of the string.
    pub fn slur(&mut self, slur: Slur) {
        self.string.slur(slur);
    }

    /// Sets the bow down at `position` on the string.
    pub fn place_bow(&mut self, position: f64) {
        self.string.place_bow(position);
    }

    /// Whether any step of the last tick ran: the voice was bowed or still
    /// ringing.
    #[must_use]
    pub fn ran(&self) -> bool {
        self.ran
    }

    /// Plucks or strikes the string: it sounds 2 ms on, in
    /// [`Self::tick_plucked`].
    pub fn strike(&mut self, kind: Kind, strike: Strike) {
        self.pluck.strike(kind, strike);
    }

    /// The string's own signal in the last step that ran.
    #[must_use]
    pub fn signal(&self) -> f32 {
        self.signal
    }

    /// The noise of the last pluck, as the chain after the strings takes
    /// it.
    #[must_use]
    pub fn pluck_noise(&self) -> f32 {
        self.pluck.weight() * self.plucked.noise
    }

    /// One output sample at 44.1 kHz: the string's signal for the body in
    /// each of the three steps. A step runs while the string is `bowed` or
    /// its followed level `F` says it still rings,
    /// `F[n] = |y[n]| − (|y[n]| − F[n − 1])·c`; a step that does not run
    /// gives 0 and leaves the string as it is.
    pub fn tick(&mut self, bowed: Bowed, string: &StringControl, bow: &BowControl) -> [f32; STEPS] {
        self.run(bowed == Bowed::Yes, |voice| {
            // A string that still rings from a pluck passes over to the
            // bow: the pluck's generator runs on while it does.
            let over = voice.move_towards(0.0);
            let BowOut { force, push } = voice.fed;
            let force = if over > PLUCKS_ABOVE {
                voice.plucked = voice.pluck.step(
                    string.period.min(string.open_period),
                    string.bow_position * string.open_period,
                    bowed == Bowed::Yes,
                    voice.signal,
                );
                force + (voice.plucked.to_string - force) * over
            } else {
                force
            };
            let s = voice.string.step(string, Drive::Bow { force, push });
            voice.fed = voice.bow.step(bow, s.at_bow);
            voice.signal = s.at_bow;
            s.to_body
        })
    }

    /// [`Self::tick`] for a string that is plucked or struck: it runs
    /// while a key holds its note (`gate`) and until it has rung out;
    /// `held` tells whether any key or the pedal is down, which keeps a
    /// pizzicato from being damped.
    pub fn tick_plucked(&mut self, gate: bool, held: bool, string: &StringControl) -> [f32; STEPS] {
        self.run(gate, |voice| {
            // A string that still rings from the bow passes over to the
            // pluck, whose generator starts once it is a little way over.
            let over = voice.move_towards(1.0);
            if over > PLUCKS_ABOVE {
                voice.plucked = voice.pluck.step(
                    string.period.min(string.open_period),
                    string.bow_position * string.open_period,
                    held,
                    voice.signal,
                );
            }
            let s = voice.string.step(string, Drive::Pluck(voice.plucked.to_string * over));
            voice.signal = s.at_bow;
            s.to_body
        })
    }

    /// One step of the passage between bow (0) and pluck (1) towards
    /// `target`; a voice that starts afresh is there at once.
    fn move_towards(&mut self, target: f64) -> f32 {
        if std::mem::take(&mut self.stopped) {
            self.mover.value = target;
        }
        self.mover.next(target) as f32
    }

    /// The three steps of a tick, each run by `step` while the string is
    /// `played` or still rings.
    fn run(&mut self, played: bool, mut step: impl FnMut(&mut Self) -> f32) -> [f32; STEPS] {
        self.ran = false;
        std::array::from_fn(|_| {
            let runs = played || self.level > RUNS_ABOVE;
            let out = if runs {
                step(self)
            } else {
                self.stopped = true;
                0.0
            };
            self.ran |= runs;
            let size = f64::from(out.abs());
            self.level =
                if size > AT_REST || self.level > AT_REST { size - (size - self.level) * self.level_pole } else { 0.0 };
            out
        })
    }
}

/// Whether the bow plays the string this tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bowed {
    Yes,
    No,
}
