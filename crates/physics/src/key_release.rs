//! The key-release noise (sample-table type 2, the key noise sample).
//!
//! * Slices: each entry is a time span [t0, t1] of the sample and a
//!   three-component curve read at 0, 0.5 and 1 ([`Slice`]).
//! * Arming at note-on: the player gain is the record's level (see
//!   [`release_level`]) times `10^(dB / 40)` of the velocity curve (0 dB
//!   unless the variation flag enables it).
//! * Trigger at note-off for the key's newest voice:
//!   `x = release · sensitivity`, attenuated when the release comes more
//!   than 10 ms after the strike, plus `dB / 40`, clamped to [0, 1.1]
//!   ([`blend_position`]).
//! * Slice build ([`build`]): blend the curve points at `x`; component 0 is
//!   the onset delay (s), 1 the gain (dB), 2 the gain (dB) of a 400 Hz high
//!   shelf, Q 0.3.
//! * Render ([`Player::render`]): every slice plays its span from its
//!   onset through its shelf at player gain × slice gain, skipped below
//!   1e-4. The voice adds the result unscaled to its second source. The
//!   player holds two samples with a gain each and plays their weighted
//!   sum; the key-release player uses only the first.
//!
//! The same class is the voice's onset player ([`Onset`]): at note-on it
//! takes the two neighbouring keys' type-11 samples (synthesised from the
//! model's recipes) and the model's slices at the strike value, and plays
//! from the voice's start, through the whole-voice start delay; once its
//! position reaches the delay a quarter-cosine fade over
//! max(delay / 2, rate / 100) samples closes it. On the plucked
//! instruments this is the finger on the string before the pluck.
use dsp::design::eq::{BandKind, design};
use dsp::math::db_to_gain;
use dsp::signal::biquad::Biquad;

/// One list entry: span (seconds) and the curve at 0, 0.5, 1, each
/// (onset s, gain dB, shelf dB).
#[derive(Debug, Clone, PartialEq)]
pub struct Slice {
    pub span: (f32, f32),
    pub points: [[f32; 3]; 3],
}

/// A built slice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Built {
    pub(crate) start: u32,
    pub(crate) len: u32,
    pub(crate) onset: u32,
    pub(crate) gain: f32,
    /// The slice's high shelf.
    filter: Biquad,
}

/// The record's release level: model level ×
/// `10^((Key Release Noise dB + its per-key curve) / 20)` × the strike
/// level at velocity 32/127 / 0.1046; 0 when the action noises are off or
/// the level is at most −90 dB. `worn_db` is the key's Condition term
/// ([`worn`]), added to the clamped level.
pub fn release_level(model_level: f32, noise_db: f32, worn_db: f32, enabled: bool, level_gain_32: f32) -> f32 {
    let db = noise_db.clamp(-96.0, 32.0) + worn_db;
    if !(db > -90.0) || !enabled {
        return 0.0;
    }
    let lin = db_to_gain(db);
    (model_level * lin) * level_gain_32 / 0.1046
}

/// A worn instrument's key releases differ from key to key. One hash u of
/// the Condition's seed and the key's pitch gives both terms, with
/// c = min(Condition, 6): the level rises by u·c dB, and the release
/// value is scaled by 1 + c·(0.5 − u)/6 (the `sensitivity` of
/// [`blend_position`]). Returns (dB, sensitivity); (0, 1) in mint condition.
pub fn worn(condition: crate::resonance::Condition, pitch: f32) -> (f32, f32) {
    if condition.amount == 0.0 {
        return (0.0, 1.0);
    }
    let c = condition.amount.min(6.0);
    let u = dsp::rng::unit(crate::resonance::condition_hash_plain(condition.seed, pitch, 0x1476_023f));
    (u * c, c * (0.5 - u) / 6.0 + 1.0)
}

/// The blend position for a release `value` (127/128 whatever the
/// note-off velocity, in the reference's headless MIDI path) `elapsed`
/// seconds after the strike.
pub fn blend_position(value: f32, sensitivity: f32, elapsed: f32, offset: f32) -> f32 {
    let mut x = value * sensitivity;
    if elapsed > 0.01 {
        let f = ((elapsed + -0.01) / -0.99) * 0.8 + 1.0;
        x *= f.max(0.2).min(1.0);
    }
    let x = x + offset;
    x.max(0.0).min(1.1)
}

/// The slices at blend position `x` for a sample of
/// `sample_len` frames at `rate`.
pub fn build(slices: &[Slice], x: f32, rate: f32, sample_len: usize, out: &mut Vec<Built>) {
    out.clear();
    // Above 1/2 the weight is formed in double, (x − 0.5) + (x − 0.5).
    let (lo, hi, t) = if x <= 0.5 {
        (0, 1, x + x)
    } else {
        let d = x as f64 + -0.5;
        (1, 2, (d + d) as f32)
    };
    let u = 1.0 - t;
    for s in slices {
        let start = (rate * s.span.0) as i32;
        let mut len = (rate * s.span.1) as i32 - start;
        if (start + len) as usize > sample_len {
            len = (sample_len as i32 - start).max(0);
        }
        // Each component u·lo + t·hi with one rounding (fused multiply-add), and the
        // onset rounded half away from zero (truncating would shift some
        // instruments' slices by a sample).
        let p = |c: usize| u.mul_add(s.points[lo][c], t * s.points[hi][c]);
        let onset = (p(0).max(0.0) * rate).round() as u32;
        let gdb = p(1);
        let gain = db_to_gain(gdb);
        let shelf = design(BandKind::HighShelf, 400.0 / (rate * 0.5), 0.3, p(2));
        out.push(Built {
            start: start.max(0) as u32,
            len: len.max(0) as u32,
            onset,
            gain,
            filter: Biquad::from_section(shelf),
        });
    }
}

/// A slice player (used for key release and for the onset).
#[derive(Debug, Clone, Default)]
pub struct Player {
    /// The gains of the first and second sample.
    pub gains: [f32; 2],
    pub slices: Vec<Built>,
    playback: Playback,
}

/// Where a player is: it plays once per arming.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Playback {
    /// Waiting for its start.
    #[default]
    Armed,
    /// Stopped before it started: it will not start.
    Cancelled,
    /// The frames played since the start.
    Playing(u32),
    /// Played to the end: it will not start again until armed.
    Done,
}

impl Player {
    /// A player holding up to `slices` slices without allocating.
    pub fn with_capacity(slices: usize) -> Self {
        Self { gains: [0.0; 2], slices: Vec::with_capacity(slices), playback: Playback::Armed }
    }

    pub fn arm(&mut self, gains: [f32; 2]) {
        self.gains = gains;
        self.playback = Playback::Armed;
        self.slices.clear();
    }

    /// The frames played since the start, while active.
    pub fn position(&self) -> Option<u32> {
        match self.playback {
            Playback::Playing(p) => Some(p),
            _ => None,
        }
    }

    pub fn start(&mut self) {
        self.playback = Playback::Playing(0);
    }

    /// Whether it can start: armed, and neither started nor stopped since.
    pub fn can_start(&self) -> bool {
        self.playback == Playback::Armed
    }

    /// A player not started yet never starts; a running one silences the
    /// slices whose onset it has not reached (their gain to 0).
    pub fn stop(&mut self) {
        match self.playback {
            Playback::Armed => self.playback = Playback::Cancelled,
            Playback::Playing(p) => {
                for s in self.slices.iter_mut().filter(|s| p < s.onset) {
                    s.gain = 0.0;
                }
            }
            Playback::Cancelled | Playback::Done => {}
        }
    }

    pub fn active(&self) -> bool {
        matches!(self.playback, Playback::Playing(_))
    }

    /// Whether it has a sound still to play: armed with a level and neither
    /// started nor stopped. A voice does not end on silence while its
    /// key-release player waits (a held Toy Piano Muted key whose strings
    /// have died still sounds its release at the note-off).
    pub fn waiting(&self) -> bool {
        self.playback == Playback::Armed && self.gains[0] != 0.0
    }

    /// Adds `out.len()` samples of every slice of the weighted
    /// sum of `sample` and `second` (empty when there is none; it adds
    /// nothing past its end).
    pub fn render(&mut self, sample: &[f32], second: &[f32], out: &mut [f32]) {
        let Playback::Playing(pos) = self.playback else { return };
        let n = out.len() as u32;
        let mut done = true;
        for s in &mut self.slices {
            if pos <= s.len + s.onset {
                done = false;
            }
            if s.onset >= pos + n {
                continue;
            }
            let (g, g2) = (self.gains[0] * s.gain, s.gain * self.gains[1]);
            if g.max(g2) < 0.0001 {
                continue;
            }
            let rel = pos as i64 - s.onset as i64;
            let first = (-rel).max(0) as u32;
            let last = if rel + n as i64 <= s.len as i64 { n } else { (s.len as i64 - rel).clamp(0, n as i64) as u32 };
            for (idx, j) in (s.start as i64 + rel.max(0)..).zip(first..last) {
                let Some(&v) = sample.get(idx as usize) else { break };
                let x = g * v + second.get(idx as usize).map_or(0.0, |w| w * g2);
                out[j as usize] += s.filter.tick(x);
            }
        }
        self.playback = if done { Playback::Done } else { Playback::Playing(pos + n) };
    }
}

/// The onset player's note-on setup, built per strike.
#[derive(Debug, Clone, PartialEq)]
pub struct OnsetSetup {
    /// The two neighbouring keys' samples with their weights times the
    /// level variation (the voice multiplies in its own gain); `None` where
    /// the weight is 0.
    pub samples: [Option<(std::sync::Arc<[f32]>, f32)>; 2],
    pub slices: Vec<Built>,
    /// The whole-voice start delay, frames.
    pub delay: u32,
    /// The fade length, max(delay / 2, rate / 100) frames.
    pub fade: u32,
}

/// The onset player.
#[derive(Debug, Clone, Default)]
pub struct Onset {
    pub(crate) player: Player,
    samples: [Option<std::sync::Arc<[f32]>>; 2],
    delay: u32,
    fade_len: u32,
    fade: OnsetFade,
}

/// The onset's quarter-cosine fade, rotated frame by frame in f64.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum OnsetFade {
    /// Until the block whose end reaches the delay.
    #[default]
    Waiting,
    /// (cos, sin) of the fade, its per-frame rotation and the frames left.
    Fading { cos_sin: [f64; 2], rotation: [f64; 2], left: u32 },
    /// Past its last frame: every frame times 0.
    Closed,
}

impl Onset {
    pub fn with_capacity(slices: usize) -> Self {
        Self { player: Player::with_capacity(slices), ..Self::default() }
    }

    /// Arms the player from `setup` with the voice's `gain`; `None` leaves
    /// it silent.
    pub fn arm(&mut self, setup: Option<&OnsetSetup>, gain: f32) {
        self.fade = OnsetFade::Waiting;
        let Some(o) = setup else {
            self.player.arm([0.0; 2]);
            self.samples = [None, None];
            return;
        };
        let g = |i: usize| o.samples[i].as_ref().map_or(0.0, |(_, w)| w * gain);
        self.player.arm([g(0), g(1)]);
        self.player.slices.extend(o.slices.iter().take(self.player.slices.capacity()).copied());
        self.samples = [o.samples[0].as_ref().map(|(x, _)| x.clone()), o.samples[1].as_ref().map(|(x, _)| x.clone())];
        (self.delay, self.fade_len) = (o.delay, o.fade);
        if self.samples[0].is_some() {
            self.player.start();
        }
    }

    pub fn active(&self) -> bool {
        self.player.active()
    }

    /// Renders the block into `scratch`, fades it once the
    /// position (after the block) has reached the delay, and adds it to
    /// `out`.
    pub fn render(&mut self, scratch: &mut [f32], out: &mut [f32]) {
        if !self.player.active() {
            return;
        }
        let Some(a) = self.samples[0].clone() else { return };
        let b = self.samples[1].clone();
        let x = &mut scratch[..out.len()];
        x.fill(0.0);
        self.player.render(&a, b.as_deref().unwrap_or(&[]), x);
        // Only a block that leaves the player playing, at or past the
        // delay, fades (the one it ends in passes unfaded).
        let reached = self.player.position().is_some_and(|p| self.delay <= p);
        if reached && self.fade == OnsetFade::Waiting {
            let w = std::f64::consts::FRAC_PI_2 / self.fade_len as f64;
            self.fade = OnsetFade::Fading { cos_sin: [1.0, 0.0], rotation: [w.cos(), w.sin()], left: self.fade_len };
        }
        let mut closed_from = 0;
        if let (true, OnsetFade::Fading { cos_sin: [mut c, mut s], rotation: rot, mut left }) = (reached, self.fade) {
            let mut closed = false;
            for v in x.iter_mut() {
                *v = (c * *v as f64) as f32;
                closed_from += 1;
                if left == 0 {
                    closed = true;
                    break;
                }
                left -= 1;
                (c, s) = (rot[0] * c - rot[1] * s, rot[0] * s + c * rot[1]);
            }
            self.fade =
                if closed { OnsetFade::Closed } else { OnsetFade::Fading { cos_sin: [c, s], rotation: rot, left } };
        }
        if reached && self.fade == OnsetFade::Closed {
            for v in &mut x[closed_from..] {
                *v = (0.0 * *v as f64) as f32;
            }
        }
        for (o, v) in out.iter_mut().zip(x.iter()) {
            *o += v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D4 (cmp_bare), released 0.5 s after the strike at 48 kHz: the two
    /// slices of the reference.
    #[test]
    fn slices_match_the_trial_for_d4() {
        let slices = [
            Slice { span: (0.0, 0.2), points: [[0.04, -15.0, -6.0], [0.035, -6.0, -1.5], [0.03, 3.0, 3.0]] },
            Slice { span: (0.2, 1.0), points: [[0.3, -20.0, -9.0], [0.18, -11.0, -4.5], [0.06, -2.0, 0.0]] },
        ];
        let x = blend_position(127.0 / 128.0, 1.0, 0.5, 0.0);
        let mut b = Vec::new();
        build(&slices, x, 48000.0, 31616, &mut b);
        assert_eq!((b[0].start, b[0].len, b[0].onset), (0, 9600, 1632));
        assert_eq!((b[1].start, b[1].len), (9600, 22016));
        assert!((b[1].onset as i32 - 7496).abs() <= 1, "{}", b[1].onset);
        let trial = [
            [0.61573, 0.78276, -0.8421, -1.71558, 1.83966, 0.93525],
            [0.34625, 0.55303, -0.85419, -1.22248, 1.85213, 0.67151],
        ];
        for (s, t) in b.iter().zip(&trial) {
            let ours = [s.gain, s.filter.b[2], -s.filter.a[1], s.filter.b[1], -s.filter.a[0], s.filter.b[0]];
            for (o, w) in ours.iter().zip(t) {
                assert!((o - w).abs() < 2e-4, "{ours:?} vs {t:?}");
            }
        }
    }

    /// Unfaded until the block whose end reaches the delay,
    /// then a quarter cosine over the fade length, then silence.
    #[test]
    fn the_onset_player_fades_from_the_block_reaching_the_delay() {
        let slice = Built { start: 0, len: 1000, onset: 0, gain: 1.0, filter: Biquad::PASS };
        let setup = OnsetSetup {
            samples: [Some((std::sync::Arc::from(vec![1.0f32; 1000]), 1.0)), None],
            slices: vec![slice],
            delay: 100,
            fade: 64,
        };
        let mut o = Onset::with_capacity(4);
        o.arm(Some(&setup), 0.5);
        let (mut scratch, mut out) = (vec![0f32; 64], vec![0f32; 192]);
        for b in out.chunks_mut(64) {
            o.render(&mut scratch, b);
        }
        assert!(out[..64].iter().all(|v| *v == 0.5));
        for k in 0..64 {
            let want = 0.5 * (k as f64 * std::f64::consts::FRAC_PI_2 / 64.0).cos();
            assert!((out[64 + k] as f64 - want).abs() < 1e-6, "{k}: {} vs {want}", out[64 + k]);
        }
        assert!(out[129..].iter().all(|v| *v == 0.0) && out[128].abs() < 1e-7);
    }

    #[test]
    fn the_level_matches_the_trial_for_d4_key_48() {
        // Model level 0.25, 0 dB, level gain 0.031170333 at 32/127.
        let l = release_level(0.25, 0.0, 0.0, true, 0.031_170_333);
        assert!((l - 0.074_498_88).abs() < 1e-7);
        assert_eq!(release_level(0.25, -95.0, 0.0, true, 0.03), 0.0);
    }
}
