//! The string: two travelling velocity waves between the bridge and the
//! finger, with the bow in between (the reference tick `0x169f0c`, stages F and G,
//! and the retune `0x18603c`).
//!
//! The bow sits a fraction β of the open string from the bridge. One delay
//! carries the wave from the bow to the bridge and back (β·T₀), the other
//! from the bow to the finger and back (T − β·T₀), so one trip round both is
//! the period T. Each end reflects with a gain near −1, written here as
//! −g·(x + lowpass(x)) with g near ½, which loses the high partials first.
//! A second, weak path of about half a period is mixed in at both ends with
//! weight m.
//!
//! A plucked or struck string is the same waveguide without the bow: the
//! pluck ([`crate::pluck`]) enters both sides, 1.45 times towards the
//! bridge and once towards the finger, and nothing wobbles.
//!
//! The finger side has three such delays, of which one carries the wave.
//! A wide slur ([`BowedString::slur`]) hands over to the next: the old
//! one fades out in 8 ms at the length it had, the new one fades in from
//! 3 ms to 11 ms while its length runs from the slur's start period to the
//! new note's, and by 25 ms it follows the note as usual. For 5 ms the
//! two together pass 0.64 of the wave.

use crate::STRING_RATE;
use crate::notes::Slur;
use crate::parts::{Delay, Interpolation, Slew, highpass, lowpass, noise, retune_highpass, retune_lowpass};
use dsp::design::eq::{BandKind, design};
use dsp::rng::Xorshift128;
use dsp::signal::biquad::Biquad;
use dsp::signal::one_pole::OnePole;
use serde::{Deserialize, Serialize};

/// String steps between two updates of the slow values.
const CONTROL_STEPS: u32 = 4;
/// The rate of those updates.
const CONTROL_RATE: f64 = STRING_RATE / CONTROL_STEPS as f64;
/// The longest delay, in string steps.
const LONGEST: usize = 60_000;
/// A finger-side delay's gate moves this fast, per second, and rests here
/// while another delay carries the wave.
const GATE_RATE: f64 = 120.0;
const GATE_REST: f64 = -0.36;
/// The reflection gain at the bridge.
const BRIDGE_REFLECTION: f32 = 0.4997;
/// The reflection gain at the finger, per unit of string resonance.
const FINGER_REFLECTION: f64 = 0.4998;
/// The corner of each end's loss filter rises with the string's number.
const LOSS_TRIM: [f64; 4] = [1.0, 1.365, 1.785, 2.275];

/// What the controller sets on a string. All of it may change while the
/// string sounds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StringControl {
    /// The period of the open string and of the stopped note, in seconds.
    pub open_period: f64,
    pub period: f64,
    /// The bow's distance from the bridge over the open string's length.
    pub bow_position: f64,
    /// How firmly the bow holds the string, 0..1: it scales the wobble of
    /// the bow position, the jitter of the period and the weak second path.
    pub contact: f32,
    /// The string resonance, 0.85..0.998: twice the finger end's gain.
    pub resonance: f64,
    /// The corner of the two ends' loss filters, in Hz.
    pub loss_corner: f64,
    /// A finger resting on the string, for a harmonic.
    pub touch: Option<Touch>,
}

/// A finger resting lightly on the string: the string keeps its length
/// and sounds the harmonic whose node the finger is on.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Touch {
    /// Where the finger rests, as a part of the string: ½, ⅓ or ¼.
    pub node: f64,
    /// The length of the string's weak second path over the string's.
    pub length: f64,
}

impl Touch {
    /// The touch for harmonic 2 or 3, on its node.
    #[must_use]
    pub fn on_node(harmonic: u32) -> Self {
        let node = 1.0 / f64::from(harmonic);
        Touch { node, length: node.min(UNTOUCHED) }
    }

    /// The touch a quarter along the string, with the second path at
    /// `1/control` of the string (`control` in 1..10: 4 sits on the node).
    #[must_use]
    pub fn quarter(control: f64) -> Self {
        Touch { node: 0.25, length: 1.0 / control.clamp(1.0, 10.0) }
    }
}

/// The second path's length on a string no finger rests on.
const UNTOUCHED: f64 = 0.501;

impl StringControl {
    /// The loss corner of string `number` (0 is the lowest) at pitch
    /// `frequency`: `trim·(base + 4.2·f)`, 1.35 times higher on a string
    /// that sounds open, lowered by the contact, inside 600 Hz..21.5 kHz.
    /// `base` belongs to the instrument.
    #[must_use]
    pub fn loss_corner(number: usize, frequency: f64, base: f64, contact: f32, stop: Stop) -> f64 {
        let brighter = match stop {
            Stop::Open => 1.35,
            Stop::Fingered => 1.0,
        };
        let trim = LOSS_TRIM[number.min(LOSS_TRIM.len() - 1)] * brighter;
        (trim * (base + 4.2 * frequency) * (1.0 - 0.16 * contact as f64)).clamp(600.0, 21_500.0)
    }

    /// [`Self::loss_corner`] of the one string that plays every note:
    /// `0.85·base + 9.6·f`, lowered by the contact, with no trim and the
    /// open note no brighter.
    #[must_use]
    pub fn single_loss_corner(frequency: f64, base: f64, contact: f32) -> f64 {
        ((0.85 * base + 9.6 * frequency) * (1.0 - 0.16 * contact as f64)).clamp(600.0, 21_500.0)
    }
}

/// The string's finger side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FingerSide {
    /// One delay, read by the cubic.
    One,
    /// Three delays that a wide slur hands the wave along, each read by
    /// linear interpolation (the reference's string with its advanced legato on,
    /// slur or not).
    Three,
}

/// What ends the string at the far side from the bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The nut: the string sounds its open note.
    Open,
    /// A finger.
    Fingered,
}

/// What sets the string moving in one step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Drive {
    /// The bow's two outputs of the step before: the friction's velocity
    /// and the bow hair's push.
    Bow { force: f32, push: f32 },
    /// The pluck generator's output.
    Pluck(f32),
}

/// The string's two outputs for one step.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StringOut {
    /// The velocity the string would have at the bow if the bow let go: the
    /// sum of the two arriving waves.
    pub at_bow: f32,
    /// The signal passed on to the body.
    pub to_body: f32,
}

/// One string as a waveguide, split at the bow.
#[derive(Clone, Debug)]
pub struct BowedString {
    /// Bow to bridge and back, and bow to finger and back.
    bridge_side: Delay,
    finger_side: [Delay; 3],
    /// Which finger-side delay carries the wave, each one's gate (it
    /// runs from −0.36 to 1 and counts from 0), the slur under way and
    /// how far its length still leads the note's: 3 falling to 0.
    line: usize,
    gates: [Slew; 3],
    slur: Slur,
    lead: Slew,
    /// The weak second path, one line per end.
    second_bridge: Delay,
    second_finger: Delay,
    bridge_loss: OnePole,
    finger_loss: OnePole,
    /// The two filters of the body output.
    output_low: OnePole,
    output_high: OnePole,
    position_wobble: Biquad,
    position: Slew,
    finger_gain: Slew,
    second_weight: OnePole,
    second_length: OnePole,
    period_jitter: OnePole,
    /// The waves that arrived at the bow from the finger and from the
    /// bridge, and the outputs of the two delays, all one step old.
    from_finger: f32,
    from_bridge: f32,
    bridge_delayed: f32,
    finger_delayed: f32,
    /// Slow values, refreshed every [`CONTROL_STEPS`] steps.
    weight: f32,
    smear: f32,
    finger_reflection: f32,
    steps_to_control: u32,
    random: Xorshift128,
}

impl BowedString {
    /// A string at rest; `seed` starts its jitter.
    #[must_use]
    pub fn new(seed: u32) -> Self {
        // The wobble's band and the jitter's low-pass are set out for the
        // rate they run at, the control's.
        let nyquist = (CONTROL_RATE / 2.0) as f32;
        BowedString {
            bridge_side: Delay::new(LONGEST, Interpolation::Cubic),
            finger_side: std::array::from_fn(|_| Delay::new(LONGEST, Interpolation::Linear)),
            line: 0,
            gates: [1.0, GATE_REST, GATE_REST].map(|at| Slew::new(at, GATE_RATE, GATE_RATE, STRING_RATE)),
            slur: Slur { start_period: 0.0, period: 0.0 },
            lead: Slew::new(0.0, 80_000.0, GATE_RATE, CONTROL_RATE),
            second_bridge: Delay::new(LONGEST, Interpolation::Linear),
            second_finger: Delay::new(LONGEST, Interpolation::Linear),
            bridge_loss: lowpass(4000.0, STRING_RATE),
            finger_loss: lowpass(4000.0, STRING_RATE),
            output_low: lowpass(3000.0, STRING_RATE),
            output_high: highpass(3000.0, STRING_RATE),
            position_wobble: Biquad::from_section(design(BandKind::BandPass, 1600.0 / nyquist, 1.2, 0.0)),
            position: Slew::new(0.12, 10.0, 10.0, CONTROL_RATE),
            // A string that has not sounded yet reflects 0.33 at the finger.
            finger_gain: Slew::new(0.33, 100.0, 7.0, CONTROL_RATE),
            second_weight: lowpass(11.0, CONTROL_RATE),
            second_length: lowpass(11.0, CONTROL_RATE),
            period_jitter: lowpass(1700.0, CONTROL_RATE),
            from_finger: 0.0,
            from_bridge: 0.0,
            bridge_delayed: 0.0,
            finger_delayed: 0.0,
            weight: 0.02,
            smear: 0.0,
            finger_reflection: 0.0,
            steps_to_control: 0,
            random: Xorshift128::seeded(seed),
        }
    }

    /// A wide slur: the next finger-side delay takes the wave over.
    pub fn slur(&mut self, slur: Slur) {
        self.slur = slur;
        self.line = (self.line + 1) % self.finger_side.len();
        self.lead.value = 3.0;
    }

    /// Sets what the finger side is made of. A string starts with
    /// [`FingerSide::Three`].
    pub fn set_finger_side(&mut self, side: FingerSide) {
        let interpolation = match side {
            FingerSide::One => Interpolation::Cubic,
            FingerSide::Three => Interpolation::Linear,
        };
        for line in &mut self.finger_side {
            line.set_interpolation(interpolation);
        }
    }

    /// Sets the bow down at `position` without the slide there.
    pub fn place_bow(&mut self, position: f64) {
        self.position.value = position;
    }

    /// The slow values and the delay lengths.
    fn control(&mut self, c: &StringControl, plucked: bool) {
        // A string is never longer than it is open (the reference's
        // `T = min(1/f₀, T_open)`): the open note, tuned no sharper than
        // its pitch, sounds at the open length.
        let period = c.period.min(c.open_period);
        let frequency = 1.0 / period;
        // The bow position wobbles by band-passed noise around its slewed
        // target.
        let wobble = self.position_wobble.tick(0.028 * noise(&mut self.random) * c.contact);
        let beta = ((1.0 + wobble as f64) * self.position.next(c.bow_position)).clamp(0.011, 0.29);

        // The weak second path: a resting finger makes it eleven times
        // stronger and sets its length. Under the bow the path follows the
        // bow's hold; a plucked string has it only for a harmonic.
        let (weight, hold) = match (c.touch.is_some(), plucked) {
            (true, false) => (0.121, c.contact),
            (false, false) => (0.011, c.contact),
            (true, true) => (0.154, 1.0),
            (false, true) => (0.0, 1.0),
        };
        self.weight = self.second_weight.tick(weight) * hold;
        let second_length = self.second_length.tick(c.touch.map_or(UNTOUCHED, |touch| touch.length) as f32) as f64;
        self.smear = 0.04 * c.contact;

        retune_lowpass(&mut self.bridge_loss, c.loss_corner, STRING_RATE);
        retune_lowpass(&mut self.finger_loss, c.loss_corner, STRING_RATE);
        retune_lowpass(&mut self.output_low, (1.1 - beta) * (frequency + 950.0), STRING_RATE);
        retune_highpass(&mut self.output_high, frequency + 1900.0, STRING_RATE);
        self.finger_reflection = self.finger_gain.next(FINGER_REFLECTION * c.resonance) as f32;

        // Bow to bridge is β of the open string; the finger side is the
        // rest of the period, less the 1.5 steps the loop spends elsewhere,
        // with a little low-passed jitter.
        let to_bridge = beta * c.open_period;
        let jitter = self.period_jitter.tick(320.0 * noise(&mut self.random) * c.contact) as f64;
        self.bridge_side.set_length(to_bridge * STRING_RATE);
        let follows = (period - to_bridge) * STRING_RATE + (period + 0.003) * jitter - 1.5;
        // After a slur the carrying delay's length runs from the slur's
        // start period to its note's as the gate opens, then joins the
        // note's own.
        let gate = self.gates[self.line].value.clamp(0.0, 1.0);
        let lead = self.lead.next(0.0).clamp(0.0, 1.0);
        let slur = self.slur;
        let slurred = (slur.start_period - (slur.start_period - slur.period) * gate - to_bridge) * STRING_RATE;
        self.finger_side[self.line].set_length(follows - (follows - slurred) * lead);
        let second = period * second_length * STRING_RATE + 0.2;
        self.second_bridge.set_length(second);
        self.second_finger.set_length(second);
    }

    /// One step.
    #[inline]
    pub fn step(&mut self, c: &StringControl, drive: Drive) -> StringOut {
        let (force, push) = match drive {
            Drive::Bow { force, push } => (force, push),
            Drive::Pluck(pluck) => (pluck, 0.45 * pluck),
        };
        if self.steps_to_control == 0 {
            self.control(c, matches!(drive, Drive::Pluck(_)));
            self.steps_to_control = CONTROL_STEPS;
        }
        self.steps_to_control -= 1;
        let m = self.weight;

        // Towards the bridge: the wave from the finger plus the bow.
        let leaving = self.from_finger + force + push;
        let bridge_in = leaving + self.smear * (self.bridge_delayed - leaving);
        self.bridge_delayed = self.bridge_side.tick(bridge_in);
        let second = self.second_bridge.tick(self.from_bridge);
        let lost = self.bridge_loss.tick(self.bridge_delayed);
        self.from_bridge = second * m - (1.0 - m) * BRIDGE_REFLECTION * (self.bridge_delayed + lost);

        // Towards the finger: the wave from the bridge plus the bow.
        let leaving_up = force + self.from_bridge;
        let finger_in = leaving_up + self.smear * (self.finger_delayed - leaving_up);
        let mut delayed = 0.0;
        for (j, (line, gate)) in self.finger_side.iter_mut().zip(&mut self.gates).enumerate() {
            let gate = gate.next(if j == self.line { 1.0 } else { GATE_REST }).clamp(0.0, 1.0) as f32;
            delayed += line.tick(finger_in * gate);
        }
        self.finger_delayed = delayed;
        let second = self.second_finger.tick(self.from_finger);
        let lost = self.finger_loss.tick(self.finger_delayed);
        self.from_finger = second * m - (1.0 - m) * self.finger_reflection * (self.finger_delayed + lost);

        // The body hears the bow's edge and the wave at the bridge under
        // the bow, and only what enters the bridge side from a pluck.
        let to_body = match drive {
            Drive::Bow { .. } => {
                let high = self.output_high.tick(force);
                let low = self.output_low.tick(self.bridge_delayed);
                -(leaving + 0.66 * (high + 0.1 * self.bridge_delayed - low) + 2.5 * push)
            }
            Drive::Pluck(_) => -0.7 * (leaving + push),
        };
        StringOut { at_bow: -(self.from_bridge + self.from_finger), to_body }
    }
}
