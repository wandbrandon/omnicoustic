//! Gain ramps and fades applied to a voice: restrike ramps, replay and
//! second-source fades, plane transfers and the voice fade-out.
use super::*;
use dsp::math::db_to_gain;

/// The re-strike ramp of an older voice. A strike arms it on every older
/// voice of the key it does not outplay (see
/// `lc::restrike_damping_per_sample`); the voice process then runs it on
/// each generator plane in turn, every plane from the gain the block
/// started at, through [`lane_gain`]'s four lanes (g, g·s, g·s², g·s³,
/// times s⁴ every four samples), and counts each plane's frames: with three
/// planes the ramp ends after a third of its samples, a third of its dB
/// down. Once it has run, the gain it reached scales the planes. The
/// second source is not touched.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum RestrikeRamp {
    Idle,
    /// Falling from `gain` by `step` a sample; `count` of its `samples`
    /// have run (summed over the planes).
    Running {
        gain: f32,
        step: f32,
        count: u32,
        samples: u32,
    },
    /// Run out: the planes stay at `gain`.
    Held {
        gain: f32,
    },
}

impl RestrikeRamp {
    /// Arms a ramp of `db` (× the strength) over `samples`, unless one is
    /// running; a held ramp falls on from its gain.
    pub(crate) fn arm(&mut self, db: f32, samples: u32, strength: f32) {
        let gain = match *self {
            RestrikeRamp::Running { .. } => return,
            RestrikeRamp::Idle => 1.0,
            RestrikeRamp::Held { gain } => gain,
        };
        *self = RestrikeRamp::Running {
            gain,
            step: lc::restrike_damping_per_sample(db, samples, strength),
            count: 0,
            samples,
        };
    }

    /// Runs samples `grid..grid + len` of the voice's 64-sample block.
    pub(crate) fn run(&mut self, planes: &mut [Vec<f32>], len: usize, grid: usize) {
        match self {
            RestrikeRamp::Idle => {}
            RestrikeRamp::Held { gain } => {
                for plane in planes.iter_mut() {
                    for x in &mut plane[..len] {
                        *x *= *gain;
                    }
                }
            }
            RestrikeRamp::Running { gain, step, count, samples } => {
                let after = lane_gain(planes, len, grid, *gain, *step);
                if (grid + len).is_multiple_of(nfx::BLOCK) {
                    *gain = after;
                    *count += (nfx::BLOCK * planes.len()) as u32;
                    if *samples < *count {
                        *self = RestrikeRamp::Held { gain: after };
                    }
                }
            }
        }
    }
}

/// Applies a gain ramp to samples `grid..grid + len` of a 64-sample block,
/// every plane from `gain`: four lanes (g, g·s, g·s², g·s³), each times s⁴
/// every four samples; a gain under 1e-10 is 0, a step under 1e-5 is 0.
/// Returns the gain the next block starts from.
pub(crate) fn lane_gain(planes: &mut [Vec<f32>], len: usize, grid: usize, gain: f32, step: f32) -> f32 {
    let g = if gain < 1e-10 { 0.0 } else { gain };
    let s = if 1e-5 <= step { step } else { 0.0 };
    let first = [g, s * g, s * (s * g), s * (s * (s * g))];
    let s4 = (s * s) * (s * s);
    let lanes_at = |quad: usize| (0..quad).fold(first, |l, _| l.map(|v| v * s4));
    let start = lanes_at(grid / 4);
    for plane in planes.iter_mut() {
        let mut quad = grid / 4;
        let mut lanes = start;
        for (i, x) in plane[..len].iter_mut().enumerate() {
            let at = grid + i;
            if at / 4 != quad {
                quad = at / 4;
                lanes = lanes.map(|v| v * s4);
            }
            *x *= lanes[at % 4];
        }
    }
    lanes_at(nfx::BLOCK / 4)[0]
}

/// The re-strike fade of a harp voice: a strike that re-strikes the voice's
/// key on a harp starts it, and from then on the voice falls 90 dB over
/// [`KeyParams::restrike_fade`] seconds, every plane from the gain its block
/// started at, right before the damper noise. Concert Harp C4: 90 dB over 0.64 s, step 0.999663.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ReplayFade {
    Idle,
    /// Falling from `gain` by `step` a sample.
    Fading {
        gain: f32,
        step: f32,
    },
}

impl ReplayFade {
    /// Starts the fade; the step is 10^(−90 / (rate · seconds) / 20).
    pub(crate) fn start(&mut self, seconds: f32, sample_rate: f32) {
        if *self != ReplayFade::Idle {
            return;
        }
        let per_sample = (1.0 / (sample_rate * seconds)) * -90.0;
        let step = db_to_gain(per_sample);
        *self = ReplayFade::Fading { gain: 1.0, step };
    }

    pub(crate) fn run(&mut self, planes: &mut [Vec<f32>], len: usize, grid: usize) {
        let ReplayFade::Fading { gain, step } = self else { return };
        let after = lane_gain(planes, len, grid, *gain, *step);
        if (grid + len).is_multiple_of(nfx::BLOCK) {
            *gain = after;
        }
    }
}

/// The voice's plane transfer, set at note-on and run right after the
/// bank: while the gain g is above 1e-8, every sample moves g·p of each
/// plane p ≥ 1 into plane 0 (plane 0 += g·p, p −= g·p). g starts at 1 and
/// falls 12 dB every T seconds (T = [`KeyParams::plane_transfer`]): the four lanes start at
/// [1, f, f², f³], f = exp(0.1151293·(−12 / (T·rate))), and step by f⁴
/// each four samples; a block that starts with g below 1e-4 raises the
/// step to the eighth power (again at each such block, so it compounds).
/// It ends at the first block that starts with g at most 1e-8. Only voices
/// with more than one plane. The clock starts with the note-on's 64-sample
/// block, so g has fallen through the start delay by the first sounding
/// sample ([`PlaneTransfer::skip`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PlaneTransfer {
    pub(crate) lanes: [f32; 4],
    pub(crate) step: f32,
    /// Lane of the next sample.
    pub(crate) lane: usize,
}

impl PlaneTransfer {
    pub(crate) fn new(time: f32, sample_rate: u32) -> Option<Self> {
        if time == 0.0 {
            return None;
        }
        let a = -12.0 / (time * sample_rate as f32);
        let f = db_to_gain(a);
        let (f2, f3) = (f * f, f * (f * f));
        Some(Self { lanes: [1.0, f, f2, f3], step: f * f3, lane: 0 })
    }

    /// `planes[..np]`, samples `..len`, `block_start` when they begin a
    /// 64-sample block. Returns false once the transfer has ended.
    pub(crate) fn run(&mut self, planes: &mut [Vec<f32>], np: usize, len: usize, block_start: bool) -> bool {
        if block_start && !self.begin_block() {
            return false;
        }
        if np < 2 {
            return true;
        }
        let (first, rest) = planes.split_at_mut(1);
        for i in 0..len {
            let g = self.lanes[self.lane];
            for p in &mut rest[..np - 1] {
                let moved = g * p[i];
                first[0][i] += moved;
                p[i] -= moved;
            }
            self.next_sample();
        }
        true
    }

    /// The `n` samples from the start of the note-on's 64-sample block to
    /// the voice's first sounding sample, where the trial's voice process
    /// already runs the transfer on planes that are still silent: the gain
    /// falls through the hammer's flight (hooked on a Grotrian C6 at
    /// velocity 4, the gain at the first sounding sample is that of 4204
    /// samples, 65 blocks of the wait and 44 into the next; struck 50
    /// samples into its block, 4206 and 50). Returns false if the transfer
    /// ended in them.
    pub(crate) fn skip(&mut self, n: usize) -> bool {
        for i in 0..n {
            if i % nfx::BLOCK == 0 && !self.begin_block() {
                return false;
            }
            self.next_sample();
        }
        true
    }

    /// The test at each 64-sample block's start: false once the gain is at
    /// most 1e-8; below 1e-4 the step goes to its eighth power.
    fn begin_block(&mut self) -> bool {
        if !(1e-8 < self.lanes[0]) {
            return false;
        }
        if self.lanes[0] < 0.0001 {
            let s = self.step * self.step;
            let s = s * s;
            self.step = s * s;
        }
        true
    }

    /// One sample on: the next lane, the lanes stepped every four.
    fn next_sample(&mut self) {
        self.lane += 1;
        if self.lane == 4 {
            self.lane = 0;
            for l in &mut self.lanes {
                *l *= self.step;
            }
        }
    }
}

/// The second source's damper fade: once the damper engages, the
/// percussion channels fall 90 dB over T = damper time / max(`scale`, 1e-4)
/// seconds, the damper time being `DamperRate::time` and `scale`
/// [`KeyParams::second_fade`]. A new T re-arms the per-sample factor
/// 10^(−90/(20·T·rate)) and keeps the gain reached.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SecondFade {
    pub(crate) scale: f32,
    /// Set once the damper has engaged.
    pub(crate) falling: Option<Falling>,
    pub(crate) gain: f32,
}

/// The fade's T and its per-sample factor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Falling {
    pub(crate) time: f32,
    pub(crate) factor: f32,
}

impl SecondFade {
    pub(crate) fn new(scale: f32) -> Self {
        Self { scale, falling: None, gain: 1.0 }
    }

    /// The block's damper time `damper_time` (0 while it is up).
    pub(crate) fn update(&mut self, damper_time: f32, sample_rate: u32) {
        if damper_time == 0.0 {
            return;
        }
        let t = damper_time / self.scale.max(0.0001);
        if t != self.falling.map_or(0.0, |f| f.time) {
            let db = -90.0 / (sample_rate as f32 * t);
            let factor = db_to_gain(db);
            self.falling = Some(Falling { time: t, factor });
        }
    }

    /// Settled and 90 dB down: the second source it fades is done.
    pub(crate) fn spent(&self) -> bool {
        self.falling.is_some() && self.gain < db_to_gain(-90.0)
    }

    pub(crate) fn apply(&mut self, channels: &mut [Vec<f32>], len: usize) {
        let Some(Falling { factor, .. }) = self.falling else { return };
        let g0 = self.gain;
        for ch in channels.iter_mut() {
            let mut g = g0;
            for v in &mut ch[..len] {
                *v *= g;
                g *= factor;
            }
            self.gain = g;
        }
    }
}

/// A voice's fade-out, with the target a and time t of the note-on stage
/// or a steal: once flagged it is settled at the next block to a per-sample
/// factor f = exp(−x·ln10/20 / (rate·t)) with x = 90 − 8.6858892·t·a (0
/// when negative): 90 dB over t for a steal (a = 0), a little less on a
/// note's own (a = 1); then
/// each 64-frame block multiplies every plane and second-source channel by
/// the same gains: four lanes from g, f·g, f·(f·g), f·(f·(f·g)) (g zeroed
/// below 1e-10, f below 1e-5), each lane times f⁴ = ((f·f)·f)·f after every
/// four samples; the block leaves g at the lanes' next first value. A
/// fading voice ends once it has been silent for the silence window,
/// whatever its percussion (0x10050b094).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum VoiceFade {
    /// Flagged, to settle at the voice's next block.
    Flagged { target: f32, seconds: f32 },
    /// Falling by `factor` (f, after its 1e-5 floor) a sample. `lanes` are
    /// the current block's and `lane` the next sample's.
    Settled { factor: f32, gain: f32, lanes: [f32; 4], lane: usize },
}

impl VoiceFade {
    pub(crate) fn new(target: f32, seconds: f32) -> Self {
        VoiceFade::Flagged { target, seconds }
    }

    /// The settled fade at gain 1; its lanes start at the first sample,
    /// wherever it falls in the block.
    fn settle(target: f32, seconds: f32, rate: f32) -> Self {
        let x = (seconds * target).mul_add(-dsp::math::LN_TO_DB, 90.0);
        let amount = if x < 0.0 { -0.0 } else { -x };
        let db = (1.0 / (rate * seconds)) * amount;
        let f = db_to_gain(db);
        let factor = if 1e-5 <= f { f } else { 0.0 };
        VoiceFade::Settled { factor, gain: 1.0, lanes: fade_lanes(1.0, factor), lane: 0 }
    }

    /// Fades `len` samples of every buffer from the voice process age `age`
    /// (the block grid is age / 64).
    pub(crate) fn apply(&mut self, planes: &mut [Vec<f32>], second: &mut [Vec<f32>], len: usize, age: u64, rate: f32) {
        if let VoiceFade::Flagged { target, seconds } = *self {
            *self = VoiceFade::settle(target, seconds, rate);
        }
        let VoiceFade::Settled { factor: f, gain, lanes, lane, .. } = self else { return };
        let f = *f;
        let f4 = ((f * f) * f) * f;
        for i in 0..len {
            let at = age + i as u64;
            if at.is_multiple_of(lc::GLIDE_BLOCK as u64) {
                if *gain < 1e-10 {
                    *gain = 0.0;
                }
                *lanes = fade_lanes(*gain, f);
                *lane = 0;
            }
            let g = lanes[*lane];
            for b in planes.iter_mut().chain(second.iter_mut()) {
                b[i] *= g;
            }
            if *lane == 3 {
                for x in lanes.iter_mut() {
                    *x *= f4;
                }
                *lane = 0;
                *gain = lanes[0];
            } else {
                *lane += 1;
            }
        }
    }
}

/// The four lanes from gain `g`: g, f·g, f·(f·g), f·(f·(f·g)).
fn fade_lanes(g: f32, f: f32) -> [f32; 4] {
    let g1 = f * g;
    let g2 = f * g1;
    [g, g1, g2, f * g2]
}

#[cfg(test)]
mod replay_fade_tests {
    use super::*;

    /// Concert Harp Daily C4 re-struck after 1 s: the old voice's fade
    /// (0.64 s; the step, and the gain after two blocks).
    #[test]
    fn steps_as_the_trial() {
        let mut f = ReplayFade::Idle;
        f.start(0.64, 48000.0);
        let ReplayFade::Fading { step, .. } = f else { panic!("not started") };
        assert_eq!(step.to_bits(), 0x3f7f_e9e6);
        let mut planes = vec![vec![1.0f32; 64]];
        f.run(&mut planes, 64, 0);
        assert_eq!(planes[0][0], 1.0);
        f.run(&mut planes, 64, 0);
        let ReplayFade::Fading { gain, .. } = f else { panic!("not started") };
        assert!((gain - 0.957_745).abs() < 1e-6, "{gain}");
    }
}
