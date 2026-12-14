//! The final mixer runs after the room reverb, the Clavinet equalizer and
//! the effects chain.
//!
//! The final mixer is the mic-to-bus matrix. Its inputs are the active mics
//! (one mono channel each, in the order of [`crate::microphones::active_mics`]),
//! its outputs the buses. Each mic holds one send per bus:
//! `{level dB, pan, delay L s, delay R s, invert L, invert R, solo, mute}`.
//! The bus table holds `{bus volume dB, bus pan}`. Bus `k` owns
//! `channels[k]` consecutive output channels (1 or 2).
//!
//! Gain law: when `level > -60` and
//! `bus_db > -60`, `g = 10^(min(level + bus_db, 32)/20)`. The pan uses
//! `a = (pan+1)*pi/4`, so `L = g*cos a` and `R = g*sin a` (with exact
//! endpoints). Stereo buses then scale by `sqrt2*cos b` and `sqrt2*sin b`,
//! with `b = (bus_pan+1)*pi/4`. Inverts negate. Mute, or a solo on that bus
//! when this send is not soloed, zeroes the send. Delays are relative to
//! the smallest delay of any audible send (pass 0).
//!
//! The routes run on the write-ahead mixer ([`McMixer`]), configured
//! with the block size, a 0.55 s line and 0.1 s crossfades. Inputs pass
//! through input anti-clicks first.
//!
//! When there is no mic model, output channel `i` gets a route from mic
//! `i % mics` with no delay and gain 0.

use crate::chain::AntiClick;
use crate::delay::McMixer;
use dsp::math::db_to_gain;

/// One mic-to-bus send, the preset's own. Presets older than format v5
/// store it in a legacy form converted by [`crate::microphones::legacy_sends`].
pub use library::preset::MicSend;

/// One bus, with its channel count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bus {
    /// Bus volume in dB (`Bus[j].Volume`).
    pub gain_db: f32,
    /// Bus pan.
    pub pan: f32,
    pub channels: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FinalMixerConfig {
    pub sample_rate: f32,
    pub block_size: usize,
    /// `None` reproduces the no-model branch.
    pub buses: Option<Vec<Bus>>,
    /// `sends[mic][bus]`, active mics only.
    pub sends: Vec<Vec<MicSend>>,
    /// The number of output channels for the no-model branch.
    pub outputs: usize,
}

fn pan_law(p: f32, g: f32) -> (f32, f32) {
    if p == -1.0 {
        (g, 0.0)
    } else if p == 1.0 {
        (0.0, g)
    } else {
        // One sincos of (p + 1)·π/4.
        let (s, c) = ((p + 1.0) * std::f32::consts::FRAC_PI_4).sin_cos();
        (c * g, s * g)
    }
}

/// Returns the routes `(mic, output channel, delay_s, gain)`.
pub fn routes(cfg: &FinalMixerConfig) -> Vec<(usize, usize, f32, f32)> {
    let nsrc = cfg.sends.len();
    let Some(buses) = &cfg.buses else {
        if nsrc == 0 {
            return Vec::new();
        }
        return (0..cfg.outputs).map(|i| (i % nsrc, i, 0.0, 0.0)).collect();
    };
    let mut first = Vec::with_capacity(buses.len());
    let mut acc = 0;
    for m in buses {
        first.push(acc);
        acc += m.channels;
    }
    let sqrt2 = std::f32::consts::SQRT_2;
    let mut solo = vec![false; buses.len()];
    let mut min_d = 1.0e10f32;
    let mut out = Vec::new();
    for pass in 0..2 {
        for (s, sends) in cfg.sends.iter().enumerate() {
            for (k, (m, r)) in buses.iter().zip(sends.iter()).enumerate() {
                if r.solo {
                    solo[k] = true;
                }
                if !(-60.0 < r.level_db && -60.0 < m.gain_db) {
                    continue;
                }
                let db = m.gain_db + r.level_db;
                let db = if db <= 32.0 { db } else { 32.0 };
                let g = db_to_gain(db);
                let (mut l, mut rr) = pan_law(r.pan.clamp(-1.0, 1.0), g);
                if m.channels > 1 {
                    let (fl, fr) = pan_law(m.pan.clamp(-1.0, 1.0), sqrt2);
                    l *= fl;
                    rr *= fr;
                }
                if r.invert_l {
                    l = -l;
                }
                if r.invert_r {
                    rr = -rr;
                }
                if pass == 0 {
                    let mut d = min_d;
                    if l != 0.0 && r.delay_l < min_d {
                        d = r.delay_l;
                    }
                    if rr != 0.0 && r.delay_r < d {
                        d = r.delay_r;
                    }
                    min_d = d;
                } else {
                    if r.mute || (solo[k] && !r.solo) {
                        l = 0.0;
                        rr = 0.0;
                    }
                    if l != 0.0 && m.channels >= 1 {
                        out.push((s, first[k], r.delay_l - min_d, l));
                    }
                    if rr != 0.0 && m.channels > 1 {
                        out.push((s, first[k] + 1, r.delay_r - min_d, rr));
                    }
                }
            }
        }
    }
    out
}

#[derive(Debug)]
pub struct FinalMixer {
    cfg: FinalMixerConfig,
    outputs: usize,
    mixer: McMixer,
    input_ac: Vec<AntiClick>,
    /// Anti-clicked copy of the inputs, reused so `process` does not
    /// allocate once it has seen the largest block.
    chunk: Vec<Vec<f32>>,
}

impl FinalMixer {
    pub fn new(cfg: FinalMixerConfig) -> Self {
        let outputs = match &cfg.buses {
            Some(m) => m.iter().map(|m| m.channels).sum(),
            None => cfg.outputs,
        };
        let mut mixer = McMixer::new(cfg.sample_rate, 0);
        mixer.reconfigure(cfg.sample_rate, outputs, cfg.block_size, 0.55, 0.1);
        mixer.set_routes(&routes(&cfg));
        // The mix sounds at full level from the first sample.
        mixer.settle();
        let input_ac = vec![AntiClick::new(cfg.sample_rate); 8];
        let chunk = vec![Vec::with_capacity(cfg.block_size); cfg.sends.len()];
        Self { cfg, outputs, mixer, input_ac, chunk }
    }

    pub fn outputs(&self) -> usize {
        self.outputs
    }

    /// Rebuilds the routes. The fades cover changed routes.
    pub fn reconfigure(&mut self, cfg: FinalMixerConfig) {
        self.mixer.set_routes(&routes(&cfg));
        self.cfg = cfg;
    }

    /// Clears the lines, settles the fades and clears the input anti-clicks.
    pub fn reset(&mut self) {
        self.mixer.clear();
        self.mixer.settle();
        self.input_ac.iter_mut().for_each(AntiClick::clear);
    }

    /// One channel per active mic in, `outputs()` channels out: the input
    /// anti-clicks, the write at gain 1, the fades, the read.
    pub fn process(&mut self, sources: &[Vec<f32>], out: &mut [Vec<f32>]) {
        let frames = sources.first().map_or(0, std::vec::Vec::len);
        self.chunk.resize_with(sources.len(), Vec::new);
        for (c, s) in self.chunk.iter_mut().zip(sources) {
            c.clear();
            c.extend_from_slice(s);
        }
        for (a, c) in self.input_ac.iter_mut().zip(self.chunk.iter_mut()) {
            a.process(c);
        }
        self.mixer.write(&self.chunk, 1.0);
        self.mixer.step_fades(frames);
        self.mixer.read(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn pan_law_endpoints_and_constant_power() {
        assert_eq!(pan_law(-1.0, 2.0), (2.0, 0.0));
        assert_eq!(pan_law(1.0, 2.0), (0.0, 2.0));
        let (l, r) = pan_law(0.0, 1.0);
        assert!((l * l + r * r - 1.0).abs() < 1e-6);
    }

    #[test]
    fn delays_are_relative_and_mute_solo_apply() {
        let mic = Bus { gain_db: 0.0, pan: 0.0, channels: 2 };
        let a = MicSend { delay_l: 0.010, delay_r: 0.012, ..Default::default() };
        let b = MicSend { delay_l: 0.020, delay_r: 0.021, solo: true, ..Default::default() };
        let cfg = FinalMixerConfig {
            sample_rate: 48000.0,
            block_size: 256,
            buses: Some(vec![mic]),
            sends: vec![vec![a], vec![b]],
            outputs: 0,
        };
        let r = routes(&cfg);
        // Only the soloed source is routed. Its delays are relative to the
        // global minimum (0.010), which counts muted/unsoloed records too.
        assert!(r.iter().all(|x| x.0 == 1));
        assert!((r[0].2 - 0.010).abs() < 1e-6);
        assert!((r[1].2 - 0.011).abs() < 1e-6);
    }

    #[test]
    fn mixer_delays_a_source_into_two_mic_channels() {
        let mic = Bus { gain_db: -6.0, pan: 0.0, channels: 2 };
        let s0 = MicSend { delay_l: 0.0, delay_r: 0.005, ..Default::default() };
        let cfg = FinalMixerConfig {
            sample_rate: 48000.0,
            block_size: 256,
            buses: Some(vec![mic]),
            sends: vec![vec![s0]],
            outputs: 0,
        };
        let mut fm = FinalMixer::new(cfg);
        assert_eq!(fm.outputs(), 2);
        let src = vec![vec![0.0f32; 256]; 1];
        let mut out = vec![vec![0.0f32; 256]; 2];
        fm.process(&src, &mut out);
        let mut src = vec![vec![0.0f32; 512]; 1];
        src[0][0] = 1.0;
        let mut out = vec![vec![0.0f32; 512]; 2];
        fm.process(&src, &mut out);
        let g = 10f32.powf(-6.0 / 20.0);
        assert!((out[0][0] - g * 0.5f32.sqrt() * 1.0).abs() < 1e-4, "{}", out[0][0]);
        assert!((out[1][240] - g * 0.5f32.sqrt()).abs() < 1e-4, "{:?}", &out[1][235..245]);
        assert!(all_finite(&out));
    }
}
