//! The swish of the dampers leaving or touching the strings, synthesised
//! from a looped noise table. Models that enable it (both Steinway D) use it
//! instead of the pedal woosh samples.
//!
//! * Detector, once per block after the block's events, with the per-key
//!   damper positions the harp network reads and the pedal floor: each key's
//!   position is max(floor, damper). When it crosses 0.25 a 25 ms timer
//!   starts (decremented by the block length); when that runs out,
//!   |position − position before the crossing| times the key's weight joins
//!   the block's sum. The synth input is −|sum|, held for one block.
//! * Synth, per sample: a first-order 1 kHz high-pass on the input, its
//!   magnitude through two 7 Hz low-passes, then
//!   `out_scale · (x · in_scale)^e` (e = max(0.1, 1 − (base + 2·gain·
//!   gain_scale [+ max(dyn, 0)]) / range)) through a 100 Hz low-pass. Above
//!   1e-6 the envelope plays the noise table (looping from `loop_start`)
//!   at `level`; below it the state resets. The table restarts whenever
//!   the input rises after a fall.
//! * The result is added to the network's first input bus, to the network
//!   output times `to_output` and to the reverb input times `to_reverb`.
//! * Equalizer on the synth output, in place: with a nonzero gain x it is
//!   the celeste equalizer (the model's bands scaled by x·(8 − 4x)/3,
//!   master gain 10^(2x·G/20) for the model's level G in dB); with gain 0
//!   it passes the signal untouched.
use dsp::signal::one_pole::OnePole;
use std::sync::Arc;

/// The synth's settings, built off the audio thread.
#[derive(Debug, Clone)]
pub struct DamperWooshSetup {
    /// The model's level · 10^(Pedal Noise / 20); 0 disables.
    pub level: f32,
    /// The looped noise table at the engine rate.
    pub table: Arc<[f32]>,
    /// Loop start (the cross-faded length).
    pub loop_start: usize,
    /// Per MIDI key (0 = not counted): a model curve over the damped keys,
    /// normalised to mean 1.
    pub weights: Vec<f32>,
    /// Seconds per block.
    pub block_seconds: f32,
    /// The drive of the exponent: a model base, (40 − dynamics) / 4,
    /// 20·log10(max(count / max weight, 1.1)) for the range, and a model
    /// gain scale.
    pub base: f32,
    pub dynamics: f32,
    pub range: f32,
    pub gain_scale: f32,
    /// count / 545 and its inverse.
    pub out_scale: f32,
    pub in_scale: f32,
    /// The preset's celeste. The process gain is its factor at the pedal's
    /// position (0.55 on the Felt presets with the pedal up, 0 without
    /// Reversed Celeste).
    pub celeste: physics::lifecycle::Celeste,
    /// The celeste equalizer's bands at their model gains (master gain 1)
    /// and the model's level G in dB; `None` without bands. The synth runs
    /// it at the celeste factor x of the pedal's position, whenever that
    /// moves (the trial's 0x1005f5dd0 redesigns it for a new factor): band
    /// gains times x·(8 − 4x)/3, master gain 10^(2x·G/20), and the signal
    /// untouched at x = 0.
    pub celeste_eq: Option<(effects::eq::EqSpec, f32)>,
    /// Send levels to the network output and to the reverb.
    pub to_output: f32,
    pub to_reverb: f32,
    /// The pedal's thumps (pressed, let up) at the engine rate, and their
    /// gains into the string network's input (on `level`) and into its
    /// output (with the preset's Pedal Noise).
    pub thumps: [Option<Arc<[f32]>>; 2],
    pub thump_gains: [[f32; 2]; 2],
}

/// What the detector holds for one key.
#[derive(Debug, Clone, Copy, PartialEq)]
enum KeyWatch {
    /// Following the key's position.
    Watching { position: f32 },
    /// The position crossed 0.25 from `before`; the timer has `left`
    /// seconds to run.
    Timing { left: f32, before: f32 },
}

/// A pedal thump playing: pressed (else let up), its next sample, its speed
/// level and the samples it still waits.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Thump {
    press: bool,
    at: usize,
    level: f32,
    delay: usize,
}

/// Which way the synth input last moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Unknown,
    Falling,
    Rising,
}

/// Runtime state of the synth.
#[derive(Debug)]
pub struct DamperWoosh {
    setup: DamperWooshSetup,
    rate: f32,
    highpass: OnePole,
    smooth: OnePole,
    shape: OnePole,
    keys: Vec<KeyWatch>,
    /// Last block's input (`None` before the first block, when the
    /// detector only records each key's position, the synth seeds its
    /// high-pass at rest and the input compares against −1), and this
    /// block's.
    previous: Option<f32>,
    input: f32,
    direction: Direction,
    /// The block's largest envelope.
    peak: f32,
    /// The next table index while the table plays. A restart returns it
    /// to idle without the filter reset that the envelope's falling below
    /// 1e-6 gives a playing table, so a restart whose first sample is
    /// below that keeps the filter states.
    table: Option<usize>,
    /// Filter states (y, x): the high-pass and the three low-passes.
    hp: (f32, f32),
    lp1: (f32, f32),
    lp2: (f32, f32),
    lp3: (f32, f32),
    /// The celeste equalizer, its spec at the factor it was last set to,
    /// and that factor (0: off).
    eq: Option<effects::eq::ParametricEq>,
    eq_spec: effects::eq::EqSpec,
    eq_factor: f32,
    /// Thumps playing.
    thumps: Vec<Thump>,
    /// The synth's output, and the thumps' into the network's input and
    /// into its output.
    pub(crate) out: Vec<f32>,
    pub(crate) thump_in: Vec<f32>,
    pub(crate) thump_out: Vec<f32>,
}

impl DamperWoosh {
    pub fn new(setup: DamperWooshSetup, rate: f32, max_block: usize) -> Self {
        let n = setup.weights.len();
        let eq = setup.celeste_eq.as_ref().map(|_| effects::eq::ParametricEq::new(rate, 1));
        let eq_spec = setup.celeste_eq.as_ref().map_or(
            effects::eq::EqSpec { master_gain: 1.0, bands: Vec::new(), zero_gain_without_gain_control: false },
            |(spec, _)| spec.clone(),
        );
        Self {
            eq,
            eq_spec,
            eq_factor: 0.0,
            highpass: OnePole::highpass((1000.0 / (rate * 0.5)) as f64),
            smooth: OnePole::lowpass((7.0 / (rate * 0.5)) as f64),
            shape: OnePole::lowpass((100.0 / (rate * 0.5)) as f64),
            keys: vec![KeyWatch::Watching { position: 0.0 }; n],
            setup,
            rate,
            previous: None,
            input: 0.0,
            direction: Direction::Unknown,
            peak: 0.0,
            table: None,
            hp: (0.0, 0.0),
            lp1: (0.0, 0.0),
            lp2: (0.0, 0.0),
            lp3: (0.0, 0.0),
            thumps: Vec::new(),
            out: vec![0.0; max_block],
            thump_in: vec![0.0; max_block],
            thump_out: vec![0.0; max_block],
        }
    }

    pub fn rate(&self) -> f32 {
        self.rate
    }

    /// The last block's largest envelope.
    pub fn peak(&self) -> f32 {
        self.peak
    }

    /// This block's synth input.
    pub fn input(&self) -> f32 {
        self.input
    }

    pub fn setup(&self) -> &DamperWooshSetup {
        &self.setup
    }

    /// The detector: `position(key)` is the damper lift of a MIDI key.
    pub fn detect(&mut self, floor: f32, position: impl Fn(usize) -> f32) {
        self.input = 0.0;
        if self.setup.level == 0.0 {
            return;
        }
        if self.previous.is_none() {
            for (k, s) in self.keys.iter_mut().enumerate() {
                let p = position(k);
                *s = KeyWatch::Watching { position: if floor <= p { p } else { floor } };
            }
            return;
        }
        let dt = self.setup.block_seconds;
        let mut sum = 0f32;
        for (k, s) in self.keys.iter_mut().enumerate() {
            let w = self.setup.weights[k];
            let p = position(k);
            let p = if floor <= p { p } else { floor };
            *s = match *s {
                KeyWatch::Watching { position: before } => {
                    let up = before <= 0.25 && p > 0.25;
                    let down = before >= 0.25 && p < 0.25;
                    if up || down {
                        KeyWatch::Timing { left: 0.025, before }
                    } else {
                        KeyWatch::Watching { position: p }
                    }
                }
                KeyWatch::Timing { left, before } => {
                    let left = left - dt;
                    if left <= 0.0 {
                        sum += (p - before).abs() * w;
                        KeyWatch::Watching { position: p }
                    } else {
                        KeyWatch::Timing { left, before }
                    }
                }
            };
        }
        if sum != 0.0 {
            self.input = -sum.abs();
        }
    }

    /// A thump of the pedal (pressed down or let up) at `level`, its speed
    /// level, starting `delay` samples into the next [`Self::process`].
    pub fn thump(&mut self, press: bool, level: f32, delay: usize) {
        let d = usize::from(!press);
        if level != 0.0 && self.setup.thumps[d].is_some() && self.setup.thump_gains[d] != [0.0, 0.0] {
            self.thumps.push(Thump { press, at: 0, level, delay });
        }
    }

    /// The synth over `n` samples into `self.out`, the thumps into
    /// `self.thump_in` and `self.thump_out`. Returns whether any sample is
    /// nonzero.
    pub fn process(&mut self, n: usize, celeste_pedal: f32) -> bool {
        let mut buf = std::mem::take(&mut self.out);
        let mut any = self.run(&mut buf[..n], celeste_pedal);
        let x = self.setup.celeste.factor(celeste_pedal);
        if let (Some(eq), Some((model, level_db))) = (self.eq.as_mut(), self.setup.celeste_eq.as_ref()) {
            if x != self.eq_factor {
                self.eq_factor = x;
                if x != 0.0 {
                    let k = x * (8.0 - 4.0 * x) / 3.0;
                    for (band, model) in self.eq_spec.bands.iter_mut().zip(&model.bands) {
                        band.gain_db = k * model.gain_db;
                    }
                    self.eq_spec.master_gain = dsp::math::db_to_gain(2.0 * x * level_db);
                    eq.configure(self.rate, 1, &self.eq_spec, effects::eq::Ramp::Smooth);
                }
            }
            if x != 0.0 {
                eq.process_channel(0, &mut buf[..n]);
                any = buf[..n].iter().any(|v| *v != 0.0);
            }
        }
        let s = &self.setup;
        let (to_in, to_out) = (&mut self.thump_in, &mut self.thump_out);
        to_in[..n].fill(0.0);
        to_out[..n].fill(0.0);
        self.thumps.retain_mut(|t| {
            let d = usize::from(!t.press);
            let Some(x) = &s.thumps[d] else { return false };
            let skip = t.delay.min(n);
            t.delay -= skip;
            let [g_in, g_out] = s.thump_gains[d].map(|g| g * t.level);
            let take = x.len().saturating_sub(t.at).min(n - skip);
            let (to_in, to_out) = (&mut to_in[skip..skip + take], &mut to_out[skip..skip + take]);
            for ((i, o), v) in to_in.iter_mut().zip(to_out.iter_mut()).zip(&x[t.at..t.at + take]) {
                *i += g_in * s.level * v;
                *o += g_out * v;
            }
            any |= take > 0;
            t.at += take;
            t.at < x.len()
        });
        self.out = buf;
        any
    }

    fn run(&mut self, out: &mut [f32], celeste_pedal: f32) -> bool {
        let s = &self.setup;
        if s.level == 0.0 {
            out.fill(0.0);
            return false;
        }
        let OnePole { b_x1: hb1, b_x: hb0, a1: ha1, .. } = self.highpass;
        // The high-pass state at rest for a constant input.
        let rest = |u: f32| (u * (hb0 + hb1)) / (ha1 + 1.0);
        let u = self.input;
        self.peak = 0.0;
        if self.previous.is_none() {
            self.hp = (rest(u), u);
        }
        let previous = self.previous.unwrap_or(-1.0);
        if previous < u && self.direction == Direction::Falling {
            self.table = None;
        }
        if u != previous {
            self.direction = if u < previous { Direction::Falling } else { Direction::Rising };
        }
        self.previous = Some(u);
        let gain = s.celeste.factor(celeste_pedal);
        let mut drive = s.base + s.gain_scale * (gain + gain);
        if drive > 0.0 {
            drive += s.dynamics.max(0.0);
        }
        let e = (1.0 - drive / s.range).max(0.1);
        let OnePole { b_x1: lb1, b_x: lb0, a1: la1, .. } = self.smooth;
        let OnePole { b_x1: sb1, b_x: sb0, a1: sa1, .. } = self.shape;
        let mut any = false;
        for (i, o) in out.iter_mut().enumerate() {
            let acc = hb1 * self.hp.1 + hb0 * u;
            let mut y = acc - ha1 * self.hp.0;
            self.hp.1 = u;
            let a = (acc - ha1 * self.hp.0).abs();
            if i == 0 && y != 0.0 && a < 1e-20 {
                y = rest(u);
            }
            self.hp.0 = y;
            let (v, x1, y1, z, w);
            if i != 0 || u * 1e-6 <= a {
                v = if u * 1e-6 <= a { a } else { 0.0 };
                (x1, y1) = (self.lp1.1, self.lp1.0);
                (z, w) = self.lp2;
            } else {
                v = 0.0;
                (x1, y1) =
                    if (self.lp1.1.abs() + self.lp1.0.abs()) >= 1e-16 { (self.lp1.1, self.lp1.0) } else { (0.0, 0.0) };
                (z, w) = if self.lp2.1.abs() + self.lp2.0.abs() < 1e-16 { (0.0, 0.0) } else { self.lp2 };
            }
            let m = (lb1 * x1 + lb0 * v) - y1 * la1;
            self.lp1 = (m, v);
            let mut env = (lb1 * w + lb0 * m) - z * la1;
            self.lp2 = (env, m);
            if drive > 0.0 {
                if env != 0.0 {
                    env = s.out_scale * (env * s.in_scale).powf(e);
                }
                let last = self.lp3.1;
                self.lp3.1 = env;
                env = (sb1 * last + sb0 * env) - self.lp3.0 * sa1;
                self.lp3.0 = env;
            }
            if env <= 1e-6 {
                env = 0.0;
                if self.table.take().is_some() {
                    self.hp = (rest(u), u);
                    self.lp1 = (0.0, 0.0);
                    self.lp2 = (0.0, 0.0);
                    self.lp3 = (0.0, 0.0);
                }
            } else {
                self.peak = self.peak.max(env);
                let mut j = self.table.unwrap_or(0);
                if j >= s.table.len() {
                    j = s.loop_start;
                }
                self.table = Some(j + 1);
                env = env * s.table[j] * s.level;
                any = true;
            }
            *o = env;
        }
        any
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_match_the_trial_data_block() {
        // Coefficients from the trial at 48 kHz: (b on the previous input, b on the input, a1).
        let bits = |f: OnePole| [f.b_x1, f.b_x, f.a1].map(f32::to_bits);
        let w = |hz: f32| (hz / (48000.0 * 0.5)) as f64;
        assert_eq!(bits(OnePole::highpass(w(1000.0))), [0xbf7040c4, 0x3f7040c4, 0xbf608187]);
        assert_eq!(bits(OnePole::lowpass(w(7.0))), [0x39f0178d, 0x39f0178d, 0xbf7fc3fa]);
        assert_eq!(bits(OnePole::lowpass(w(100.0))), [0x3bd51315, 0x3bd51315, 0xbf7cabb4]);
    }

    #[test]
    fn a_damper_lift_fires_after_25_ms_with_the_key_weight() {
        let mut weights = vec![0.0; 128];
        weights[60] = 1.936;
        let setup = DamperWooshSetup {
            level: 0.008,
            table: vec![0.5; 4096].into(),
            loop_start: 2432,
            weights,
            block_seconds: 64.0 / 48000.0,
            base: 24.0,
            dynamics: -1.25,
            range: 32.6441,
            gain_scale: 20.0,
            out_scale: 0.152294,
            in_scale: 6.56627,
            celeste: physics::lifecycle::Celeste::default(),
            celeste_eq: None,
            to_output: 9.0,
            to_reverb: 1.0,
            thumps: [None, None],
            thump_gains: [[0.0, 0.0], [0.0, 0.0]],
        };
        let mut w = DamperWoosh::new(setup, 48000.0, 64);
        let mut lift = 0.0f32;
        let mut fired = Vec::new();
        for block in 0..80 {
            if block == 2 {
                lift = 1.0;
            }
            w.detect(0.0, |k| if k == 60 { lift } else { 0.0 });
            if w.input != 0.0 {
                fired.push((block, w.input));
            }
            w.process(64, 0.0);
        }
        // Crossing at block 2, 25 ms = 18.75 blocks later.
        assert_eq!(fired, vec![(21, -1.936)]);
        assert!(w.out.iter().any(|v| *v != 0.0) || w.table.is_some());
    }

    #[test]
    fn a_thump_plays_into_the_network_input_and_output_at_its_gains() {
        let thump: Arc<[f32]> = vec![1.0, -0.5, 0.25].into();
        let setup = DamperWooshSetup {
            level: 0.01,
            table: vec![0.0; 64].into(),
            loop_start: 0,
            weights: vec![0.0; 128],
            block_seconds: 64.0 / 48000.0,
            base: 24.0,
            dynamics: 0.0,
            range: 30.0,
            gain_scale: 20.0,
            out_scale: 1.0,
            in_scale: 1.0,
            celeste: physics::lifecycle::Celeste::default(),
            celeste_eq: None,
            to_output: 9.0,
            to_reverb: 1.0,
            thumps: [Some(thump), None],
            thump_gains: [[0.5, 0.25], [0.5, 0.25]],
        };
        let mut w = DamperWoosh::new(setup, 48000.0, 4);
        w.thump(true, 0.8, 0);
        // Let up: no release sample, nothing plays.
        w.thump(false, 1.0, 0);
        assert!(w.process(4, 0.0));
        let (g_in, g_out) = (0.8 * 0.5 * 0.01, 0.8 * 0.25);
        assert_eq!(&w.thump_in[..4], &[g_in, -0.5 * g_in, 0.25 * g_in, 0.0]);
        assert_eq!(&w.thump_out[..4], &[g_out, -0.5 * g_out, 0.25 * g_out, 0.0]);
        assert!(!w.process(4, 0.0));
    }
}
