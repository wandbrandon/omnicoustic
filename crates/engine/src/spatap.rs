//! Spatial taps: the per-voice diffusion towards the mics and the string
//! network's output.
use super::*;
use dsp::signal::ring::Ring;
use dsp::simd::level;
use fearless_simd::{dispatch, f32x4, prelude::*};
use fearless_simd_macros::simd;

/// A voice's planes side by side, one per lane (the fourth lane unused).
pub(crate) type PlaneLanes = [f32; 4];
const _: () = assert!(MAX_PLANES <= 4);

/// One voice's diffusion towards the mics: per mic a lattice that spreads
/// the voice's planes in time, the dry-to-diffused fade at the voice's
/// start, and per mic a delay line carrying the key's distance to the mic
/// (read as [`MicDelays`] reads its rings).
pub(crate) struct VoiceSpatap {
    pub(crate) filters: Option<Arc<Vec<sp::Filter>>>,
    pub(crate) mics: usize,
    /// One lattice per mic, the voice's planes side by side in its lanes:
    /// every plane of a mic goes through the same filter.
    pub(crate) lattices: Vec<sp::Lattice<PlaneLanes>>,
    pub(crate) fade: sp::Fade,
    /// Per mic: the diffused planes (lane p = plane p), delayed to the mic.
    pub(crate) lines: Vec<Ring<PlaneLanes>>,
    /// Per mic: the second source's own route, delayed like the planes and
    /// added to the mics after the soundboard.
    pub(crate) direct_lines: Vec<Ring<f32>>,
    /// Block scratch: the planes as lanes, the fade weights, one mic's
    /// diffused planes and their delayed taps.
    inputs: Vec<PlaneLanes>,
    fades: Vec<f32>,
    diffused: Vec<PlaneLanes>,
    taps: Vec<PlaneLanes>,
    /// The block's largest |x| over the diffused planes and the second
    /// source's own share, before the mics' delays and the soundboard's
    /// gains: what the voice's silence test reads.
    pub(crate) peak: f32,
}

/// The end of the harp path: the harp output buffer (min(mics, 2)
/// channels: the pedal noises, then the harp reverb) through the delay
/// mixer (0.5 s lines, 0.06 s fades) to the mics, channel m mod the
/// buffer's channel count to mic m at the mic's harp delay. This is the mic
/// buffer the soundboard convolver adds into.
pub(crate) struct HarpOutput {
    pub(crate) mixer: effects::delay::McMixer,
    pub(crate) buf: Vec<Vec<f32>>,
    pub(crate) mics: Vec<Vec<f32>>,
}

impl HarpOutput {
    pub(crate) fn new(harp_delays: &[f32], mics: usize, sample_rate: f32) -> Self {
        let inputs = mics.min(2).max(1);
        let mut mixer = effects::delay::McMixer::with_limits(sample_rate, mics, 0.5, 0.06);
        let routes: Vec<_> = (0..mics).map(|m| (m % inputs, m, harp_delays[m], 1.0)).collect();
        mixer.set_routes(&routes);
        // In place from the first sample.
        mixer.settle();
        Self { mixer, buf: vec![Vec::new(); inputs], mics: vec![Vec::new(); mics] }
    }

    /// One block: `pedal` (channel c mod its count) then `reverb` (channel c
    /// mod its count) into the buffer, both at `gain`, through the mixer.
    pub(crate) fn render(&mut self, n: usize, pedal: &[Vec<f32>], reverb: Option<(&[f32], &[f32], usize)>, gain: f32) {
        for (c, b) in self.buf.iter_mut().enumerate() {
            b.clear();
            b.extend(pedal[c % pedal.len()][..n].iter().map(|v| v * gain));
            if let Some((r0, r1, nch)) = reverb {
                let r = if c % nch == 0 { r0 } else { r1 };
                for (o, v) in b.iter_mut().zip(r) {
                    *o += v * gain;
                }
            }
        }
        for m in &mut self.mics {
            m.clear();
            m.resize(n, 0.);
        }
        self.mixer.write(&self.buf, 1.0);
        self.mixer.step_fades(n);
        self.mixer.read(&mut self.mics);
    }
}

/// The harp output path: the mono harp bus through one lattice per mic,
/// then the harp's per-mic delays (the base delays) into every group at its
/// gain. The anti-click after it only acts after a reconfiguration.
pub(crate) struct HarpDiffusion {
    pub(crate) filters: Arc<Vec<sp::Filter>>,
    pub(crate) lattices: Vec<sp::Lattice>,
    /// Per mic: the diffused bus, delayed to the mic.
    pub(crate) lines: Vec<Ring<f32>>,
    /// Per mic: this block's diffused, delayed bus before the group gain,
    /// which also joins the harp's own output: the harp reaches the mics a
    /// second time, dry.
    pub(crate) direct: Vec<Vec<f32>>,
}

impl HarpDiffusion {
    pub(crate) fn new(filters: Arc<Vec<sp::Filter>>, longest_delay: f32) -> Self {
        let lattices = filters
            .iter()
            .map(|f| {
                let mut l = sp::Lattice::with_capacity(f.latency);
                l.reset(f);
                l
            })
            .collect();
        let longest = longest_delay.ceil() as usize + 3;
        Self { lines: Vec::from_fn(filters.len(), |_| Ring::new(longest)), direct: Vec::new(), filters, lattices }
    }

    /// Adds the diffused, delayed bus into `outs[group][mic][..n]` times
    /// `gains[group]`, and keeps it per mic in `direct`.
    pub(crate) fn render(&mut self, bus: &[f32], delay: &[f32], gains: &[f32], outs: &mut [Vec<Vec<f32>>]) {
        self.direct.resize(self.lattices.len(), Vec::new());
        for d in &mut self.direct {
            d.clear();
            d.resize(bus.len(), 0.);
        }
        dispatch!(level(), simd => self.diffuse(simd, bus, delay, gains, outs));
    }

    /// [`Self::render`]'s diffusion, sample by sample.
    #[simd]
    fn diffuse<S: Simd>(&mut self, simd: S, bus: &[f32], delay: &[f32], gains: &[f32], outs: &mut [Vec<Vec<f32>>]) {
        for (j, &x) in bus.iter().enumerate() {
            for (m, (l, line)) in self.lattices.iter_mut().zip(self.lines.iter_mut()).enumerate() {
                line.set(l.tick(simd, &self.filters[m], x));
                let y = line.past(delay[m].ceil() as usize);
                line.advance();
                self.direct[m][j] = y;
                for (g, group) in outs.iter_mut().enumerate() {
                    let k = gains.get(g).copied().unwrap_or(1.0);
                    if k != 0.0 {
                        group[m][j] += k * y;
                    }
                }
            }
        }
    }
}

/// Largest diffusion latency a voice can hold (samples).
pub(crate) const SPATAP_MAX_LATENCY: u32 = 2047;

impl VoiceSpatap {
    pub(crate) fn new(mics: usize, longest_delay: f32, sample_rate: f32, max_block: usize) -> Self {
        let longest = longest_delay.ceil() as usize + 3;
        Self {
            filters: None,
            mics,
            lattices: Vec::from_fn(mics, |_| sp::Lattice::with_capacity(SPATAP_MAX_LATENCY)),
            fade: sp::Fade::new(sample_rate),
            lines: Vec::from_fn(mics, |_| Ring::new(longest)),
            direct_lines: Vec::from_fn(mics, |_| Ring::new(longest)),
            inputs: Vec::with_capacity(max_block),
            fades: Vec::with_capacity(max_block),
            diffused: vec![[0.; 4]; max_block],
            taps: vec![[0.; 4]; max_block],
            peak: 0.0,
        }
    }

    /// At note-on: arms the voice's filters, or leaves it dry.
    pub(crate) fn load(&mut self, filters: Option<&Arc<Vec<sp::Filter>>>, sample_rate: f32) {
        self.filters = None;
        // The second source's routes run with or without filters.
        self.clear_lines();
        let Some(f) = filters else { return };
        if f.len() != self.mics {
            return;
        }
        for (l, filter) in self.lattices.iter_mut().zip(f.iter()) {
            if !l.reset(filter) {
                return;
            }
        }
        self.clear_lines();
        self.fade = sp::Fade::new(sample_rate);
        self.filters = Some(f.clone());
    }

    /// Diffuses `planes` (mono, `len` samples) per mic, delays each mic by
    /// `delay[m]` samples and adds plane p into `outs[group][m][at..]`
    /// times `gains[group]`, with plane p in group `min(p, groups - 1)`.
    /// `second` (one channel per mic, from the first, or one for every mic,
    /// [`second_for_mic`]) is the voice's second source: `share.pan` of it joins plane 0 after the diffusion, the rest
    /// takes its own route into `direct[m][at..]` ([`SecondShare::direct`]).
    #[expect(
        clippy::too_many_arguments,
        reason = "the routine's inputs, passed one by one as the trial's routine takes them"
    )]
    pub(crate) fn render(
        &mut self,
        key: u8,
        planes: &[Vec<f32>],
        plane_groups: &[usize],
        second: &[Vec<f32>],
        share: SecondShare,
        len: usize,
        delay: &[f32],
        gains: &[f32],
        outs: &mut [Vec<Vec<f32>>],
        direct: &mut [Vec<f32>],
        at: usize,
    ) {
        dispatch!(level(), simd => self.render_planes(simd, key, planes, plane_groups, second, share, len, delay, gains, outs, direct, at));
    }

    /// [`Self::render`] at SIMD level `S`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the routine's inputs, passed one by one as the trial's routine takes them"
    )]
    #[simd]
    fn render_planes<S: Simd>(
        &mut self,
        simd: S,
        key: u8,
        planes: &[Vec<f32>],
        plane_groups: &[usize],
        second: &[Vec<f32>],
        share: SecondShare,
        len: usize,
        delay: &[f32],
        gains: &[f32],
        outs: &mut [Vec<Vec<f32>>],
        direct: &mut [Vec<f32>],
        at: usize,
    ) {
        let Some(filters) = self.filters.as_ref() else { return };
        let np = planes.len().min(MAX_PLANES);
        let groups = outs.len();
        let group: [usize; MAX_PLANES] =
            std::array::from_fn(|p| plane_groups.get(p).copied().unwrap_or(p).min(groups - 1));
        let gain: [f32; MAX_PLANES] =
            std::array::from_fn(|p| if p < np { gains.get(group[p]).copied().unwrap_or(1.0) } else { 0.0 });
        let trace = voice_trace::planes_wanted(key);
        self.peak = 0.0;
        // The planes side by side, and the crossfade weight of each sample.
        self.inputs.clear();
        self.inputs.extend((0..len).map(|j| std::array::from_fn(|p| if p < np { planes[p][j] } else { 0.0 })));
        self.fades.clear();
        for _ in 0..len {
            self.fades.push(self.fade.next());
        }
        for m in 0..self.mics {
            let diffused = &mut self.diffused[..len];
            self.lattices[m].run_voice(simd, &filters[m], &self.inputs, diffused);
            let line = &mut self.lines[m];
            let d = delay[m].ceil() as usize;
            let own = second_for_mic(second, m);
            for j in 0..len {
                let (x, f) = (f32x4::load_array(simd, self.inputs[j]), self.fades[j]);
                let y = f32x4::load_array(simd, diffused[j]);
                let mut v = (f32x4::splat(simd, 1. - f) * x + f32x4::splat(simd, f) * y).to_array();
                if let Some(c) = own {
                    v[0] += share.pan * c[j];
                }
                line.set(v);
                diffused[j] = v;
                self.peak = v[..np].iter().fold(self.peak, |m, &x| loudest(m, x));
                self.taps[j] = line.past(d);
                line.advance();
            }
            // Diagnostics: each plane's diffused channel per mic, before its
            // delay (`spatap.<m>` for plane 0, `spatap.<m>.<p>` for plane p).
            if trace {
                for p in 0..np {
                    let t: Vec<f32> = diffused.iter().map(|v| v[p]).collect();
                    voice_trace::plane(
                        &if p == 0 { format!("spatap.{m}") } else { format!("spatap.{m}.{p}") },
                        key,
                        &t,
                    );
                }
            }
            for p in 0..np {
                if gain[p] != 0.0 {
                    for (o, t) in outs[group[p]][m][at..at + len].iter_mut().zip(&self.taps[..len]) {
                        *o += gain[p] * t[p];
                    }
                }
            }
        }
        for m in 0..self.mics {
            let line = &mut self.direct_lines[m];
            let Some(c) = second_for_mic(second, m) else {
                line.advance_by(len);
                continue;
            };
            let d = delay[m].ceil() as usize;
            for j in 0..len {
                let x = share.direct(c[j]);
                self.peak = loudest(self.peak, x);
                line.set(x);
                if let Some(o) = direct.get_mut(m) {
                    o[at + j] += line.past(d);
                }
                line.advance();
            }
        }
    }

    fn clear_lines(&mut self) {
        self.lines.iter_mut().for_each(Ring::clear);
        self.direct_lines.iter_mut().for_each(Ring::clear);
    }
}

impl VoiceSpatap {
    /// The second source without diffusion. It works per mic channel
    /// whether or not the voice diffuses: `pan` of channel m joins plane 0's
    /// channel m, which here goes, delayed like the planes, into
    /// `outs[group][m]` at the group's gain (the undiffused plane itself is
    /// mono and takes the key's bus), and (1 − `pan`) takes its own route
    /// into `direct[m]`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the routine's inputs, passed one by one as the trial's routine takes them"
    )]
    pub(crate) fn render_second(
        &mut self,
        second: &[Vec<f32>],
        share: SecondShare,
        len: usize,
        delay: &[f32],
        group: usize,
        gains: &[f32],
        outs: &mut [Vec<Vec<f32>>],
        direct: &mut [Vec<f32>],
        at: usize,
    ) {
        let g = group.min(outs.len().saturating_sub(1));
        let k = gains.get(g).copied().unwrap_or(1.0);
        for m in 0..self.mics {
            let (line, direct_line) = (&mut self.lines[m], &mut self.direct_lines[m]);
            let Some(c) = second_for_mic(second, m) else {
                line.advance_by(len);
                direct_line.advance_by(len);
                continue;
            };
            let d = delay[m].ceil() as usize;
            for j in 0..len {
                // The second source joins plane 0 (lane 0) of the mic's line.
                line.set([share.pan * c[j], 0., 0., 0.]);
                direct_line.set(share.direct(c[j]));
                if k != 0.0
                    && let Some(o) = outs.get_mut(g).and_then(|o| o.get_mut(m))
                {
                    o[at + j] += k * line.past(d)[0];
                }
                if let Some(o) = direct.get_mut(m) {
                    o[at + j] += direct_line.past(d);
                }
                line.advance();
                direct_line.advance();
            }
        }
    }
}

/// The second source's channel for mic `m`: its own when the second source
/// has one per mic, its only one when it is mono (the noise buffer without
/// players), which the diffusion copies to every mic (0x100465c0c).
fn second_for_mic(second: &[Vec<f32>], m: usize) -> Option<&[f32]> {
    match second {
        [mono] => Some(mono),
        _ => second.get(m).map(Vec::as_slice),
    }
}

/// How a voice's second source splits once diffused (trial 0x1004515a0):
/// `pan` of each mic's channel joins plane 0, and the rest, s = (1 − pan)·x,
/// goes direct with the plane's quadratic term added, s + `square`·s² (the
/// note-on's k1, also squared into the plane at the fold). The square of a
/// Wurlitzer's damper drop makes its sum tones (W2 BritRock Room C3: 5.77
/// and 6.80 kHz after the key-off).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SecondShare {
    pub(crate) pan: f32,
    pub(crate) square: f32,
}

impl SecondShare {
    /// The direct share of `x`.
    #[inline]
    pub(crate) fn direct(self, x: f32) -> f32 {
        let s = (1.0 - self.pan) * x;
        if self.square == 0.0 { s } else { s + s * s * self.square }
    }
}

/// The larger of `peak` and |`x`|, a NaN sample counting as loud.
#[inline]
fn loudest(peak: f32, x: f32) -> f32 {
    let a = x.abs();
    if a.is_nan() { f32::INFINITY } else { peak.max(a) }
}
