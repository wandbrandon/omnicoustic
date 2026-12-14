//! Delay effect on a multichannel write-ahead mixer.
//!
//! Parameters: `[1]` mix, `[2]` invert/swap (> 0.5), `[4]` tone (-1..1),
//! `[5]` delay in ms (clamped to 0..3 s), `[6]` feedback (0..0.999),
//! `[7]` ping-pong (> 0.5). Tempo sync replaces the time with
//! `1000/rate` ms.
//!
//! The mixer has `2*nch` lines, each chunks of four blocks covering 6 s.
//! Lines `0..nch` carry the wet signal and lines `nch..2nch` the feedback.
//! Every block it: merges the route list, writes the input through the
//! routes (at `now + ceil(fs*delay)`), steps the tap fades, reads and
//! clears one block from every line, runs the tone EQ, clamps to +/-8,
//! outputs `wet*lines[0..nch] + dry*input`, and writes `lines[nch..2nch]`
//! back through the same routes. That last write happens after the read
//! position has advanced, so every feedback round adds one block of delay.
//!
//! When the delay time changes, a route keeps the old tap and adds the new
//! one. The old tap fades out and the new one fades in over 30 ms. The
//! shorter tap first waits `max_delay - its_delay` seconds, so both fades
//! happen at the same point in the signal.

use crate::eq::{BandKind, BandSpec, EqSpec, ParametricEq};
use crate::tempo::NoteValue;
use crate::{AudioEffect, EffectKind, EffectSetup, ProcessContext, param};
use dsp::math::clamp_nan_low;
use dsp::math::db_to_gain;
use dsp::signal::ramp::Exp;
use dsp::signal::ramped::{mix_in, mul};
use library::{Boundary, Curve};

/// One tap of a route: delay in seconds, the gain's current
/// value and target, the wait before it moves, and the scale.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tap {
    delay: f32,
    cur: f32,
    target: f32,
    wait: f32,
    scale: f32,
}

impl Tap {
    /// At rest at a gain of 0.
    fn silent(&self) -> bool {
        self.cur == 0.0 && self.cur == self.target
    }
}

/// A route's taps, inline so route merges on the audio thread don't
/// allocate.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Taps {
    Silent,
    One(Tap),
    /// `[out, incoming]`: the first fades out while the second fades in;
    /// a tap offered meanwhile waits for the end.
    Crossfade {
        taps: [Tap; 2],
        queued: Option<Tap>,
    },
}

impl Taps {
    fn as_slice(&self) -> &[Tap] {
        match self {
            Self::Silent => &[],
            Self::One(t) => std::slice::from_ref(t),
            Self::Crossfade { taps, .. } => taps,
        }
    }

    fn as_mut_slice(&mut self) -> &mut [Tap] {
        match self {
            Self::Silent => &mut [],
            Self::One(t) => std::slice::from_mut(t),
            Self::Crossfade { taps, .. } => taps,
        }
    }
}

/// One route: input and output line and its taps.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Route {
    input: usize,
    output: usize,
    taps: Taps,
}

impl Route {
    /// A crossfade still running queues `offer` (in place of a queued
    /// one). Otherwise a finished crossfade keeps its incoming tap, a
    /// silent tap is dropped, and `offer` is taken up: as the only tap
    /// (fading in) or, when it differs from the current one, as the
    /// incoming tap of a crossfade, each waiting so both fades meet the
    /// same point of the signal.
    fn update(&mut self, offer: Option<Tap>) {
        let current = match self.taps {
            Taps::Crossfade { taps: [out, incoming], .. }
                if out.cur != out.target || incoming.cur != incoming.target =>
            {
                self.taps = Taps::Crossfade { taps: [out, incoming], queued: offer };
                return;
            }
            Taps::Crossfade { taps: [out, incoming], .. } => {
                assert!(out.cur == 0.0, "mcmixer: crossfade ended above 0");
                Some(incoming)
            }
            Taps::One(t) => Some(t),
            Taps::Silent => None,
        };
        self.taps = match (current.filter(|t| !t.silent()), offer) {
            (None, None) => Taps::Silent,
            (None, Some(p)) => Taps::One(Tap { cur: 0.0, ..p }),
            (Some(t), None) => Taps::One(t),
            (Some(t), Some(p)) if p.delay == t.delay && p.scale == t.scale && p.target == t.target => Taps::One(t),
            (Some(t), Some(p)) => {
                assert!(p.target == 1.0, "mcmixer: pending tap target");
                let m = if t.delay <= p.delay { p.delay } else { t.delay };
                let (w0, w1) = (m - t.delay, m - p.delay);
                let out = Tap { target: 0.0, wait: if 1.0e-6 <= w0 { w0 } else { 0.0 }, ..t };
                let incoming = Tap { cur: 0.0, wait: if 1.0e-6 <= w1 { w1 } else { 0.0 }, ..p };
                Taps::Crossfade { taps: [out, incoming], queued: None }
            }
        };
    }

    /// Whether the route still moves: a crossfade, or a tap short of its
    /// target.
    fn fading(&self) -> bool {
        match &self.taps {
            Taps::Silent => false,
            Taps::One(t) => t.target != t.cur,
            Taps::Crossfade { .. } => true,
        }
    }
}

/// The write-ahead multichannel delay.
#[derive(Clone, Debug)]
pub struct McMixer {
    fs: f32,
    block: usize,
    lines: Vec<Vec<f32>>,
    pos: usize,
    fade_seconds: f32,
    routes: Vec<Route>,
    /// The route merge's work lists, kept so a merge allocates nothing
    /// once they have grown to the route count.
    spare: Vec<Route>,
    used: Vec<bool>,
    map: Vec<Option<usize>>,
}

impl McMixer {
    /// A stand-alone mixer with `{lines, fs, 6.0, 0.03}`; see [`McMixer::reconfigure`].
    pub fn new(fs: f32, lines: usize) -> Self {
        Self::with_limits(fs, lines, 6.0, 0.03)
    }

    /// A stand-alone mixer `{lines, fs, max_delay_s, fade_s}` with no block
    /// size (the final mixer uses a 0.55 s line and 0.1 s fades).
    pub fn with_limits(fs: f32, lines: usize, max_delay_s: f32, fade_s: f32) -> Self {
        let len = (fs * max_delay_s).ceil() as usize;
        let room = 4 * lines.max(16);
        Self {
            fs,
            block: 0,
            lines: vec![vec![0.0; len.max(1)]; lines],
            pos: 0,
            fade_seconds: fade_s,
            routes: Vec::with_capacity(room),
            spare: Vec::with_capacity(room),
            used: Vec::with_capacity(room),
            map: Vec::with_capacity(room),
        }
    }

    /// Every route jumps to its newest tap at its target (used when the
    /// final mixer is reset), then is updated.
    pub fn settle(&mut self) {
        for r in &mut self.routes {
            let newest = match r.taps {
                Taps::Silent => None,
                Taps::One(t)
                | Taps::Crossfade { taps: [_, t], queued: None }
                | Taps::Crossfade { queued: Some(t), .. } => Some(t),
            };
            if let Some(t) = newest {
                r.taps = Taps::One(Tap { cur: t.target, ..t });
            }
            r.update(None);
        }
    }

    /// Silences every line and returns the read position to 0.
    pub fn clear(&mut self) {
        for l in &mut self.lines {
            l.fill(0.0);
        }
        self.pos = 0;
    }

    /// Reshapes to `{block, lines, fs, max_delay_s, fade_s}`: a line keeps
    /// its content and read position when the block size and length match,
    /// else it starts silent. The routes stay. A line is chunks of four
    /// blocks, enough for the longest delay plus five blocks.
    pub fn reconfigure(&mut self, fs: f32, lines: usize, block: usize, max_delay_s: f32, fade_s: f32) {
        let max = (max_delay_s * fs) as i32 as usize;
        let chunk = 4 * block;
        let len = if chunk == 0 { 0 } else { (max + 5 * block - 1) / chunk * chunk };
        let keep = self.block == block && self.lines.first().is_some_and(|l| l.len() == len);
        let old = std::mem::take(&mut self.lines);
        self.lines =
            (0..lines).map(|k| if keep && k < old.len() { old[k].clone() } else { vec![0.0; len.max(1)] }).collect();
        if !keep {
            self.pos = 0;
        }
        self.fs = fs;
        self.block = block;
        self.fade_seconds = fade_s;
    }

    /// The route list `(in, out, delay_s, gain)` (delays in [0, 100) s),
    /// merged into the running state: each spec tap starts silent; a running
    /// route with a spec for its input and output is updated with the
    /// spec's tap on offer, one without fades all its taps out and is
    /// updated. Routes the old list held silent are dropped.
    ///
    /// # Panics
    ///
    /// When a route's delay is negative, not finite, or 100 s or more.
    pub fn set_routes(&mut self, spec: &[(usize, usize, f32, f32)]) {
        let mut next = std::mem::take(&mut self.spare);
        next.clear();
        next.extend(spec.iter().map(|&(i, o, d, g)| {
            assert!((0.0..100.0).contains(&d), "mcmixer: route delay");
            Route { input: i, output: o, taps: Taps::One(Tap { delay: d, cur: 0.0, target: 1.0, wait: 0.0, scale: g }) }
        }));
        let used = &mut self.used;
        used.clear();
        used.resize(next.len(), false);
        let old = std::mem::take(&mut self.routes);
        let map = &mut self.map;
        map.clear();
        map.extend(old.iter().map(|r| {
            if matches!(r.taps, Taps::Silent) {
                return None;
            }
            let k = (0..next.len()).find(|&k| !used[k] && next[k].input == r.input && next[k].output == r.output)?;
            used[k] = true;
            Some(k)
        }));
        for (r, m) in old.iter().zip(map.iter()) {
            if matches!(r.taps, Taps::Silent) {
                continue;
            }
            match *m {
                None => {
                    let mut n = *r;
                    for t in n.taps.as_mut_slice().iter_mut() {
                        t.target = 0.0;
                    }
                    n.update(None);
                    next.push(n);
                }
                Some(k) => {
                    let n = &mut next[k];
                    let offer = n.taps.as_slice().first().copied();
                    n.taps = r.taps;
                    n.update(offer);
                }
            }
        }
        self.routes = next;
        self.spare = old;
    }

    /// Adds `src` through every route, ahead of the read point.
    pub fn write(&mut self, src: &[Vec<f32>], gain: f32) {
        let n = src.first().map_or(0, std::vec::Vec::len);
        if n == 0 {
            return;
        }
        let len = self.lines[0].len();
        // A configured mixer steps per sample by the block's duration and
        // fade speed over the frames; the stand-alone ones by 1/fs.
        let (inv, step) = if self.block == 0 {
            (1.0 / self.fs, (n as f32 / (self.fade_seconds * self.fs)) / n as f32)
        } else {
            let b = self.block as f32;
            ((b / self.fs) / n as f32, (b / (self.fade_seconds * self.fs)) / n as f32)
        };
        for r in &self.routes {
            let Some(x) = src.get(r.input) else { continue };
            for t in r.taps.as_slice() {
                let d = (self.fs * t.delay).ceil() as usize;
                let line = &mut self.lines[r.output];
                if matches!(r.taps, Taps::One(_)) && t.cur == t.target {
                    // gain·(cur·scale), accumulated fused.
                    let g = gain * (t.cur * t.scale);
                    if g != 0.0 {
                        for (s, v) in x.iter().enumerate() {
                            let at = (self.pos + d + s) % len;
                            line[at] = v.mul_add(g, line[at]);
                        }
                    }
                } else {
                    let mut cur = t.cur;
                    let mut st = if t.target < t.cur { -step } else { step };
                    if t.target == t.cur {
                        st = 0.0;
                    }
                    let mut wait = t.wait;
                    for (s, v) in x.iter().enumerate() {
                        if !(wait < inv) {
                            wait -= inv;
                        } else {
                            wait = 0.0;
                            let nx = cur + st;
                            let below = cur < t.target;
                            cur = nx;
                            if below != (nx < t.target) {
                                st = 0.0;
                                cur = t.target;
                            }
                        }
                        // (gain·scale)·(cur·x), then added.
                        line[(self.pos + d + s) % len] += (gain * t.scale) * (cur * v);
                    }
                }
            }
        }
    }

    /// While any route moves, each tap past its wait steps
    /// towards its target by `block/(fade·fs)` (the part of the block
    /// after the wait), then each route is updated with its queued tap on
    /// offer.
    pub fn step_fades(&mut self, block: usize) {
        if !self.routes.iter().any(Route::fading) {
            return;
        }
        let dur = block as f32 / self.fs;
        let speed = block as f32 / (self.fade_seconds * self.fs);
        for r in &mut self.routes {
            for t in r.taps.as_mut_slice() {
                if t.wait < dur {
                    let s = if 0.0 < t.wait { ((dur - t.wait) / dur) * speed } else { speed };
                    let down = if t.target <= t.cur - s { t.cur - s } else { t.target };
                    let up = if s + t.cur <= t.target { s + t.cur } else { t.target };
                    t.cur = if t.cur < t.target { up } else { down };
                    t.wait = 0.0;
                } else {
                    t.wait -= dur;
                }
            }
            let queued = match r.taps {
                Taps::Crossfade { queued, .. } => queued,
                _ => None,
            };
            r.update(queued);
        }
    }

    /// Reads and clears one block from every line.
    pub fn read(&mut self, out: &mut [Vec<f32>]) {
        let len = self.lines[0].len();
        let n = out.first().map_or(0, std::vec::Vec::len);
        for (l, o) in self.lines.iter_mut().zip(out.iter_mut()) {
            for (s, v) in o.iter_mut().enumerate() {
                let p = (self.pos + s) % len;
                *v = l[p];
                l[p] = 0.0;
            }
        }
        self.pos = (self.pos + n) % len;
    }
}

#[derive(Debug)]
pub struct DelayEffect {
    fs: f32,
    nch: usize,
    mix: f32,
    feedback: f32,
    delay_ms: f32,
    invert: bool,
    ping_pong: bool,
    tempo_sync: Option<NoteValue>,
    /// The tone EQ.
    eq: ParametricEq,
    mixer: McMixer,
    dry: Exp,
    wet: Exp,
    /// Per-block work: the route spec and the dry, line and feedback
    /// signals, kept so a block allocates nothing.
    spec: Vec<(usize, usize, f32, f32)>,
    dry_buf: Vec<Vec<f32>>,
    lines: Vec<Vec<f32>>,
    fb: Vec<Vec<f32>>,
}

impl DelayEffect {
    /// Installed with nothing before it: dry and wet jump.
    pub fn new(setup: &EffectSetup, p: &[f32]) -> Self {
        let mut d = Self {
            fs: setup.sample_rate,
            nch: setup.channels,
            mix: 0.0,
            feedback: 0.0,
            delay_ms: 0.0,
            invert: false,
            ping_pong: false,
            tempo_sync: None,
            eq: Self::tone_eq(setup, p),
            mixer: McMixer::new(1.0, 0),
            dry: Exp::new(0.0),
            wet: Exp::new(0.0),
            spec: Vec::new(),
            dry_buf: Vec::new(),
            lines: Vec::new(),
            fb: Vec::new(),
        };
        d.install(setup, p, 0.0);
        d
    }

    /// A fresh tone EQ for the slot's parameters, on the line channels.
    fn tone_eq(setup: &EffectSetup, p: &[f32]) -> ParametricEq {
        let fs = setup.sample_rate;
        let tone = clamp_nan_low(param(p, 4), -1.0, 1.0);
        let mut eq = ParametricEq::with_form(fs, 0, crate::eq::Form::Blocks);
        eq.configure(fs, setup.channels * 2, &Self::tone_spec(tone), crate::eq::Ramp::Jump);
        eq
    }

    /// The slot's parameters taken, the mixer reshaped, and dry and wet
    /// toward theirs over `n` samples.
    fn install(&mut self, setup: &EffectSetup, p: &[f32], n: f32) {
        self.mix = clamp_nan_low(param(p, 1), 0.0, 1.0);
        self.delay_ms = param(p, 5);
        self.feedback = clamp_nan_low(param(p, 6), 0.0, 0.999_f32);
        self.invert = 0.5 < param(p, 2);
        self.ping_pong = 0.5 < param(p, 7);
        self.tempo_sync = setup.tempo_sync;
        let fs = setup.sample_rate;
        self.mixer.reconfigure(fs, setup.channels * 2, setup.block_size, 6.0, 0.03_f32);
        self.fs = fs;
        self.nch = setup.channels;
        let dry = if 0.5 <= self.mix { (1.0 - self.mix) + (1.0 - self.mix) } else { 1.0 };
        let wet = if 0.5 <= self.mix { 1.0 } else { self.mix + self.mix };
        self.dry.set(dry, n);
        self.wet.set(wet, n);
    }

    /// The tone EQ: a low shelf (Q 0.6) whose frequency runs from 2000 Hz
    /// at tone −1 to 800 Hz at +1, with gain
    /// `-tone * (tone < 0 ? 30 : 40)` dB; for tone < 0 the master gain is
    /// `10^(-gain/20)`, which keeps the highs level.
    pub fn tone_spec(tone: f32) -> EqSpec {
        let tone = tone.clamp(-1.0, 1.0);
        // Linear map with knots (-1, 2000) and (1, 800).
        let freq = Curve { knots: vec![-1.0, 1.0], values: vec![2000.0, 800.0] }.at_divided(tone, Boundary::Clamp);
        let k = if tone < 0.0 { 30.0 } else { 40.0 };
        let gain = k * -tone;
        let master = if 0.0 <= tone {
            1.0
        } else {
            let g = -gain;
            db_to_gain(g)
        };
        EqSpec {
            master_gain: master,
            bands: vec![BandSpec::new(BandKind::LowShelf, freq, gain, 0.6_f32)],
            zero_gain_without_gain_control: false,
        }
    }

    /// The routes for a delay of `ms` milliseconds.
    fn routes(&self, ms: f32, r: &mut Vec<(usize, usize, f32, f32)>) {
        let t = (ms * 0.001).clamp(0.0, 3.0);
        let n = self.nch;
        r.clear();
        if !self.ping_pong {
            for i in 0..n {
                let g = if self.invert && (i & 1) != 0 { -1.0 } else { 1.0 };
                r.push((i, i, t, g));
                r.push((i, i + n, t, self.feedback));
            }
        } else {
            let mut i = 0;
            while i + 1 < n {
                let first = if self.invert { i + 1 } else { i };
                let second = if self.invert { i } else { i + 1 };
                r.push((first, first, t, 1.0));
                r.push((first, second, t + t, 1.0));
                r.push((first, first + n, t + t, self.feedback));
                i += 2;
            }
            if n & 1 != 0 {
                r.push((n - 1, n - 1, t, 1.0));
                r.push((n - 1, 2 * n - 1, t, self.feedback));
            }
        }
    }
}

impl AudioEffect for DelayEffect {
    fn kind(&self) -> EffectKind {
        EffectKind::Delay
    }

    /// The mixer is reshaped, dry and wet ramp over fs/100 samples and the
    /// EQ takes over the old one's state with smoothing.
    fn prepare(&mut self, setup: &EffectSetup, p: &[f32]) {
        let mut eq = Self::tone_eq(setup, p);
        eq.transfer_from(&mut self.eq, crate::eq::Ramp::Smooth);
        self.eq = eq;
        self.install(setup, p, setup.sample_rate * 0.01);
    }

    fn process(&mut self, buf: &mut [Vec<f32>], ctx: &ProcessContext) {
        let nch = self.nch;
        if buf.len() != nch || nch == 0 {
            return;
        }
        let frames = buf[0].len();
        // The work buffers grow to the largest block once, then are reused.
        fn fit(v: &mut Vec<Vec<f32>>, channels: usize, frames: usize) {
            v.resize_with(channels, Vec::new);
            for c in v.iter_mut() {
                c.clear();
                c.resize(frames, 0.0);
            }
        }
        fit(&mut self.dry_buf, nch, frames);
        for (d, b) in self.dry_buf.iter_mut().zip(buf.iter()) {
            d.copy_from_slice(b);
        }
        let ms = if let Some(v) = self.tempo_sync {
            let r = v.rate(ctx.tempo_bpm as f32);
            if 0.0 < r { 1000.0 / r } else { self.delay_ms }
        } else {
            self.delay_ms
        };
        let mut spec = std::mem::take(&mut self.spec);
        self.routes(ms, &mut spec);
        self.mixer.set_routes(&spec);
        self.spec = spec;
        self.mixer.write(&self.dry_buf, 1.0);
        self.mixer.step_fades(frames);
        fit(&mut self.lines, 2 * nch, frames);
        self.mixer.read(&mut self.lines);
        self.eq.process(&mut self.lines);
        for l in &mut self.lines {
            for v in l.iter_mut() {
                *v = v.clamp(-8.0, 8.0);
            }
        }
        fit(&mut self.fb, nch, frames);
        for (f, l) in self.fb.iter_mut().zip(&self.lines[nch..]) {
            f.copy_from_slice(l);
        }
        for (o, l) in buf.iter_mut().zip(&self.lines[..nch]) {
            o.copy_from_slice(l);
        }
        mul(buf, &mut self.wet);
        mix_in(buf, &self.dry_buf, &mut self.dry);
        self.mixer.write(&self.fb, 1.0);
    }

    fn reset(&mut self) {
        self.mixer.clear();
        self.eq.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    fn run(d: &mut DelayEffect, b: &mut [Vec<f32>], block: usize) {
        let n = b[0].len();
        for s in (0..n).step_by(block) {
            let e = (s + block).min(n);
            let mut blk: Vec<Vec<f32>> = b.iter().map(|c| c[s..e].to_vec()).collect();
            d.process(&mut blk, &ProcessContext::default());
            for (c, o) in b.iter_mut().zip(blk) {
                c[s..e].copy_from_slice(&o);
            }
        }
    }

    /// Runs silence past the routes' 30 ms fade-in.
    fn settle(d: &mut DelayEffect, channels: usize) {
        let mut z = vec![vec![0.0f32; 2048]; channels];
        run(d, &mut z, 128);
    }

    #[test]
    fn new_routes_fade_in() {
        let mut d = DelayEffect::new(&EffectSetup::new(48000.0, 1), &[0.0, 0.5, 0.0, 0.0, 0.0, 10.0, 0.0, 0.0]);
        let mut b = impulse(1, 4096);
        run(&mut d, &mut b, 128);
        // Written in the fade's first sample: one step of the setup block
        // (512) over 0.03·fs, spread over the 128 frames of the call.
        assert!((b[0][481] - 512.0 / 1440.0 / 128.0).abs() < 1e-6, "{}", b[0][481]);
    }

    #[test]
    fn single_echo_at_delay_time() {
        // Neutral tone: tone -1 -> 30 dB shelf; use tone 0 (no gain).
        let mut d = DelayEffect::new(&EffectSetup::new(48000.0, 2), &[0.0, 0.5, 0.0, 0.0, 0.0, 10.0, 0.0, 0.0]);
        settle(&mut d, 2);
        let mut b = impulse(2, 4096);
        run(&mut d, &mut b, 128);
        assert!((b[0][0] - 1.0).abs() < 1e-6);
        // ceil(48000 * (10 * 0.001f32)) = 481: the f32 product is 480.00002.
        let t = (48000.0 * (10.0f32 * 0.001)).ceil() as usize;
        assert_eq!(t, 481);
        assert!((b[0][t] - 1.0).abs() < 1e-3, "{}", b[0][t]);
        assert!(b[0][1..t].iter().all(|v| v.abs() < 1e-6));
        assert!(b[0][t + 1..].iter().all(|v| v.abs() < 1e-3));
    }

    #[test]
    fn feedback_rounds_add_one_block() {
        let mut d = DelayEffect::new(&EffectSetup::new(48000.0, 1), &[0.0, 0.5, 0.0, 0.0, 0.0, 10.0, 0.5, 0.0]);
        settle(&mut d, 1);
        let mut b = impulse(1, 8192);
        run(&mut d, &mut b, 128);
        assert!((b[0][481] - 1.0).abs() < 1e-3);
        // The second echo lands at 2*481 + 128.
        assert!(
            (b[0][481 * 2 + 128] - 0.5).abs() < 1e-3,
            "{:?}",
            b[0][900..1200].iter().enumerate().filter(|(_, v)| v.abs() > 0.01).collect::<Vec<_>>()
        );
        assert!(all_finite(&b));
    }

    #[test]
    fn time_change_crossfades_without_jumps() {
        let s = EffectSetup::new(48000.0, 2);
        let mut d = DelayEffect::new(&s, &[0.0, 1.0, 0.0, 0.0, 0.0, 50.0, 0.7, 1.0]);
        let mut b = sine(2, 24000, 220.0, 48000.0, 0.3);
        run(&mut d, &mut b, 256);
        d.prepare(&s, &[0.0, 1.0, 0.0, 0.0, 0.0, 120.0, 0.7, 1.0]);
        let mut c = sine(2, 24000, 220.0, 48000.0, 0.3);
        run(&mut d, &mut c, 256);
        assert!(all_finite(&c));
        assert!(peak(&c) <= 8.0 * 2.0);
    }

    #[test]
    fn tone_spec_shapes() {
        let s = DelayEffect::tone_spec(-1.0);
        assert_eq!(s.bands[0].freq_hz, 2000.0);
        assert_eq!(s.bands[0].gain_db, 30.0);
        assert!((s.master_gain - 10f32.powf(-1.5)).abs() < 1e-4);
        let s = DelayEffect::tone_spec(1.0);
        assert_eq!(s.bands[0].freq_hz, 800.0);
        assert_eq!(s.bands[0].gain_db, -40.0);
    }
}
