//! The guitar's string driver: key switches, strums, slides and repeats.
use super::*;
use dsp::signal::biquad::Biquad;
use physics::note_on::Legato;

/// The guitar driver's settings, from the preset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuitarSetup {
    /// The open-string keys of the tuning, low to high.
    pub open: [u8; 6],
    /// Lowest key of each string's range: the open keys, or the wide table
    /// (40 45 50 58 65 71).
    pub bounds: [u8; 6],
    /// Low keys are keyswitches.
    pub keyswitches: bool,
    /// Keys 88..103 set the capo, and the string ranges shift by it.
    pub capo_keys: bool,
    /// A string sounding within this many semitones (+0.4) takes a new note.
    pub legato_span: Option<f32>,
    /// Tapping: every plucked note is a hammer-on.
    pub tapping: bool,
    /// A new note fades out other keys' voices on its string.
    pub mute: bool,
    /// The string equalizer amount, indexed by default string + 6 × chosen
    /// string (0..6).
    pub string_table: [f32; 36],
    /// 1 − Virtuosity: the scale of a new fret's detune.
    pub detune_scale: f32,
    /// Each string's fixed detune in cents, flat on a worn guitar.
    pub string_detune: [f32; 6],
    /// The chance that a hand move slides audibly (the model's curve at the
    /// preset's Virtuosity).
    pub slide_chance: f32,
    /// Plucks move the hand position.
    pub hand: bool,
    /// The articulation switches that act only while held (bit = articulation
    /// code); the others latch.
    pub momentary: u32,
}

/// The fretting hand's noises: the slide, a sample for each string played
/// while the hand moves along it, and two sets of squeaks that sound at
/// random the more notes are played.
#[derive(Debug, Clone)]
pub struct HandNoises {
    pub slide: [Arc<[f32]>; 6],
    /// Each string's slide level, dB.
    pub slide_db: [f32; 6],
    /// The random variation of a slide's level.
    pub slide_variation: Option<physics::mode_preparation::RandomModifier>,
    pub squeaks: [Squeaks; 2],
    /// A squeak's chance per driver block at full activity (the model's
    /// rate over the preset's Virtuosity, per block).
    pub squeak_chance: f32,
    /// The preset's noise level, dB.
    pub noise_db: f32,
    /// Driver blocks per second.
    pub blocks: f32,
}

/// One set of squeaks: its samples, each with its level in dB, and the
/// level's random variation.
#[derive(Debug, Clone, Default)]
pub struct Squeaks {
    pub samples: Vec<(Arc<[f32]>, f32)>,
    pub variation: Option<physics::mode_preparation::RandomModifier>,
}

/// A linear ramp of a gain over a count of frames. A ramp that ends more
/// than 0.01 short of its target takes 64 frames more.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fade {
    value: f32,
    target: f32,
    step: f32,
    left: u32,
}

impl Fade {
    const fn at(value: f32) -> Self {
        Self { value, target: value, step: 0.0, left: 0 }
    }

    fn to(&mut self, target: f32, frames: u32) {
        self.target = target;
        if frames != 0 && 1e-6 <= (target - self.value).abs() {
            self.step = (target - self.value) / frames as f32;
            self.left = frames;
        } else {
            *self = Self::at(target);
        }
    }

    fn next(&mut self) -> f32 {
        if self.left != 0 {
            self.value += self.step;
            self.left -= 1;
            if self.left == 0 {
                if (self.value - self.target).abs() < 0.01 {
                    self.value = self.target;
                } else {
                    self.left = 64;
                    self.step = (self.target - self.value) * 0.015625;
                }
            }
        }
        self.value
    }

    fn silent(&self) -> bool {
        self.value == 0.0 && self.left == 0
    }
}

/// What a hand-noise voice plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HandNoise {
    Slide,
    /// A squeak of set 0 or 1.
    Squeak(usize),
}

/// One hand noise. A slide plays its string's sample from the start for
/// `length` frames, then fades out while the sample's own ending fades in;
/// a squeak plays its sample through.
#[derive(Debug, Clone)]
struct NoiseVoice {
    kind: HandNoise,
    sample: Arc<[f32]>,
    gain: f32,
    length: u32,
    /// The playing head and the ending's: position and gain.
    heads: [(u32, Fade); 2],
    ended: bool,
}

impl NoiseVoice {
    fn new(kind: HandNoise, sample: Arc<[f32]>, gain: f32, length: u32) -> Self {
        Self { kind, sample, gain, length, heads: [(0, Fade::at(1.0)), (0, Fade::at(0.0))], ended: false }
    }

    /// Adds one block to `out`; false once both heads are done.
    fn render(&mut self, out: &mut [f32], fade: u32) -> bool {
        let (len, frames) = (self.sample.len() as u32, out.len() as u32);
        let at = self.heads[0].0;
        if self.kind == HandNoise::Slide && !self.ended && at < self.length && self.length <= at + frames {
            let fade = fade.min(len);
            if self.heads[0].1.value != 0.0 && at + 2 * fade < len {
                self.heads[1].0 = len - fade;
                self.heads[1].1.to(1.0, fade);
            }
            self.heads[0].1.to(0.0, fade);
            self.ended = true;
        }
        let mut alive = false;
        for (position, gain) in &mut self.heads {
            let n = len.saturating_sub(*position).min(frames) as usize;
            for (o, x) in out[..n].iter_mut().zip(&self.sample[*position as usize..]) {
                *o += self.gain * gain.next() * x;
            }
            *position += n as u32;
            alive |= *position < len && !gain.silent();
        }
        alive
    }
}

/// What a guitar keyswitch does with a note event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum KeySwitch {
    Play,
    Swallow,
    /// Swallowed, and the articulation sends this pedal (pedal, value)
    /// to the engine.
    Pedal(Pedal, f32),
    /// Swallowed, and every key's damper falls (the engine's all-notes-off).
    Release,
    /// Swallowed: the repeat articulation (code 1) turned on or off, which
    /// sets the hammer bounce's own data ([`BounceConfig::GUITAR_REPEAT`]).
    Repeat(bool),
}

/// The guitar's string driver. A note-on picks one of the six strings for
/// the key, its note-off clears the string's fretted key, and before each
/// network block the driver rewrites the network's damper inputs: every
/// network string is damped (flag 1, value 0) except, while some string
/// sounds or the pedal (max(sustain, harmonic)) is down, each guitar
/// string's fretted key, or its open key when nothing is fretted. Free
/// strings keep the key's lift and flag 0, so they take the floor.
#[derive(Debug, Clone)]
pub(crate) struct Guitar {
    pub(crate) setup: GuitarSetup,
    /// The network's lowest and highest key.
    pub(crate) first: u8,
    pub(crate) last: u8,
    /// The capo (semitones).
    pub(crate) capo: u8,
    /// The held string-select keyswitches (strings 1..6), newest last.
    pub(crate) selected: [u8; 6],
    pub(crate) selected_len: usize,
    /// The articulation switches on (bit = code).
    pub(crate) articulation: u32,
    /// The key fretted on each string.
    pub(crate) fretted: [Option<u8>; 6],
    /// The network keys left free this block (`None`: all damped).
    pub(crate) free: Option<[u8; 6]>,
    /// The driver's RNG, reset to a fixed state with the engine's.
    pub(crate) rng: StrikeRng,
    /// Frames counted by the driver's block update.
    pub(crate) clock: u64,
    /// Per string: the fret last played, its detune (cents) and the clock at
    /// its last note-on.
    pub(crate) frets: [i32; 6],
    pub(crate) detune: [f32; 6],
    pub(crate) note_clock: [u64; 6],
    /// Ring of 8: time (s) and fret of recent fretted plucks, oldest first;
    /// whether a hand position is pending; the hand position (fret).
    pub(crate) hand_ring: [(f64, i32); 8],
    pub(crate) hand_len: usize,
    pub(crate) hand_pending: bool,
    pub(crate) hand: i32,
    /// Ring of 3: the strings (0..6) of the last note-ons, oldest first.
    pub(crate) queue: [u8; 3],
    pub(crate) queue_len: usize,
    /// The hand-noise player: its RNG, its samples, the noises playing,
    /// the frames since the last slide ended, the last counted pluck's
    /// strike value and time, and the block it rendered last.
    pub(crate) slide_rng: StrikeRng,
    pub(crate) hand_noises: Option<Arc<HandNoises>>,
    voices: Vec<NoiseVoice>,
    quiet: u64,
    pluck_level: f32,
    pluck_time: f64,
    pub(crate) noise: [f32; nfx::BLOCK],
    /// The playing activity: what the plucks since the last block add, the
    /// scale of a pluck (driver blocks per second, 0 until measured), its
    /// 1 Hz low-pass and the smoothed value.
    activity_in: f32,
    activity_scale: f32,
    activity_filter: Biquad,
    activity: f32,
    /// The last two keys counted towards the activity, and which is older.
    activity_keys: [Option<u8>; 2],
    activity_slot: usize,
    /// The squeak last played of each set.
    last_squeak: [Option<usize>; 2],
}

/// The hand-noise player's voices.
const NOISE_VOICES: usize = 10;

/// The driver RNG's fixed starting state.
pub(crate) const GUITAR_RNG_SEED: [u32; 4] = [0x024a_d584, 0x6f03_516d, 0xee87_11a2, 0x7c2e_0e33];

/// The slide-noise player's RNG starting state.
pub(crate) const GUITAR_SLIDE_SEED: [u32; 4] = [0x0088_63db, 0x9ee1_6e78, 0x3e74_c951, 0x72b6_95b6];

/// A string taken by a note struck less than this long ago (s) sends the
/// next note to a neighbouring free string.
pub(crate) const GUITAR_CHORD_WINDOW: f32 = 0.04;

impl Guitar {
    pub(crate) fn new(setup: GuitarSetup, keys: &[u8]) -> Self {
        let first = keys.iter().copied().min().unwrap_or(0);
        let last = keys.iter().copied().max().unwrap_or(127);
        Self {
            setup,
            first,
            last,
            capo: 0,
            selected: [0; 6],
            selected_len: 0,
            articulation: 0,
            fretted: [None; 6],
            free: None,
            rng: StrikeRng(GUITAR_RNG_SEED),
            clock: 0,
            frets: [0; 6],
            detune: [0.0; 6],
            note_clock: [0; 6],
            hand_ring: [(0.0, 0); 8],
            hand_len: 0,
            hand_pending: false,
            hand: 0,
            queue: [0; 3],
            queue_len: 0,
            slide_rng: StrikeRng(GUITAR_SLIDE_SEED),
            hand_noises: None,
            voices: Vec::with_capacity(NOISE_VOICES),
            quiet: 0,
            pluck_level: 0.5,
            pluck_time: 0.0,
            noise: [0.0; nfx::BLOCK],
            activity_in: 0.0,
            activity_scale: 0.0,
            activity_filter: Biquad::PASS,
            activity: 0.0,
            activity_keys: [None; 2],
            activity_slot: 0,
            last_squeak: [None; 2],
        }
    }

    /// Gives the driver its hand noises.
    pub(crate) fn set_hand_noises(&mut self, noises: Arc<HandNoises>) {
        self.hand_noises = Some(noises);
    }

    /// Starts measuring the playing activity, which the squeaks follow.
    /// The settings an instrument loads with leave it unmeasured (and the
    /// squeaks silent); settings applied while it plays start it.
    pub(crate) fn measure_activity(&mut self) {
        if let Some(noises) = &self.hand_noises {
            let (b, a) = dsp::design::butterworth::lowpass(1.0 / (noises.blocks as f64 * 0.5));
            self.activity_filter = Biquad::new(b, a);
            self.activity_scale = noises.blocks;
        }
    }

    /// The driver's part of a note-on placed on string `s` (0..6) at
    /// `time` (s), legato offset `legato`: queues the string, stamps its
    /// note clock, draws a new detune when the fret changed on a fretted
    /// string, (1 − Virtuosity)·(u − 0.3)·10 cents (0 open), and logs a
    /// fretted pluck for the hand position; then draws the dead-note test
    /// (u < 0.01, then an amount whose damping cap is not ported). Returns
    /// the voice's detune: the fret's plus the string's own. A pluck 50 ms
    /// or more after the last one sets the level the hand noises play at,
    /// its strike `value`, and, on a key other than the last two counted,
    /// adds a third of a second's worth of (value + 1)/2 to the activity
    /// (once it is measured).
    pub(crate) fn pluck(&mut self, key: u8, s: usize, legato: f32, time: f64, value: f32) -> f32 {
        if legato == 0.0 && 0.05 <= time - self.pluck_time {
            self.pluck_time = time;
            self.pluck_level = value;
            if !self.activity_keys.contains(&Some(key)) {
                self.activity_keys[self.activity_slot] = Some(key);
                self.activity_slot ^= 1;
                self.activity_in += (self.activity_scale / 3.0) * (value * 0.5 + 0.5);
            }
        }
        if self.queue_len == self.queue.len() {
            self.queue.copy_within(1.., 0);
            self.queue_len -= 1;
        }
        self.queue[self.queue_len] = s as u8;
        self.queue_len += 1;
        self.note_clock[s] = self.clock;
        let fret = key as i32 - self.setup.open[s] as i32;
        if fret != self.frets[s] {
            self.detune[s] = if fret != 0 { self.setup.detune_scale * (self.rng.fraction() - 0.3) * 10.0 } else { 0.0 };
            self.frets[s] = fret;
        }
        if legato == 0.0 && 0 < fret {
            self.log_hand(time, fret);
        }
        if (self.rng.fraction()) < 0.01 {
            self.rng.draw();
        }
        self.detune[s] + self.setup.string_detune[s]
    }

    /// At a note-off with the keyswitches on: the finger-noise test draws
    /// once (its release noise is not ported).
    pub(crate) fn lift(&mut self) {
        if self.setup.keyswitches {
            self.rng.draw();
        }
    }

    /// At the start of each `frames` block at `time` (s): once 80 ms have
    /// passed since the newest logged pluck, the hand moves to the lowest
    /// fret plucked in the last 0.16 s (kept when within 4 frets above the
    /// hand, that fret − 2 when further above). A move asks the slide-noise
    /// player: no noise while one plays or within a second of its end, else
    /// one draw u passes when frac(u + 100·Virtuosity) is under the slide
    /// chance. A pass marks each queued string not held and struck within
    /// 10 s, and each neighbour of it with probability 0.7, and slides on
    /// the marked strings ([`Self::slide`]). Then the block of the playing
    /// noises is rendered into `noise`, and each squeak set that is not
    /// sounding draws u and starts a squeak ([`Self::squeak`]) when
    /// frac(u + 100·Virtuosity) is under 0.3 × the activity (4 at most) ×
    /// the squeak chance. `held(s)`: a held key sounds on string `s`
    /// (0..6).
    pub(crate) fn advance(&mut self, frames: u64, time: f64, sample_rate: u32, held: impl Fn(usize) -> bool) {
        self.clock += frames;
        if self.hand_pending && self.hand_len > 0 && self.hand_ring[self.hand_len - 1].0 + 0.08 < time {
            let fret = self.hand_ring[..self.hand_len].iter().filter(|e| time - 0.16 < e.0).map(|e| e.1).min();
            self.hand_pending = false;
            if let Some(mut f) = fret {
                let old = self.hand;
                if !(old <= f && f <= old + 4) {
                    if old + 4 < f {
                        f -= 2;
                    }
                    self.hand = f;
                    let virtuosity = 1.0 - self.setup.detune_scale;
                    let sliding = self.voices.iter().any(|v| v.kind == HandNoise::Slide);
                    let open = f != old && !sliding && sample_rate as u64 <= self.quiet && {
                        let x = self.slide_rng.fraction() + virtuosity * 100.0;
                        x - x.floor() < self.setup.slide_chance
                    };
                    if open {
                        let mut marked = [false; 6];
                        for q in 0..self.queue_len {
                            let s = self.queue[q] as usize;
                            if held(s) || self.clock.saturating_sub(self.note_clock[s]) >= 10 * sample_rate as u64 {
                                continue;
                            }
                            // The string and, at 70 % each, its neighbours.
                            marked[s] = true;
                            if s != 0 && self.rng.fraction() < 0.7 {
                                marked[s - 1] = true;
                            }
                            if s < 5 && self.rng.fraction() < 0.7 {
                                marked[s + 1] = true;
                            }
                        }
                        let length = (sample_rate as f32 * (f - old).unsigned_abs() as f32 * 0.03) as u32;
                        self.slide(marked, length);
                    }
                }
            }
        }
        self.activity = self.activity_filter.tick(self.activity_in);
        self.activity_in = 0.0;
        let playing = |kind| self.voices.iter().any(|v| v.kind == kind);
        let (sliding, squeaking) = (playing(HandNoise::Slide), [0, 1].map(|set| playing(HandNoise::Squeak(set))));
        let noise = &mut self.noise[..frames as usize];
        noise.fill(0.0);
        let fade = sample_rate / 10;
        self.voices.retain_mut(|v| v.render(noise, fade));
        self.quiet = if sliding { 0 } else { self.quiet + frames };
        let virtuosity = 1.0 - self.setup.detune_scale;
        let chance = self.hand_noises.as_ref().map_or(0.0, |n| n.squeak_chance);
        for set in (0..2).filter(|&set| !squeaking[set]) {
            let x = self.slide_rng.fraction() + virtuosity * 100.0;
            if x - x.floor() < self.activity.min(4.0) * 0.3 * chance {
                self.squeak(set, virtuosity);
            }
        }
    }

    /// Starts a squeak of `set`: a random sample, the next one when it
    /// would repeat the last. Its level is the sample's own with its random
    /// variation, 32 dB times the last pluck's strike value (0.65 at most),
    /// 3 − 6·Virtuosity dB below a Virtuosity of one half, and the preset's
    /// noise level.
    fn squeak(&mut self, set: usize, virtuosity: f32) {
        let Some(noises) = self.hand_noises.clone() else { return };
        let squeaks = &noises.squeaks[set];
        if squeaks.samples.is_empty() || self.voices.len() == self.voices.capacity() {
            return;
        }
        let count = squeaks.samples.len();
        let mut pick = self.slide_rng.draw() as usize % count;
        if self.last_squeak[set] == Some(pick) {
            pick = (pick + 1) % count;
        }
        self.last_squeak[set] = Some(pick);
        let (sample, level_db) = &squeaks.samples[pick];
        let rng = &mut self.slide_rng;
        let own = physics::mode_preparation::random_range_with(*level_db, squeaks.variation, &mut || rng.draw());
        let played = (self.pluck_level.min(0.65) as f64).mul_add(32.0, own as f64) as f32;
        let skill = if virtuosity < 0.5 { (virtuosity + virtuosity).mul_add(-3.0, 3.0) + played } else { played };
        let db = noises.noise_db + skill;
        let gain = if db != 0.0 { dsp::math::db_to_gain(db) } else { 1.0 };
        self.voices.push(NoiseVoice::new(HandNoise::Squeak(set), sample.clone(), gain, u32::MAX));
    }

    /// Starts the slide on the `marked` strings for `length` frames. Each
    /// string draws its share u of the noise; the level is the preset's
    /// noise level, one random variation, the string's own level and
    /// 43 dB times the last pluck's strike value (0.65 at most), split by
    /// the shares. Each string then draws a start delay, which is not used.
    fn slide(&mut self, marked: [bool; 6], length: u32) {
        let Some(noise) = self.hand_noises.clone() else { return };
        let shares = marked.map(|m| if m { self.slide_rng.fraction() } else { 0.0 });
        let total: f32 = shares.iter().sum();
        if total == 0.0 {
            return;
        }
        let rng = &mut self.slide_rng;
        let variation = physics::mode_preparation::random_range_with(0.0, noise.slide_variation, &mut || rng.draw());
        let level = self.pluck_level.min(0.65) * 43.0;
        for s in (0..6).filter(|&s| marked[s]) {
            let db = noise.noise_db + variation + noise.slide_db[s] + level;
            let gain = if db != 0.0 { dsp::math::db_to_gain(db) } else { 1.0 };
            self.slide_rng.draw();
            if self.voices.len() < self.voices.capacity() {
                let gain = shares[s] / total * gain;
                self.voices.push(NoiseVoice::new(HandNoise::Slide, noise.slide[s].clone(), gain, length));
            }
        }
    }

    /// Log a hand position (`time` s, `fret`) for the next block update.
    pub(crate) fn log_hand(&mut self, time: f64, fret: i32) {
        if !self.setup.hand {
            return;
        }
        if self.hand_len == self.hand_ring.len() {
            self.hand_ring.copy_within(1.., 0);
            self.hand_len -= 1;
        }
        self.hand_ring[self.hand_len] = (time, fret);
        self.hand_len += 1;
        self.hand_pending = true;
    }

    /// A note event of `key` (`on`: note-on): the capo keys (88..103, when
    /// enabled) and, with keyswitches on, the low keyswitches: 24, 26,
    /// 28, 29, 31 and 33 hold strings 1..6, 85 / 87 move the capo down / up
    /// by 1 (soft) or 3, and 21, 22, 23, 25, 27, 30, 35, 32 and 34 are the
    /// articulation switches 0..8 ([`Self::articulate`]). Keyswitches sound
    /// no note.
    pub(crate) fn key_switch(&mut self, key: u8, on: bool, velocity: u8, time: f64) -> KeySwitch {
        if self.setup.capo_keys && on && (88..104).contains(&key) {
            self.capo = key - 88;
            // The capo key logs the capo as a hand position.
            self.log_hand(time, self.capo as i32);
            return KeySwitch::Swallow;
        }
        if !self.setup.keyswitches || key > 87 {
            return KeySwitch::Play;
        }
        let string = match key {
            24 => 1,
            26 => 2,
            28 => 3,
            29 => 4,
            31 => 5,
            33 => 6,
            85 | 87 => {
                if on && self.setup.capo_keys {
                    let step: i32 = if (velocity as f32 / 127.0) < 0.5 { 1 } else { 3 };
                    let c = self.capo as i32 + if key == 87 { step } else { -step };
                    self.capo = c.clamp(0, 15) as u8;
                }
                return KeySwitch::Swallow;
            }
            21 => return self.articulate(0, on),
            22 => return self.articulate(1, on),
            23 => return self.articulate(2, on),
            25 => return self.articulate(3, on),
            27 => return self.articulate(4, on),
            30 => return self.articulate(5, on),
            35 => return self.articulate(6, on),
            32 => return self.articulate(7, on),
            34 => return self.articulate(8, on),
            _ => return KeySwitch::Play,
        };
        // The string leaves the list, and a note-on puts it back on top.
        let mut n = 0;
        for i in 0..self.selected_len {
            if self.selected[i] != string {
                self.selected[n] = self.selected[i];
                n += 1;
            }
        }
        if on && n < 6 {
            self.selected[n] = string;
            n += 1;
        }
        self.selected_len = n;
        KeySwitch::Swallow
    }

    /// Articulation `code` (0..8): codes 7 and 8 and those in the setup's
    /// momentary mask are on while held, the others toggle at each press;
    /// then code 0 plays the pinch-harmonic pedal (event 11), 4 the
    /// glissando (12) and 6 the buff stop (9), at 1 while the switch is on.
    /// Releasing a slide (7, 8) and turning the repeat (code 1) off play
    /// all-notes-off. Code 1 is the repeat: the hammer bounce with its own data
    /// ([`KeySwitch::Repeat`]). Not ported: what codes 2, 3 and 5 (the
    /// strum) do beyond their bits.
    pub(crate) fn articulate(&mut self, code: u32, on: bool) -> KeySwitch {
        let bit = 1u32 << code;
        let was = self.articulation & bit != 0;
        if (7..=8).contains(&code) || self.setup.momentary & bit != 0 {
            self.articulation = if on { self.articulation | bit } else { self.articulation & !bit };
        } else if on {
            self.articulation ^= bit;
        }
        let value = if self.articulation & bit != 0 { 1.0 } else { 0.0 };
        match code {
            0 => KeySwitch::Pedal(Pedal::PinchHarmonic, value),
            4 => KeySwitch::Pedal(Pedal::Glissando, value),
            6 => KeySwitch::Pedal(Pedal::BuffStop, value),
            1 if on || was => KeySwitch::Repeat(value != 0.0),
            7 | 8 if !on => KeySwitch::Release,
            _ => KeySwitch::Swallow,
        }
    }

    /// The string whose range holds `key`. String 0 starts at the lowest
    /// key, the others at their bound plus the capo.
    pub(crate) fn default_string(&self, key: u8) -> usize {
        self.default_string_at(key, if self.setup.capo_keys { self.capo } else { 0 })
    }

    pub(crate) fn default_string_at(&self, key: u8, capo: u8) -> usize {
        self.string_in(self.setup.bounds, key, capo)
    }

    /// The highest string whose bound, clamped to the network's keys and
    /// raised by `capo`, is at or below `key`; `bounds` is the wide table or
    /// the tuning's open keys.
    pub(crate) fn string_in(&self, bounds: [u8; 6], key: u8, capo: u8) -> usize {
        let b = |s: usize| (bounds[s].clamp(self.first, self.last) as i32) + capo as i32;
        (1..6).rev().find(|&s| key as i32 >= b(s)).unwrap_or(0)
    }

    /// The voice's strike factor: the pluck point follows the fretted
    /// length, 2^((open key of the string the open tuning picks, without the
    /// capo − open key of the chosen string) / 12); the strike point is
    /// multiplied by it. The default string ignores the wide ranges: Gentle's
    /// C4 goes on the G string, and its ratio is 2^(4/12) from the B.
    pub(crate) fn fret_ratio(&self, key: u8, string: usize) -> f32 {
        let d = self.string_in(self.setup.open, key, 0);
        2f32.powf((self.setup.open[d] as f32 - self.setup.open[string] as f32) / 12.0)
    }

    /// The keys sounding on string `s` (an alive voice on it).
    pub(crate) fn sounding<'a>(voices: &'a [Box<Voice>], s: usize) -> impl Iterator<Item = &'a Voice> + 'a {
        voices.iter().map(|v| &**v).filter(move |v| v.is_live() && v.string == Some(s as u8))
    }

    /// The string for a note-on of `key`, and its legato offset (`key` minus
    /// the key sounding on that string, 0 for a plucked note).
    pub(crate) fn choose(&self, key: u8, voices: &[Box<Voice>], rate: f32, held: impl Fn(u8) -> bool) -> (usize, f32) {
        // A held string-select keyswitch forces its string.
        if self.selected_len > 0 {
            return (self.selected[self.selected_len - 1] as usize - 1, 0.0);
        }
        let open = self.setup.open;
        let mut chosen = self.default_string(key);
        // A string sounding a nearby held key takes the note (the last such
        // string wins; the key must still be down).
        let mut legato = 0.0;
        if let Some(span) = self.setup.legato_span {
            for s in 0..6 {
                if let Some(v) = Self::sounding(voices, s).filter(|v| held(v.key)).min_by_key(|v| v.key)
                    && v.key != key
                    && ((v.key as f32 - key as f32).abs() <= span + 0.4)
                    && open[s] <= key
                {
                    chosen = s;
                    legato = key as f32 - v.key as f32;
                }
            }
        }
        // A string this key still sounds on keeps it, plucked.
        for s in 0..6 {
            if Self::sounding(voices, s).any(|v| v.key == key) {
                return (s, 0.0);
            }
        }
        // A string taken by a different note struck within the window sends
        // the note to the free string whose fret lands closest, as a chord
        // note (plucked, even when it was legato).
        let Some(busy) = Self::sounding(voices, chosen).filter(|v| v.key != key).min_by_key(|v| v.key) else {
            return (chosen, legato);
        };
        // Engine time against the busy voice's strike time: its age from its
        // note-on's block, start delay and flight included.
        if busy.process_age() as f32 >= GUITAR_CHORD_WINDOW * rate {
            return (chosen, legato);
        }
        let mut best: Option<(usize, i32)> = None;
        for s in 0..6 {
            if s == chosen || open[s] > key || Self::sounding(voices, s).next().is_some() {
                continue;
            }
            let d = (key as i32 - busy.key as i32 - open[s] as i32 + open[chosen] as i32).abs();
            if best.is_none_or(|(_, b)| d <= b) {
                best = Some((s, d));
            }
        }
        (best.map_or(chosen, |(s, _)| s), 0.0)
    }

    /// The legato flag and the strike point for a note with legato offset
    /// `d` on `string`. A hammer-on strikes at the fret (0), a pull-off at
    /// 1 − 2^(d/12); a plucked note at the drawn point times the fret ratio.
    pub(crate) fn legato(&self, key: u8, string: usize, d: f32) -> (Legato, PointInput) {
        if d == 0.0 {
            (
                if self.setup.tapping { Legato::HammerOn } else { Legato::Plucked },
                PointInput::Scaled(self.fret_ratio(key, string)),
            )
        } else if d < 0.0 {
            (Legato::PullOff, PointInput::Fixed(1.0 - 2f32.powf(d / 12.0)))
        } else {
            (Legato::HammerOn, PointInput::Fixed(0.0))
        }
    }

    /// The free keys for this block.
    pub(crate) fn update(&mut self, voices: &[Box<Voice>], pedal: f32, held: impl Fn(u8) -> bool) {
        let mut any = 0.0 < pedal;
        let mut keys = self.setup.open;
        for s in 0..6 {
            // A fretted string stays while its key is down, whether or not a
            // voice still sounds: Classical Guitar Warm E5 held 3 s rings
            // through the network at −70 dB after its voice has gone silent.
            match self.fretted[s] {
                Some(k) if held(k) || voices.iter().any(|v| v.is_live() && v.key == k && v.string == Some(s as u8)) => {
                    keys[s] = k;
                    any = true;
                }
                _ => self.fretted[s] = None,
            }
        }
        self.free = if any { Some(keys) } else { None };
    }

    /// The damper inputs of the network strings (palm-mute amount 0;
    /// `strings`: per key, the network index).
    pub(crate) fn apply(&self, strings: &[Option<usize>], values: &mut [f32], flags: &mut [bool]) {
        flags.fill(true);
        if let Some(keys) = self.free {
            for k in keys {
                if let Some(Some(j)) = strings.get(k as usize)
                    && let Some(f) = flags.get_mut(*j)
                {
                    *f = false;
                }
            }
        }
        for (v, f) in values.iter_mut().zip(flags.iter()) {
            if *f {
                *v = 0.0;
            }
        }
    }
}
