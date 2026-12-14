//! From the bridge to the dry signal: what the instrument's wood and air do
//! to the strings' sum (the reference tick `0x169f0c` after the voice loop; decoded
//! and checked stage by stage).
//!
//! Per output sample, with the strings' sum `u` at three times the rate:
//!
//! 1. `u` passes a 14.2 kHz low-pass at the string rate and is taken once
//!    per sample, times the input gain and the smoothed bow level.
//! 2. Four equaliser bands that follow the note and the bow: a high shelf,
//!    a dip one kHz above the note, a presence peak that grows with the
//!    bow's drive, and a low shelf under the note.
//! 3. 44 samples later the signal gets the bow's hiss, a peak at the
//!    bow-to-bridge resonance and a peak that opens with the bow's hold.
//! 4. An echo two periods long feeds back through a 5.8 kHz low-pass, and
//!    two short inverted reflections add a band of their own.
//! 5. The body filters that, together with the open strings ringing along.
//! 6. A leveller `y/(1 + 0.88·|y|)` on a 65 Hz follower, a soft saturation
//!    of the highs worked at twice the rate, and a last peak at 10.44 kHz.
//!
//! Every sixth sample the voicing (the bands' corners and gains, the echo's
//! length, the hiss) is worked out anew from the note and the bow.
//!
//! Plucked and struck strings skip what belongs to the bow (the 44
//! samples, the hiss, the bow-to-bridge peak, the swell), take fixed
//! corners for the high shelf and the presence peak, add the pluck's own
//! noise, and pass one more peak after the saturation.

use crate::body::{self, Body};
use crate::controller::{Bowing, CONTROL_CALLS, CONTROL_RATE, MODEL_RATE, STRINGS};
use crate::parts::{Biquad, Delay, Interpolation, Slew, highpass, lowpass, noise};
use crate::pluck::Kind;
use crate::{STEPS, STRING_RATE};
use dsp::design::cookbook::Shape;
use dsp::rng::Xorshift128;
use dsp::signal::one_pole::OnePole;
use dsp::signal::ring::Ring;
use serde::{Deserialize, Serialize};

/// The equaliser stays this many samples ahead of the stages after it.
const LAG: usize = 44;
/// The two reflections' delays in samples, and the gain they return with.
const REFLECTIONS: [usize; 2] = [386, 414];
const REFLECTION: f32 = 0.48;
/// The echo's line, in samples.
const LONGEST_ECHO: usize = 10_000;
/// A follower whose input and level are both at or under this is at rest.
const AT_REST: f32 = 1e-6;

/// The chain's settings. The defaults are the reference's.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The gain on the strings' sum.
    pub gain: f32,
    /// The bow's noise, 0..1.
    pub bow_noise: f32,
    /// How loud the open strings ring along, 0..1.
    pub open_strings: f32,
    /// The level the highs saturate around; under 0.011 they do not.
    pub saturation: f32,
    pub mute: Mute,
    /// The player's equaliser, when it is on.
    pub tone: Option<Tone>,
    /// The peaks on two of the note's harmonics, when they are on.
    pub timbre: Option<Timbre>,
    /// The body: the one of the instrument's the preset names
    /// ([`crate::preset::Preset::body`]), so a stored preset does not hold it.
    #[serde(skip)]
    pub body: body::Settings,
    /// One string plays every note (the instrument sets this from its
    /// string model): the register follows the pitch, not the string.
    pub single: bool,
}

/// The equaliser after the body: a low shelf at 360 Hz, a peak whose
/// centre is set and a high shelf at 4150 Hz. The shapes are measured on
/// the reference's equaliser from outside, partial by partial on a held note (a
/// fit within 0.2 dB), not read from its code.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tone {
    /// The low shelf's gain, in dB.
    pub low_db: f64,
    /// The peak's gain in dB and its centre in Hz.
    pub mid_db: f64,
    pub mid_hz: f64,
    /// The high shelf's gain, in dB.
    pub high_db: f64,
}

impl Tone {
    const LOW: (f64, f64) = (360.0, 0.7);
    const MID_Q: f64 = 0.6;
    const HIGH: (f64, f64) = (4150.0, 0.7);

    /// The three sections, low to high.
    fn sections(&self) -> [Biquad; 3] {
        let band = |shape, f, q| Biquad::new(shape, f, q, MODEL_RATE);
        [
            band(Shape::LowShelf { gain_db: self.low_db }, Self::LOW.0, Self::LOW.1),
            band(Shape::Peak { gain_db: self.mid_db }, self.mid_hz, Self::MID_Q),
            band(Shape::HighShelf { gain_db: self.high_db }, Self::HIGH.0, Self::HIGH.1),
        ]
    }
}

/// Two peaks that follow the note: each sits on one of its harmonics.
/// Their width is measured on the reference's from outside, as [`Tone`]'s shapes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Timbre {
    /// The harmonics the peaks sit on, 1 the fundamental.
    pub harmonics: [u8; 2],
    /// The peaks' gains, in dB.
    pub gains_db: [f64; 2],
}

impl Timbre {
    const Q: f64 = 2.5;

    /// The peaks' gains: both on one harmonic take three quarters each.
    fn gains(&self) -> [f64; 2] {
        let share = if self.harmonics[0] == self.harmonics[1] { 0.75 } else { 1.0 };
        self.gains_db.map(|gain| share * gain)
    }
}

/// The mute on the bridge (sordino).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mute {
    Off,
    /// The dip above the note is twice as deep, and the air shelf sits
    /// lower and 3 dB further down.
    On,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            gain: 0.06,
            bow_noise: 0.5,
            open_strings: 0.5,
            saturation: 0.3,
            mute: Mute::Off,
            tone: None,
            timbre: None,
            body: body::Settings::default(),
            single: false,
        }
    }
}

/// One open string as it rings along with the played one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpenString {
    /// The open string's period, in seconds.
    pub period: f64,
    /// The gain of one trip along the string, under 1.
    pub feedback: f32,
    /// The corner of the trip's low-pass, in Hz.
    pub corner: f64,
}

/// What the chain reads from the rest of the instrument in one sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Input {
    /// The strings' sum at the bridge in each of the sample's steps.
    pub bridge: [f32; STEPS],
    pub bowing: Bowing,
    /// The bow's level, 0.1..1: low while the bow hardly moves.
    pub level: f32,
    /// The string the note is on, and its period in seconds.
    pub string: usize,
    pub period: f64,
    /// The length of that string's last stick-slip cycle, in string steps.
    pub slip_period: f32,
    /// The time a wave takes from the bow to the bridge, in seconds.
    pub bow_to_bridge: f64,
    /// The strings are plucked or struck, not bowed.
    pub plucked: Option<Plucked>,
}

/// What the chain reads of plucked or struck strings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plucked {
    pub kind: Kind,
    /// The strings' pluck pulses, summed
    /// ([`crate::voice::Voice::pluck_noise`]).
    pub noise: f32,
    /// The last pluck's strength, 0..127, falling 200 a second.
    pub strength: f32,
}

impl Input {
    /// The floats in a row of a table of inputs.
    pub const COLUMNS: usize = 14;

    /// The input of bowed strings as a row of floats: the bridge's steps, the bowing
    /// (settled cycles, fastest, loudest, friction, contact, change), the
    /// level, the string, its period, the slip period and the time from
    /// the bow to the bridge.
    #[must_use]
    pub fn to_row(&self) -> [f32; Self::COLUMNS] {
        let [u0, u1, u2] = self.bridge;
        let bow = self.bowing;
        [
            u0,
            u1,
            u2,
            bow.settled_cycles as f32,
            bow.fastest,
            bow.loudest,
            bow.friction,
            bow.contact,
            bow.change,
            self.level,
            self.string as f32,
            self.period as f32,
            self.slip_period,
            self.bow_to_bridge as f32,
        ]
    }

    /// The input a row of [`Self::to_row`] holds.
    #[must_use]
    pub fn from_row(row: &[f32; Self::COLUMNS]) -> Self {
        Input {
            bridge: [row[0], row[1], row[2]],
            bowing: Bowing {
                settled_cycles: row[3] as u32,
                fastest: row[4],
                loudest: row[5],
                friction: row[6],
                contact: row[7],
                change: row[8],
            },
            level: row[9],
            string: row[10] as usize,
            period: f64::from(row[11]),
            slip_period: row[12],
            bow_to_bridge: f64::from(row[13]),
            plucked: None,
        }
    }
}

/// The MIDI pitch of `f` Hz.
fn pitch(f: f64) -> f64 {
    12.0 * (f / 440.0).log2() + 69.0
}

/// A string that rings along: a delay of its period fed back through a
/// low-pass, `y[n] = L(x[n − d] + g·y[n − d])`.
#[derive(Clone, Debug)]
struct Sympathetic {
    line: Delay,
    loss: OnePole,
    feedback: f32,
}

impl Sympathetic {
    fn new(string: OpenString) -> Self {
        let samples = string.period * MODEL_RATE;
        let mut line = Delay::new(samples.ceil() as usize + 1, Interpolation::Linear);
        line.set_length(samples);
        Sympathetic { line, loss: lowpass(string.corner, MODEL_RATE), feedback: string.feedback }
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let y = self.loss.tick(self.line.read());
        self.line.write(x + self.feedback * y);
        y
    }
}

/// The saturation of the highs: the part above 7 kHz, worked at twice the
/// rate (the sample between two inputs is their mean), through
/// `q = u/(k + |u + 0.66·u₋₁|)` and a 19 kHz low-pass. With the level `t`
/// it saturates around, `k = 1/(2t)`.
#[derive(Clone, Debug)]
struct Saturator {
    highs: OnePole,
    last: f32,
    carried: f32,
    smooth: OnePole,
    knee: f32,
}

impl Saturator {
    fn new(level: f32) -> Self {
        Saturator {
            highs: highpass(7000.0, MODEL_RATE),
            last: 0.0,
            carried: 0.0,
            smooth: lowpass(19_000.0, 2.0 * MODEL_RATE),
            knee: 0.5 / level,
        }
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let now = self.highs.tick(x);
        let mut out = 0.0;
        for u in [0.5 * (self.last + now), now] {
            let q = u / (self.knee + (u + self.carried).abs());
            self.carried = 0.66 * u;
            out = self.smooth.tick(q);
        }
        self.last = now;
        out
    }
}

/// The chain's filters, delays and voicing state.
#[derive(Clone, Debug)]
pub struct Chain {
    settings: Settings,
    /// The size of the bow's hiss.
    hiss: f32,
    /// The low-pass on the strings' sum, at the string rate.
    bridge: Biquad,
    calls_to_control: u32,

    /// The note: its smoothed period and frequency, and how fast its pitch
    /// moves (a 9 Hz band of the pitch, 0..1 over 0.18 semitones).
    period: f64,
    frequency: f64,
    glide_band: Biquad,
    glide: f64,
    /// The string the note is on, smoothed.
    register: f64,
    /// The resonance of the string between bow and bridge, in Hz, and its
    /// smoothed copy.
    bow_corner: f64,
    bow_corner_smooth: f64,

    /// The bow: how hard it drives the string (0..3.2), its hold on the
    /// string (0..1), the flash at a change of bow, and the 10.5 Hz band
    /// of the drive that marks a surge.
    drive: f64,
    hold: Slew,
    turn: Slew,
    surge: Biquad,
    /// The swell `drive peak + 0.4 − hold-back` on the signal, 0.25..1.
    held_back: Slew,
    drive_peak: Slew,
    swell: f32,
    /// The extra gain of a firm first cycle.
    grip: OnePole,
    level: OnePole,
    /// How much hiss the bow adds on top of the signal's own edge.
    hiss_level: f32,

    air: Biquad,
    dip: Biquad,
    presence: Biquad,
    warmth: Biquad,
    lag: Ring<f32>,
    edge: OnePole,
    hiss_band: Biquad,
    bow_hiss: Biquad,
    bow_peak: Biquad,
    formant: Biquad,

    echo: Delay,
    echo_length: OnePole,
    echo_loss: OnePole,
    echo_gain: f32,
    echoed: f32,
    reflections: [Ring<f32>; 2],
    reflected: [f32; 2],
    reflection_band: Biquad,

    open_feed: OnePole,
    open_strings: [Sympathetic; STRINGS],
    open_gain: f32,
    body: Body,
    low_peak: Biquad,
    leveller: OnePole,
    saturator: Option<Saturator>,
    sheen: Biquad,
    /// The pluck's noise weight, let fall slowly, and the peak after the
    /// saturation.
    pluck_noise: Slew,
    pluck_peak: Biquad,
    tone: Option<[Biquad; 3]>,
    timbre: Option<[Biquad; 2]>,
    random: Xorshift128,
}

impl Chain {
    /// `open` are the instrument's open strings, lowest first; `seed`
    /// starts the hiss.
    #[must_use]
    pub fn new(settings: Settings, open: [OpenString; STRINGS], seed: u32) -> Self {
        let band = |shape, f, q| Biquad::new(shape, f, q, MODEL_RATE);
        let flat = Shape::Peak { gain_db: 0.0 };
        Chain {
            settings,
            hiss: (settings.bow_noise + 0.7) * 0.0088,
            bridge: Biquad::new(Shape::LowPass, 14_200.0, 0.9, STRING_RATE),
            calls_to_control: 3,
            period: 0.01,
            frequency: 200.0,
            glide_band: Biquad::new(Shape::BandPass, 9.0, 0.48, CONTROL_RATE),
            glide: 0.0,
            register: 1.0,
            bow_corner: 1000.0,
            bow_corner_smooth: 10.0,
            drive: 2.0,
            hold: Slew::new(0.0, 50.0, 50.0, CONTROL_RATE),
            turn: Slew::new(0.0, 60.0, 8.0, CONTROL_RATE),
            surge: Biquad::new(Shape::BandPass, 10.5, 0.78, CONTROL_RATE),
            held_back: Slew::new(0.0, 60.0, 1.4, CONTROL_RATE),
            drive_peak: Slew::new(0.0, f64::INFINITY, 1.4, CONTROL_RATE),
            swell: 0.5,
            grip: lowpass(2000.0, MODEL_RATE),
            level: lowpass(8.0, MODEL_RATE),
            hiss_level: 0.0,
            air: band(Shape::HighShelf { gain_db: 0.0 }, 3785.0, 0.76),
            dip: band(Shape::Peak { gain_db: -3.5 }, 1448.0, 0.72),
            presence: band(flat, 3875.0, 0.76),
            warmth: band(Shape::LowShelf { gain_db: -3.2 }, 548.0, 0.8),
            lag: Ring::new(LAG),
            edge: highpass(7500.0, MODEL_RATE),
            hiss_band: band(Shape::BandPass, 10_440.0, 0.7),
            bow_hiss: band(Shape::LowPass, 4502.0, 1.4),
            bow_peak: band(flat, 3855.0, 1.0),
            formant: band(flat, 3416.8, 0.88),
            echo: Delay::new(LONGEST_ECHO, Interpolation::Linear),
            echo_length: lowpass(100.0, CONTROL_RATE),
            echo_loss: lowpass(5800.0, MODEL_RATE),
            echo_gain: 0.0,
            echoed: 0.0,
            reflections: REFLECTIONS.map(Ring::new),
            reflected: [0.0; 2],
            reflection_band: band(Shape::BandPass, 4612.785, 0.9),
            open_feed: highpass(592.0, MODEL_RATE),
            open_strings: open.map(Sympathetic::new),
            open_gain: (0.024 * settings.open_strings + 0.01).min(0.9999),
            body: Body::new(settings.body, MODEL_RATE),
            low_peak: band(Shape::Peak { gain_db: 2.5 }, 530.0, 0.7),
            leveller: lowpass(65.0, MODEL_RATE),
            saturator: (settings.saturation > 0.011).then(|| Saturator::new(settings.saturation)),
            sheen: band(Shape::Peak { gain_db: 2.0 }, 10_440.0, 0.85),
            pluck_noise: Slew::new(0.0, 85_000.0, 850.0, MODEL_RATE),
            pluck_peak: band(Shape::Peak { gain_db: 3.0 }, 3000.0, 1.0),
            tone: settings.tone.map(|tone| tone.sections()),
            timbre: settings.timbre.map(|_| [band(flat, 400.0, Timbre::Q); 2]),
            random: Xorshift128::seeded(seed),
        }
    }

    /// Changes the settings while the chain carries on: only the parts a
    /// changed setting builds start afresh (the body, the saturator, the
    /// equaliser, the harmonic peaks), and the open strings if `open`
    /// gives new ones.
    pub fn set_settings(&mut self, settings: Settings, open: Option<[OpenString; STRINGS]>) {
        let old = std::mem::replace(&mut self.settings, settings);
        self.hiss = (settings.bow_noise + 0.7) * 0.0088;
        self.open_gain = (0.024 * settings.open_strings + 0.01).min(0.9999);
        if settings.body != old.body {
            self.body = Body::new(settings.body, MODEL_RATE);
        }
        if settings.saturation != old.saturation {
            self.saturator = (settings.saturation > 0.011).then(|| Saturator::new(settings.saturation));
        }
        if settings.tone != old.tone {
            self.tone = settings.tone.map(|tone| tone.sections());
        }
        if settings.timbre.is_some() != old.timbre.is_some() {
            let flat = Shape::Peak { gain_db: 0.0 };
            self.timbre = settings.timbre.map(|_| [Biquad::new(flat, 400.0, Timbre::Q, MODEL_RATE); 2]);
        }
        if let Some(open) = open {
            self.open_strings = open.map(Sympathetic::new);
        }
    }

    /// The voicing, from the note and the bow.
    fn control(&mut self, input: &Input) {
        let bow = input.bowing;
        let hold = self.hold.value;
        let retune = |band: &mut Biquad, shape, f: f64, q| band.retune(shape, f, q, MODEL_RATE);

        self.period = 0.5 * (input.period.clamp(1e-4, 0.1) + self.period);
        let f0 = (1.0 / self.period).clamp(50.0, 2300.0);
        self.frequency = f0;
        if let (Some(peaks), Some(timbre)) = (&mut self.timbre, self.settings.timbre) {
            for ((peak, harmonic), gain_db) in peaks.iter_mut().zip(timbre.harmonics).zip(timbre.gains()) {
                retune(peak, Shape::Peak { gain_db }, f0 * f64::from(harmonic), Timbre::Q);
            }
        }
        self.glide = (self.glide_band.tick(pitch(f0)).abs() - 0.18).clamp(0.0, 1.0);
        self.echo_gain = (0.29 / (self.glide + 1.0)) as f32;

        // The echo is two periods long: the mean of the note's and of the
        // bow's own cycle, when the two agree within 3 %.
        let expected = 2.006 * self.period * MODEL_RATE + 1.0;
        let measured = 0.6666 * f64::from(input.slip_period);
        let measured = if (expected - measured).abs() / expected > 0.03 { expected } else { measured };
        let length = self.echo_length.tick((0.5 * (expected + measured)) as f32);
        self.echo.set_length(f64::from(length));

        // The register: the string's number, or 0.0024 a Hz on the single
        // string (2.3 at the top of its range).
        let register =
            if self.settings.single { 0.0024 * self.frequency.clamp(50.0, 2300.0) } else { input.string as f64 };
        self.register = (0.5 * (self.register + register)).clamp(0.0, 3.0);
        let to_bridge = input.bow_to_bridge;
        self.bow_corner = if to_bridge >= 8e-5 { 0.98 / to_bridge.min(0.5) + 5.0 } else { 12_255.0 };
        self.bow_corner_smooth = 0.5 * (self.bow_corner + self.bow_corner_smooth);

        let pressed = f64::from(bow.fastest + bow.loudest);
        let turn = self.turn.next(f64::from(bow.change));
        self.drive = (0.5 * (0.65 * f64::from(bow.friction) + pressed + self.drive)).clamp(0.0, 3.2);
        let brightness = ((self.drive + turn).clamp(0.5, 4.5) + self.register.clamp(0.5, 3.0)) * hold;

        // The bow's hiss: more while the pitch glides, while the drive
        // surges, and under a loud bow.
        let driven = self.drive * hold;
        let gliding = 0.22 * (pressed + 0.85) * self.glide;
        let lift = if pressed >= 0.2 { 0.25 * (pressed - 1.3).min(-0.2) } else { -0.275 };
        let surging = (lift + self.surge.tick(driven)).max(0.0);
        let loud = (driven / (0.88 * driven + 0.88) - 0.25).max(0.0);
        let hiss = gliding.max(surging) + 0.45 * loud;
        self.hiss_level = hiss as f32;

        // A change of bow holds the signal back for a moment.
        let room = 0.8 - hold;
        let held_back = self.held_back.next(if room >= 0.1 { turn.min(room) } else { 0.1 });
        self.swell = (self.drive_peak.next(self.drive) + 0.4 - held_back).clamp(0.25, 1.0) as f32;

        let (reach, cut, dip) = match self.settings.mute {
            Mute::Off => (1.0, 0.0, -3.5),
            Mute::On => (0.5, 3.0, -7.0),
        };
        retune(&mut self.dip, Shape::Peak { gain_db: dip }, f0 + 1000.0, 0.72);
        retune(&mut self.warmth, Shape::LowShelf { gain_db: -3.2 }, f0 + 100.0, 0.8);
        retune(&mut self.reflection_band, Shape::BandPass, 3.6 * f0 + 3000.0, 0.9);
        if let Some(plucked) = input.plucked {
            // No bow: the shelf and the presence peak follow the note
            // and the string alone, and the low peak sits lower.
            self.swell = 1.0;
            let presence = if self.register >= 0.5 { 0.7 * self.register.min(3.0) } else { 0.35 };
            retune(&mut self.air, Shape::HighShelf { gain_db: -2.0 - cut }, (f0 + 2400.0).min(10_000.0), 0.76);
            retune(&mut self.presence, Shape::Peak { gain_db: presence }, f0 + 2800.0, 0.76);
            retune(&mut self.formant, Shape::Peak { gain_db: 0.0 }, 1.6 * f0 + 2700.0, 0.88);
            retune(&mut self.low_peak, Shape::Peak { gain_db: 5.0 }, 290.0, 0.7);
            // A finger's pluck opens a peak above the note with its
            // strength; the wood's peak stays at 3 kHz.
            let (peak_db, centre) = match plucked.kind {
                Kind::Pizzicato => ((0.1 * f64::from(plucked.strength) - 2.0).max(1.0), f0 + 2500.0),
                Kind::ColLegno => (3.0, 3000.0),
            };
            retune(&mut self.pluck_peak, Shape::Peak { gain_db: peak_db }, centre, 1.0);
            return;
        }
        let air_gain = (0.75 * brightness + 0.025 * pitch(self.bow_corner) - 8.5).clamp(-7.0, 0.0) - cut;
        let air_corner = (f0 + 2400.0 + reach * (0.14 * self.bow_corner + 210.0 * brightness)).min(10_000.0);
        retune(&mut self.air, Shape::HighShelf { gain_db: air_gain }, air_corner, 0.76);
        retune(&mut self.presence, Shape::Peak { gain_db: brightness + 0.5 }, 2.4 * f0 + 2800.0, 0.76);
        retune(&mut self.low_peak, Shape::Peak { gain_db: 2.5 }, 530.0, 0.7);
        retune(&mut self.bow_hiss, Shape::LowPass, (1800.0 * hiss + 2800.0 + 2.0 * f0).min(14_000.0), 1.4);
        let bow_peak = Shape::Peak { gain_db: 2.3 * hold };
        retune(&mut self.bow_peak, bow_peak, (1.4 * self.bow_corner_smooth).min(14_000.0), 1.0);
        retune(&mut self.formant, Shape::Peak { gain_db: 3.2 * hold.min(turn) }, 1.6 * f0 + 2700.0, 0.88);
    }

    /// One output sample: the dry signal.
    pub fn tick(&mut self, input: &Input) -> f32 {
        let mut bridge = 0.0;
        for &u in &input.bridge {
            bridge = self.bridge.pass(u);
        }
        let bow = input.bowing;
        let grip = if bow.settled_cycles == 1 { (bow.friction - 0.63).max(0.0) } else { 0.0 };
        let grip = self.grip.tick(grip) + 0.94;
        if self.calls_to_control == 0 {
            self.hold.next(if bow.settled_cycles >= 1 { f64::from(bow.contact) } else { 0.0 });
            self.control(input);
            self.calls_to_control = CONTROL_CALLS;
        }
        self.calls_to_control -= 1;
        let hold = self.hold.value as f32;
        let level = self.level.tick(input.level);

        let x = level * self.settings.gain * bridge;
        let voiced = self.warmth.pass(self.presence.pass(self.dip.pass(self.air.pass(x))));
        let voiced = self.timbre.iter_mut().flatten().fold(voiced, |x, peak| peak.pass(x));
        // What the open strings hear, what goes on, and the hiss.
        let (late, onward, hiss) = match input.plucked {
            None => {
                let late = self.lag.past(LAG - 1);
                self.lag.push(voiced);
                // The hiss follows the signal's own edge above 7.5 kHz.
                let edge = 2.0 * self.edge.tick(late).abs();
                let edge = edge / (edge + 0.1);
                let rustle = 0.14 * noise(&mut self.random) * hold * (edge + 0.25);
                let bow_noise = self.bow_hiss.pass(self.hiss * noise(&mut self.random) * (edge + self.hiss_level));
                (late, self.bow_peak.pass(late + bow_noise), level * rustle * self.hiss)
            }
            // A pluck's noise follows its pulse, and a finger's also the
            // pluck's strength.
            Some(plucked) => {
                let size = self.pluck_noise.next(f64::from(plucked.noise)) as f32;
                let strength = match plucked.kind {
                    Kind::Pizzicato => 0.015 * plucked.strength,
                    Kind::ColLegno => 1.0,
                };
                (voiced, voiced, 0.01 * noise(&mut self.random) * size * strength)
            }
        };
        let hiss = self.hiss_band.pass(hiss);

        let feed = self.open_feed.tick(late);
        let ringing: f32 = self.open_strings.iter_mut().map(|string| string.tick(feed)).sum();

        let x = self.swell * self.formant.pass(onward * grip);
        let echo = self.echo_loss.tick(self.echo.tick(x + self.echoed));
        let y = x + self.echo_gain * echo;
        self.echoed = y;
        for ((line, held), delay) in self.reflections.iter_mut().zip(&mut self.reflected).zip(REFLECTIONS) {
            let back = line.past(delay - 1);
            line.push(y - *held);
            *held = REFLECTION * back;
        }
        let y = y + self.reflection_band.pass(self.reflected[0] + self.reflected[1]);

        let body = self.body.tick(y + self.open_gain * ringing);
        let y = self.low_peak.pass(body + hiss);
        let y = self.tone.iter_mut().flatten().fold(y, |x, section| section.pass(x));
        let size = 0.88 * y.abs();
        let followed = if size > AT_REST || self.leveller.y1 > AT_REST {
            self.leveller.tick(size)
        } else {
            self.leveller.clear();
            0.0
        };
        let y = y / (1.0 + followed);
        let y = y + self.saturator.as_mut().map_or(0.0, |saturator| saturator.tick(y));
        let y = if input.plucked.is_some() { self.pluck_peak.pass(0.7 * y) } else { y };
        self.sheen.pass(y)
    }
}
