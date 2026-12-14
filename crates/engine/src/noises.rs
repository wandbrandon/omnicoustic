//! Action noises: damper noise, the key-release and pedal sample players,
//! and the damper woosh trigger.
use super::*;
use dsp::math::db_to_gain;

/// Recorded action noises (`percu*.dat`), resampled to the engine rate.
/// Voices mix the percussion sample of their key into their own signal at
/// note-on; each voice plays the key-release slices at note-off; the pedal
/// sounds play as one-shots. Gains are linear and already include the
/// preset's noise controls.
#[derive(Debug, Clone, Default)]
pub struct NoiseSamples {
    /// (sampled key, samples), sorted by key; a note uses the nearest key.
    pub percussion: Vec<(u8, Vec<f32>)>,
    pub hammer_gain: f32,
    /// The key noise sample and its slices, played by each voice
    /// at note-off (`physics::key_release`).
    pub key_release: Option<KeyReleaseNoise>,
    /// The pedal press / release samples, one vector per
    /// recorded channel (two in the packages: mic m plays channel m mod the
    /// channel count, as the harp reverb output repeats).
    pub pedal_down: Option<Vec<Vec<f32>>>,
    pub pedal_up: Option<Vec<Vec<f32>>>,
    /// The pedal woosh (`woosh.cc`) playing `pedal_down` / `pedal_up`, or
    /// `None` when the model has none.
    pub woosh: Option<WooshConfig>,
}

/// The woosh settings for the press and release directions, and the
/// trigger the harp stage runs every block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WooshConfig {
    /// Per direction (press, release): the level at unit pedal speed (1/s).
    pub gain: [f32; 2],
    /// Seconds: the speed is capped at 1 / window, and a movement is
    /// measured over at most 2 · window.
    pub window: f32,
    /// Seconds for a woosh to fall 90 dB once the pedal is back under
    /// 5/127.
    pub release_time: f32,
    /// The preset's celeste; the trigger takes its factor x at the pedal's
    /// position.
    pub celeste: physics::lifecycle::Celeste,
    /// A woosh starts at 10^(2x·depth/20) times its level.
    pub depth: f32,
}

/// The per-sample factor that takes a
/// woosh down 90 dB in `release_time` seconds, 1 when that rounds to 0.
pub(crate) fn woosh_decay(sample_rate: f32, release_time: f32) -> f32 {
    let a = (-90. / sample_rate) / release_time;
    db_to_gain(a)
}

/// woosh.cc thresholds: 5/127 starts a movement, past 1/2 is a full stroke.
pub(crate) const WOOSH_START: f32 = 5.0 / 127.0;

pub(crate) const WOOSH_FULL: f32 = 0.5;

/// One direction's trigger state.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WooshState {
    pub(crate) frames: Option<u32>,
    pub(crate) last: f32,
    pub(crate) start: f32,
}

impl WooshState {
    /// At rest with its input at `p`: a direction whose input already sits
    /// past the start threshold has not moved (the release direction reads
    /// 1 − pedal, so with the pedal up it sits at 1; a harp's sustain
    /// response maps the pedal at rest to 1, so the press direction does:
    /// the trial's Triple Harp is silent until its first note, where a start
    /// from 0 fired a press woosh in the second block).
    pub(crate) const fn at_rest(p: f32) -> Self {
        WooshState { frames: None, last: p, start: 0. }
    }

    /// One block of `frames` at pedal input `p`: the gain
    /// to start a woosh at, if one triggers. The elapsed time is frames /
    /// rate.
    pub(crate) fn advance(
        &mut self,
        c: &WooshConfig,
        gain: f32,
        p: f32,
        celeste_pedal: f32,
        frames: u32,
        sample_rate: f32,
    ) -> Option<f32> {
        let inv_rate = 1. / sample_rate;
        let mut fire = false;
        let mut speed = 0f32;
        if self.last < WOOSH_START && WOOSH_START <= p && self.frames.is_none() {
            self.frames = Some(0);
            self.start = p;
            if WOOSH_FULL < p {
                fire = true;
                speed = 1. / c.window;
            }
        }
        if let Some(n) = self.frames.as_mut() {
            *n += frames;
            let t = inv_rate * *n as f32;
            if p != self.start || c.window + c.window < t {
                fire = true;
                speed = ((p - self.start) / t).max(0.);
            }
        }
        self.last = p;
        // Without gain a fired measure is not ended: it keeps counting from
        // its old start.
        if !(0. < gain && fire) {
            return None;
        }
        self.frames = None;
        let cap = 1. / c.window;
        let s = if cap < speed { cap } else { speed };
        if s == 0. {
            return None;
        }
        let x = c.celeste.factor(celeste_pedal);
        let y = (x + x) * c.depth;
        let e = db_to_gain(y);
        Some(gain * s * e)
    }
}

/// The damper noise generator of one voice (on the first plane right
/// after the plane gains). Ours takes the plane at `scale` times its natural
/// level and divides it out on the way in and back on the way out.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DamperNoise {
    /// Level.
    pub level: f32,
    /// Knee of the contact nonlinearity.
    pub knee: f32,
    /// Damper lift the generator has reached; 1 at setup.
    pub(crate) lift: f32,
    /// Largest lift change per sample.
    pub(crate) max_step: f32,
    /// Oscillator (cos, sin) and its per-sample rotation
    /// by 2π·f0/rate.
    pub(crate) osc: (f32, f32),
    pub(crate) rot: (f32, f32),
    /// Last block's peak.
    pub(crate) peak: f32,
    /// The key's equalizer: per-section (b1, b2, -a1, -a2), the
    /// product of the section gains, and the shared cascade state.
    pub(crate) coefs: [[f32; 4]; 3],
    pub(crate) gain: f32,
    pub(crate) state: [[f32; 2]; 4],
}

impl DamperNoise {
    pub(crate) fn new(c: &DamperNoiseConfig, sample_rate: f32) -> Option<Self> {
        if c.level == 0.0 {
            return None;
        }
        let mut coefs = [[0f32; 4]; 3];
        let mut gain = 1f32;
        for (k, &(kind, hz, db, q)) in c.bands.iter().enumerate() {
            let s = effects::eq::design(kind, hz / (sample_rate * 0.5), q, db);
            coefs[k] = [s.b1, s.b2, -s.a1, -s.a2];
            gain *= s.gain;
        }
        // One sincos of f0/rate·2π.
        let (sn, cs) = (c.fundamental / sample_rate * std::f32::consts::TAU).sin_cos();
        Some(Self {
            level: c.level,
            knee: c.knee,
            lift: 1.0,
            max_step: 1.0 / (c.fall_min * sample_rate),
            osc: (1.0, 0.0),
            rot: (cs, sn),
            peak: 0.0,
            coefs,
            gain,
            state: [[0.0; 2]; 4],
        })
    }

    /// Adds the noise for one block to `out` (the voice signal at `scale`
    /// times its pre-gain level), with the damper lift heading to `target`.
    pub(crate) fn render(&mut self, out: &mut [f32], target: f32, scale: f32, scratch: &mut [f32]) {
        let n = out.len();
        if n == 0 || scale == 0.0 || self.level == 0.0 {
            return;
        }
        let d = target - self.lift;
        let (start, step) = if (d.abs() as f64) <= 1e-5 {
            self.lift = target;
            (target, 0.0)
        } else {
            (self.lift, d / n as f32)
        };
        let step = step.max(-self.max_step).min(self.max_step);
        if target == 1.0 && start == 1.0 && (self.peak as f64) <= 1e-4 {
            self.peak = 0.0;
            return;
        }
        // Contact nonlinearity on |x| with a knee at c/2, weighted by how
        // far the damper is down. It runs in four lanes: lift
        // start, start + step, fma(2, step, start), fma(3, step, start),
        // each moving by 4·step.
        let c = self.knee;
        let (half, offset, slope) = (c * 0.5, 1.0 - c, 2.0 / c - 1.0);
        let e = &mut scratch[..n];
        let step4 = step * 4.0;
        let mut l = [start, start + step, 2f32.mul_add(step, start), 3f32.mul_add(step, start)];
        // The lanes move on after each whole group of four; a shorter tail
        // reads its lanes as they stand, and the lift then continues from
        // the lane after the tail's last.
        for (chunk, xs) in e.chunks_mut(4).zip(out.chunks(4)) {
            let whole = chunk.len() == 4;
            for ((o, x), lane) in chunk.iter_mut().zip(xs).zip(l.iter_mut()) {
                let a = (x / scale).abs();
                let g = if half >= a { a * slope } else { offset + a };
                *o = (1.0 - *lane) * g;
                if whole {
                    *lane += step4;
                }
            }
        }
        let next = l[n % 4];
        self.lift = if (next as f64) > 0.9999 { 1.0 } else { next };
        // The key's equalizer, master gain 1 (inline here: effects::eq's
        // copy allocates).
        if (e[0].abs() as f64) < 1.0e-5 {
            for s in &mut self.state {
                if s[1].abs() + s[0].abs() < 1.0e-20 {
                    *s = [0.0; 2];
                }
            }
        }
        for v in e.iter_mut() {
            let mut sig = *v;
            for i in 0..3 {
                let k = self.coefs[i];
                let [x2, x1] = self.state[i];
                let [y2, y1] = self.state[i + 1];
                self.state[i] = [x1, sig];
                sig = x1 * k[0] + sig + x2 * k[1] + y2 * k[3] + y1 * k[2];
            }
            let last = self.state[3];
            self.state[3] = [last[1], sig];
            *v = sig * self.gain;
        }
        // (x · level / 5) · (2·cos(2π·f0·t) + 3); the oscillator turns by
        // a fused complex product.
        let k = self.level / 5.0;
        let mut peak = 0f32;
        for (o, v) in out.iter_mut().zip(e.iter()) {
            let (cs, sn) = self.osc;
            let y = (v * k) * ((cs + cs) + 3.0);
            peak = peak.max(y.abs());
            *o += y * scale;
            let (r0, r1) = self.rot;
            self.osc = (r0.mul_add(cs, -(r1 * sn)), r1.mul_add(cs, r0 * sn));
        }
        self.peak = peak;
    }
}

/// Which noise a [`NoisePlayer`] reads from the bank's [`NoiseSamples`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum NoiseSource {
    Percussion(usize),
    PedalDown,
    PedalUp,
}

/// One playing noise sample. `bus` is the key (0..128) whose mic delays it
/// takes, or `SOURCES - 1` for the soundboard output.
#[derive(Debug, Clone, Copy)]
pub(crate) struct NoisePlayer {
    pub(crate) source: NoiseSource,
    pub(crate) pos: usize,
    pub(crate) gain: f32,
    pub(crate) bus: usize,
    /// Per-sample gain factor (1 except a woosh whose
    /// pedal has gone back).
    pub(crate) decay: f32,
}

/// Concurrent noise samples; the oldest is replaced when all are busy.
pub(crate) const NOISE_PLAYERS: usize = 32;

/// The channels of a noise sample (the percussion samples are mono).
pub(crate) fn noise_samples(n: &NoiseSamples, source: NoiseSource) -> Option<&[Vec<f32>]> {
    match source {
        NoiseSource::Percussion(i) => n.percussion.get(i).map(|(_, x)| std::slice::from_ref(x)),
        NoiseSource::PedalDown => n.pedal_down.as_deref(),
        NoiseSource::PedalUp => n.pedal_up.as_deref(),
    }
}

#[cfg(test)]
mod damper_noise_tests {
    use super::*;

    fn config() -> DamperNoiseConfig {
        DamperNoiseConfig {
            level: 0.1,
            knee: 0.5,
            fall_min: 0.01,
            fundamental: 220.0,
            bands: [
                (effects::eq::BandKind::HighPass, 100.0, 0.0, 0.707),
                (effects::eq::BandKind::LowShelf, 500.0, 0.0, 0.5),
                (effects::eq::BandKind::HighShelf, 4000.0, -10.0, 0.707),
            ],
        }
    }

    #[test]
    fn silent_while_lifted_and_buzzes_as_the_damper_lands() {
        let mut dn = DamperNoise::new(&config(), 48000.0).unwrap();
        let mut scratch = vec![0f32; 256];
        let signal: Vec<f32> = (0..256).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let mut out = signal.clone();
        dn.render(&mut out, 1.0, 1.0, &mut scratch);
        assert_eq!(out, signal, "a lifted damper adds nothing");
        let mut energy = 0f32;
        for _ in 0..8 {
            let mut out = signal.clone();
            dn.render(&mut out, 0.0, 1.0, &mut scratch);
            energy += out.iter().zip(&signal).map(|(a, b)| (a - b) * (a - b)).sum::<f32>();
        }
        assert!(energy > 0.0 && energy.is_finite());
        // The lift falls no faster than the shortest damper fall time.
        assert!(dn.lift <= 1.0 - 256.0 / 480.0 + 1e-3 || dn.lift == 0.0);
    }
}

#[cfg(test)]
mod woosh_tests {
    use super::*;

    const C: WooshConfig = WooshConfig {
        gain: [0.002, 0.003],
        window: 0.09,
        release_time: 1.0,
        celeste: physics::lifecycle::Celeste { reversed: 0.0, amount: 0.0 },
        depth: 0.0,
    };

    /// A pedal jumping past half travel triggers at once at the capped
    /// speed 1 / window.
    #[test]
    fn a_full_stroke_triggers_at_the_capped_speed() {
        let mut s = WooshState::at_rest(0.);
        let g = s.advance(&C, C.gain[0], 1.0, 0.0, 256, 48_000.).unwrap();
        assert!((g - C.gain[0] / C.window).abs() < 1e-6, "{g}");
        // Held: no second trigger.
        assert_eq!(s.advance(&C, C.gain[0], 1.0, 0.0, 256, 48_000.), None);
    }

    /// A slow press is measured from where it crossed 5/127, over the
    /// frames since the start of that block.
    #[test]
    fn a_slow_press_takes_its_speed() {
        let mut s = WooshState::at_rest(0.);
        assert_eq!(s.advance(&C, C.gain[0], 0.1, 0.0, 4800, 48_000.), None);
        // Two 0.1 s blocks counted, 0.2 travelled: speed 1/s.
        let g = s.advance(&C, C.gain[0], 0.3, 0.0, 4800, 48_000.).unwrap();
        assert!((g - C.gain[0]).abs() < 1e-6, "{g}");
    }

    /// A pedal that crosses 5/127 and stays put fires at speed 0 after
    /// 2 · window, which starts nothing.
    #[test]
    fn a_stalled_press_starts_nothing() {
        let mut s = WooshState::at_rest(0.);
        assert_eq!(s.advance(&C, C.gain[0], 0.1, 0.0, 256, 48_000.), None);
        for _ in 0..40 {
            assert_eq!(s.advance(&C, C.gain[0], 0.1, 0.0, 256, 48_000.), None);
        }
        assert!(s.frames.is_none());
    }
}
