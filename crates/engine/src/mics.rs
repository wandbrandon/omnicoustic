//! Microphone delay lines: each voice and source reaches each mic at its own
//! delay and gain.
use super::*;
use crate::Error;
use dsp::signal::ring::Ring;

/// Runs the per-key mic delays: voices accumulate into one bus per key
/// (plus one for the soundboard), each kept in a ring buffer, and every
/// mic reads every bus at its own delay, rounded up to whole samples as
/// the mixer writes its taps.
pub(crate) struct MicDelays {
    /// `delay[source][mic]` in samples; source 128 is the soundboard.
    pub(crate) delay: Arc<[Vec<f32>]>,
    /// Per source, `LANES` rings and buses: lane 0 feeds every string
    /// group (noises, the soundboard output), lane 1 + p a voice's plane p,
    /// which feeds group p only.
    pub(crate) ring: Vec<Ring<f32>>,
    /// Samples since each lane last had input, `None` before any.
    pub(crate) quiet: Vec<Option<usize>>,
    pub(crate) bus: Vec<Vec<f32>>,
    pub(crate) used: Vec<bool>,
}

pub(crate) const SOURCES: usize = 129;

pub(crate) const LANES: usize = 1 + MAX_PLANES;

impl MicDelays {
    pub(crate) fn new(config: &MicDelayConfig, mics: usize, sample_rate: f32, max_block: usize) -> Result<Self, Error> {
        if config.per_key.len() < 128 || config.harp.len() < mics || config.per_key.iter().any(|d| d.len() < mics) {
            return Err(Error::MicDelayCoverage);
        }
        let delay: Vec<Vec<f32>> = config
            .per_key
            .iter()
            .take(128)
            .chain(std::iter::once(&config.harp))
            .map(|d| d[..mics].iter().map(|s| (s * sample_rate).max(0.0)).collect())
            .collect();
        let longest = delay.iter().flatten().fold(0f32, |a, &b| a.max(b));
        if !longest.is_finite() {
            return Err(Error::MicDelaysNotFinite);
        }
        let reach = longest.ceil() as usize + max_block + 3;
        Ok(Self {
            delay: delay.into(),
            ring: (0..SOURCES * LANES).map(|_| Ring::new(reach)).collect(),
            quiet: vec![None; SOURCES * LANES],
            bus: vec![vec![0.; max_block]; SOURCES * LANES],
            used: vec![false; SOURCES * LANES],
        })
    }

    /// The bus of `source`'s `lane` (0: every group; 1 + p: plane p),
    /// marked as used this block.
    pub(crate) fn bus(&mut self, source: usize, lane: usize) -> &mut Vec<f32> {
        let i = source * LANES + lane;
        self.used[i] = true;
        &mut self.bus[i]
    }

    /// Delays this block's buses into `outs[group][mic]` (overwriting),
    /// scaled by `gain` and, with `gains`, by `gains[source][group]`;
    /// without them there is one group at unit gain, which every lane feeds.
    pub(crate) fn process(&mut self, n: usize, gain: f32, outs: &mut [Vec<Vec<f32>>], gains: Option<&[Vec<f32>]>) {
        let groups = outs.len();
        for c in outs.iter_mut().flatten() {
            c.clear();
            c.resize(n, 0.);
        }
        for s in 0..SOURCES {
            for lane in 0..LANES {
                let i = s * LANES + lane;
                let ring = &mut self.ring[i];
                // A ring silent for its whole length holds only zeros.
                let silent = self.quiet[i].is_none_or(|q| q > ring.longest());
                if self.used[i] {
                    for &x in &self.bus[i][..n] {
                        ring.set(x);
                        ring.advance();
                    }
                    self.quiet[i] = Some(0);
                    self.bus[i][..n].fill(0.);
                    self.used[i] = false;
                } else if silent {
                    ring.advance_by(n);
                    continue;
                } else {
                    for _ in 0..n {
                        ring.set(0.);
                        ring.advance();
                    }
                }
                for (g, group) in outs.iter_mut().enumerate() {
                    if lane > 0 && groups > 1 && g != (lane - 1).min(groups - 1) {
                        continue;
                    }
                    let k = gain * gains.map_or(1.0, |t| t[s].get(g).copied().unwrap_or(0.0));
                    if k == 0.0 {
                        continue;
                    }
                    for (m, out) in group.iter_mut().enumerate() {
                        let d = self.delay[s][m].ceil() as usize;
                        let ring = &self.ring[i];
                        // Sample j of this block lies n − j samples back.
                        for (j, o) in out.iter_mut().enumerate() {
                            *o += k * ring.past(n - j + d);
                        }
                    }
                }
                self.quiet[i] = self.quiet[i].map(|q| q.saturating_add(n));
            }
        }
    }
}

/// Adds the harp output (its delay mixer's output, then the direct share
/// at the master gain) to the mic channels.
pub(crate) fn add_harp_output(
    mics: &mut [Vec<f32>],
    output: Option<&HarpOutput>,
    diffusion: Option<&HarpDiffusion>,
    gain: f32,
) {
    if let Some(hp) = output {
        for (c, d) in mics.iter_mut().zip(&hp.mics) {
            for (o, v) in c.iter_mut().zip(d) {
                *o += v;
            }
        }
    }
    if let Some(h) = diffusion {
        for (c, d) in mics.iter_mut().zip(&h.direct) {
            for (o, v) in c.iter_mut().zip(d) {
                *o += v * gain;
            }
        }
    }
}

/// Adds the second-source route to the mic channels after the soundboard,
/// at the master gain.
pub(crate) fn add_direct(mics: &mut [Vec<f32>], direct: &[Vec<f32>], gain: f32, n: usize) {
    for (m, d) in mics.iter_mut().zip(direct) {
        for (o, v) in m.iter_mut().zip(&d[..n]) {
            *o += gain * v;
        }
    }
}

#[cfg(test)]
mod mic_delay_tests {
    use super::*;

    #[test]
    fn key_bus_reaches_each_mic_at_its_delay() {
        let mut per_key = vec![vec![0.0f32, 0.0]; 128];
        // Delays exact in binary at 1024 Hz: 3 and 10.5 samples.
        per_key[60] = vec![3.0 / 1024.0, 10.5 / 1024.0];
        let config = MicDelayConfig { per_key: Arc::new(per_key), harp: vec![0.0, 0.0] };
        let mut d = MicDelays::new(&config, 2, 1024.0, 8).unwrap();
        let mut mics = vec![vec![Vec::new(), Vec::new()]];
        let mut got = [Vec::new(), Vec::new()];
        for block in 0..4 {
            if block == 0 {
                d.bus(60, 0)[0] = 1.0;
            }
            d.process(8, 1.0, &mut mics, None);
            for m in 0..2 {
                got[m].extend_from_slice(&mics[0][m]);
            }
        }
        assert_eq!(got[0][3], 1.0);
        assert!(got[0].iter().enumerate().all(|(i, v)| i == 3 || *v == 0.0));
        // 10.5 samples round up to 11.
        assert_eq!(got[1][11], 1.0);
        assert!(got[1].iter().enumerate().all(|(i, v)| i == 11 || *v == 0.0));
    }

    /// A voice's plane p reaches string group p only; the broadcast lane
    /// reaches every group.
    #[test]
    fn planes_feed_their_own_group() {
        let per_key = vec![vec![0.0]; 128];
        let config = MicDelayConfig { per_key: Arc::new(per_key), harp: vec![0.0] };
        let mut d = MicDelays::new(&config, 1, 1000.0, 8).unwrap();
        let gains = vec![vec![1.0, 1.0, 1.0]; SOURCES];
        let mut outs = vec![vec![Vec::new()], vec![Vec::new()], vec![Vec::new()]];
        d.bus(60, 2)[0] = 1.0;
        d.bus(61, 0)[0] = 0.25;
        d.process(8, 1.0, &mut outs, Some(&gains));
        assert_eq!([outs[0][0][0], outs[1][0][0], outs[2][0][0]], [0.25, 1.25, 0.25]);
        // One group (no soundboard): every lane sums into it.
        let mut one = vec![vec![Vec::new()]];
        d.bus(60, 1)[0] = 1.0;
        d.bus(60, 3)[0] = 0.5;
        d.process(8, 1.0, &mut one, None);
        assert_eq!(one[0][0][0], 1.5);
    }

    /// With per-group gains each group gets the source scaled by its gain.
    #[test]
    fn sources_feed_each_group_at_their_gain() {
        let per_key = vec![vec![0.0]; 128];
        let config = MicDelayConfig { per_key: Arc::new(per_key), harp: vec![0.0] };
        let mut d = MicDelays::new(&config, 1, 1000.0, 8).unwrap();
        let mut gains = vec![vec![0.0, 0.0]; SOURCES];
        gains[60] = vec![0.5, 0.25];
        let mut outs = vec![vec![Vec::new()], vec![Vec::new()]];
        d.bus(60, 0)[0] = 1.0;
        d.process(8, 2.0, &mut outs, Some(&gains));
        assert_eq!(outs[0][0][0], 1.0);
        assert_eq!(outs[1][0][0], 0.5);
    }
}
