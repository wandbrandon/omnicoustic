//! The per-voice percussion players. They play the sample library's type-1
//! samples (recorded, or synthesised at load: `prepare::percussion`)
//! into the voice's second source, one channel per mic.
//!
//! * Setup at note-on ([`arm`]), once per channel `c`:
//!   - position = key + a·(Σ 12 voice-RNG uniforms − 6), a = jitter +
//!     2·jitter_scale·p7, folded into the sampled range; the neighbouring
//!     sampled keys get the linear weights and their variant `c`
//!     ([`blend`]);
//!   - level = ((s₄ − 1)·p4 + 1)·((s₅ − 1)·p5 + 1)·((s₆ − 1)·p6 + 1)·
//!     level·(2·level gain + 0.002)^exponent, with s₄ the instrument's level
//!     slope and s₅, s₆ the key's level factors;
//!   - start = the note-on's offset in the block, on a 4-sample grid;
//!   - filters: a shelf cut toward the corner frequency, a Butterworth
//!     low-pass for deep cuts, a second shelf when the cut is negative, the
//!     per-key low shelf, a 2 kHz high shelf for the tone setting and the
//!     hammer-tone tilt (`Setup::filters`).
//! * Render ([`render`]): from the start, the two samples at their weights
//!   (the shorter one ends first), then the filters; silent once the longer
//!   sample has played.
//!
//! The filter designs are double-precision biquads stored as f32, run four
//! channels at a time with the same recurrence.
use dsp::design::butterworth::{high_shelf, low_shelf, lowpass};
use dsp::signal::biquad::Biquad;
use dsp::simd::level;
use effects::eq;
use fearless_simd::{dispatch, f32x4, prelude::*};
use fearless_simd_macros::simd;
use std::sync::Arc;

/// Instrument fields the setup reads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Instrument {
    /// Low corner as a multiple of the fundamental.
    pub corner_ratio: f32,
    /// Second shelf frequency (Hz).
    pub second_shelf_hz: f32,
    /// Level slope against [`Strike::p4`].
    pub level_slope: f32,
    /// Low-pass reference (Hz).
    pub lowpass_hz: f32,
    /// Tone of the 2 kHz shelf, active in (0, 1).
    pub tone: f32,
    /// Position jitter amount and its scale against [`Strike::p7`].
    pub jitter: f32,
    pub jitter_scale: f32,
    pub corner_softening: f32,
}

/// Note record fields the setup reads.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    /// The record's pitch (MIDI key) and fundamental (Hz).
    pub pitch: f32,
    pub fundamental: f32,
    /// The cut's reference (Hz).
    pub cut_reference: f32,
    /// Level exponent.
    pub exponent: f32,
    /// The slope of the preset's hammer equalizer over the key's harmonics,
    /// dB per Hz.
    pub cut_offset: f32,
    /// Level factors against [`Strike::p5`] and [`Strike::p6`].
    pub level_5: f32,
    pub level_6: f32,
    /// Level: a curve × Hammer Noise × its per-key curve (clamped to
    /// [0.001, 1000]) × a per-key table.
    pub level: f32,
    /// Low shelf frequency and its gain (dB) at hardness 0, 0.25, … 2.
    pub low_shelf_hz: f32,
    pub low_shelf_db: [f32; 9],
    /// Hammer Tone + its per-key curve, clamped to [−1, 1].
    pub tilt: f32,
    /// Corner frequencies (Hz) at slope 0 and at p4 = 1, and the corner for
    /// positive slopes.
    pub corners: [f32; 3],
}

/// The strike's values at note-on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Strike {
    /// Level gain, hardness and slope, from the timbre generator.
    pub level_gain: f32,
    pub hardness: f32,
    pub slope: f32,
    /// max of the voice's level drive and its timbre drive.
    pub p4: f32,
    /// Three further voice drives.
    pub p5: f32,
    pub p6: f32,
    pub p7: f32,
}

/// The type-1 samples: sampled keys ascending, each with its variants.
#[derive(Debug, Clone, Default)]
pub struct Bank {
    pub keys: Vec<u32>,
    pub variants: Vec<Vec<Arc<[f32]>>>,
}

/// `amount`·(Σ 12 uniforms − 6), no draws for `amount` ≤ 0.
pub fn jitter(amount: f32, rng: &mut [u32; 4]) -> f32 {
    if !(amount > 0.0) {
        return 0.0;
    }
    let mut acc = 0f32;
    for _ in 0..12 {
        let n = dsp::rng::Xorshift128::step(rng);
        acc += n as f32 / 4_294_967_296.0;
    }
    amount * (acc + -6.0)
}

/// The lower sampled key index and weight,
/// and the upper one when its weight is not 0.
pub fn blend(keys: &[u32], position: f32) -> Option<((usize, f32), Option<(usize, f32)>)> {
    let (&first, &last) = (keys.first()?, keys.last()?);
    let (lo, hi) = (first as f32, last as f32);
    let mut p = position;
    let period = ((last - first) * 2) as f32;
    if period > 0.0 {
        while p < lo {
            p += period;
        }
        let top = (2 * last - first) as f32;
        while top < p {
            p -= period;
        }
    }
    if hi < p {
        p = (hi - p) + hi;
    }
    if p <= lo {
        return Some(((0, 1.0), None));
    }
    if hi <= p {
        return Some(((keys.len() - 1, 1.0), None));
    }
    let upper = keys.iter().position(|&k| p <= k as f32)?;
    let (a, b) = (keys[upper - 1] as f32, keys[upper] as f32);
    let w = 1.0 - (p - a) / (b - a);
    if w == 1.0 {
        return Some(((upper - 1, 1.0), None));
    }
    Some(((upper - 1, w), Some((upper, 1.0 - w))))
}

/// At most seven filters per player.
pub const MAX_FILTERS: usize = 7;

/// One player. Cloning it allocates nothing.
#[derive(Debug, Clone, PartialEq)]
pub struct Channel {
    pub samples: [Option<(Arc<[f32]>, f32)>; 2],
    pub start: u32,
    /// The last block began a third or more into the sample; the second
    /// source may retire only then.
    pub(crate) past_third: bool,
    filters: [Biquad; MAX_FILTERS],
    count: usize,
}

/// The setup's level and filters, shared by a voice's channels.
#[derive(Debug, Clone)]
pub struct Setup {
    pub level: f32,
    pub filters: Vec<Biquad>,
}

impl Setup {
    /// The level and filters for a strike, after the blend.
    pub fn new(inst: &Instrument, key: &Key, s: &Strike, rate: f32) -> Self {
        let pw = if key.exponent > 11.0 {
            (key.exponent + -13.0) * (s.level_gain + s.level_gain + -1.0) + 1.0
        } else {
            (s.level_gain + 0.001 + s.level_gain + 0.001).powf(key.exponent)
        };
        let level = ((inst.level_slope + -1.0) * s.p4 + 1.0)
            * ((key.level_5 + -1.0) * s.p5 + 1.0)
            * ((key.level_6 + -1.0) * s.p6 + 1.0)
            * key.level
            * pw;
        Self { level, filters: Self::filters(inst, key, s, rate) }
    }

    fn filters(inst: &Instrument, key: &Key, s: &Strike, rate: f32) -> Vec<Biquad> {
        let f0 = key.fundamental;
        let slope_weight = if s.slope < 0.0 {
            let t = f0 * 0.001;
            let t = t * t;
            let t = t * t;
            1.0 / (t * t + 1.0) + 1.0
        } else {
            2.0
        };
        let per_hz = 1.0 / (rate * 0.5);
        let mut corner =
            if s.slope <= 0.0 { key.corners[0] + (key.corners[1] - key.corners[0]) * s.p4 } else { key.corners[2] };
        let floor = inst.corner_ratio * (1.0 / ((2.0 / inst.corner_softening + -2.0) * s.p7 + 1.0)) * f0;
        if corner <= floor {
            corner = floor;
        }
        let slope_db = (s.slope * 20.0) / std::f32::consts::LN_10 + f0 * key.cut_offset;
        let span = (rate.min(44100.0) * 0.5 - corner).max(1000.0);
        let cut = (((span * slope_db) / f0) / slope_weight).min(32.0);
        let reach =
            (key.cut_reference * (((((22000.0 - corner) * slope_db) / f0) / slope_weight).abs() + -100.0)) / -100.0;
        let third = rate / 3.0;
        let at = reach.max(corner).min(third);
        let mut out = Vec::with_capacity(6);
        let (b, a) = high_shelf(cut as f64, (per_hz * at) as f64);
        out.push(Biquad::new(b, a));
        if cut < -100.0 {
            let f = ((inst.lowpass_hz * -100.0) / cut).max(at);
            let (b, a) = lowpass((per_hz * f) as f64);
            out.push(Biquad::new(b, a));
        }
        if 0.0 < cut {
            let (b, a) = high_shelf((cut * -2.0) as f64, (inst.second_shelf_hz * per_hz) as f64);
            out.push(Biquad::new(b, a));
        }
        let g = shelf_gain(&key.low_shelf_db, s.hardness);
        if 0.1 < g.abs() && 10.0 < key.low_shelf_hz && key.low_shelf_hz < third {
            let (b, a) = low_shelf(-g as f64, (per_hz * key.low_shelf_hz) as f64);
            out.push(Biquad::new(b, a));
        }
        if 0.0 < inst.tone && inst.tone < 1.0 {
            let db = (inst.tone + inst.tone) * (1.0 - inst.tone) * -30.0;
            out.push(Biquad::from_section(eq::design(eq::BandKind::HighShelf, per_hz * 2000.0, 0.5, db)));
        }
        if key.tilt != 0.0 {
            let (hz, scale) = if key.tilt <= 0.0 { (500.0, 15.0) } else { (key.tilt * 500.0 + 500.0, 25.0) };
            out.push(Biquad::from_section(eq::design(eq::BandKind::Tilt, per_hz * hz, 0.5, -(key.tilt * scale))));
        }
        out
    }
}

/// The low shelf gain at `hardness`: knots 0, 0.25, … 2, clamped.
fn shelf_gain(db: &[f32; 9], hardness: f32) -> f32 {
    let x = (hardness * 4.0).clamp(0.0, 8.0);
    let i = (x as usize).min(7);
    let t = x - i as f32;
    db[i] + (db[i + 1] - db[i]) * t
}

/// Arms channel `channel`: the blend at the jittered position
/// (drawing from the voice RNG), then the shared level and filters.
pub fn arm(
    inst: &Instrument,
    key: &Key,
    s: &Strike,
    setup: &Setup,
    bank: &Bank,
    rng: &mut [u32; 4],
    start: u32,
    channel: usize,
) -> Option<Channel> {
    let position = key.pitch + jitter(inst.jitter + inst.jitter_scale * (s.p7 + s.p7), rng);
    let (lower, upper) = blend(&bank.keys, position)?;
    let pick = |(i, w): (usize, f32)| {
        let v = &bank.variants[i];
        (!v.is_empty()).then(|| (v[channel % v.len()].clone(), w * setup.level))
    };
    let mut samples = [pick(lower), upper.and_then(pick)];
    if let [Some(a), Some(b)] = &samples
        && a.0.len() < b.0.len()
    {
        samples.swap(0, 1);
    }
    let mut filters = [Biquad::PASS; MAX_FILTERS];
    let count = setup.filters.len().min(MAX_FILTERS);
    filters[..count].copy_from_slice(&setup.filters[..count]);
    Some(Channel { samples, start: start & !3, past_third: false, filters, count })
}

impl Channel {
    /// The filters in order.
    pub fn filters(&self) -> &[Biquad] {
        &self.filters[..self.count]
    }

    /// Mixes the block starting `elapsed` samples after the voice's start
    /// into `out` (overwritten): the two samples at their weights, the
    /// shorter ending first. Returns where in the block the sound starts,
    /// or `None` when the channel is silent this block (before its start,
    /// or once its longer sample has played).
    fn mix_block(&mut self, elapsed: u32, out: &mut [f32]) -> Option<usize> {
        out.fill(0.0);
        let n = out.len() as u32;
        let (skip, rel) = if elapsed < self.start {
            if elapsed + n <= self.start {
                return None;
            }
            (self.start - elapsed, 0)
        } else {
            (0, elapsed - self.start)
        };
        let (first, g1) = self.samples[0].as_ref()?;
        let len = first.len() as u32;
        self.past_third = len / 3 <= rel;
        if len <= rel {
            return None;
        }
        let r = rel as usize;
        let out = &mut out[skip as usize..];
        let a = &first[r..first.len().min(r + out.len())];
        for (o, x) in out.iter_mut().zip(a) {
            *o = g1 * x;
        }
        if let Some((second, g2)) = self.samples[1].as_ref().filter(|(s, _)| r < s.len()) {
            for (o, x) in out.iter_mut().zip(&second[r..]) {
                *o += g2 * x;
            }
        }
        Some(skip as usize)
    }
}

/// Four channels side by side.
pub type Lanes = [f32; 4];

/// Renders a voice's players into `outs[c][..len]` (overwritten): each
/// channel's samples mixed, then the filter cascade, which all of a
/// voice's channels share, run on four channels at once. `lanes` is work
/// space (grown to the block once).
pub fn render(players: &mut [Channel], elapsed: u32, outs: &mut [Vec<f32>], len: usize, lanes: &mut Vec<Lanes>) {
    dispatch!(level(), simd => render_at(simd, players, elapsed, outs, len, lanes));
}

/// [`render`] at SIMD level `S`.
#[simd]
fn render_at<S: Simd>(
    simd: S,
    players: &mut [Channel],
    elapsed: u32,
    outs: &mut [Vec<f32>],
    len: usize,
    lanes: &mut Vec<Lanes>,
) {
    for (group, outs) in players.chunks_mut(4).zip(outs.chunks_mut(4)) {
        let mut playing = [false; 4];
        let mut skip = None;
        for (c, (ch, out)) in group.iter_mut().zip(outs.iter_mut()).enumerate() {
            if let Some(s) = ch.mix_block(elapsed, &mut out[..len]) {
                playing[c] = true;
                skip = Some(s);
            }
        }
        // The channels of a voice start together.
        let Some(skip) = skip else { continue };
        let lead = playing.iter().position(|&p| p).expect("a playing channel");
        lanes.clear();
        lanes.extend((skip..len).map(|i| std::array::from_fn(|c| if playing[c] { outs[c][i] } else { 0.0 })));
        for k in 0..group[lead].count {
            let Biquad { b: [b0, b1, b2], a: [a1, a2], .. } = group[lead].filters[k];
            let splat = |v: f32| f32x4::splat(simd, v);
            let (b0, b1, b2, a1, a2) = (splat(b0), splat(b1), splat(b2), splat(a1), splat(a2));
            let state =
                |j: usize| f32x4::from_fn(simd, |c| if playing[c] { group[c].filters[k].state[j] } else { 0.0 });
            let (mut x1, mut x2, mut y1, mut y2) = (state(0), state(1), state(2), state(3));
            for v in lanes.iter_mut() {
                let x = f32x4::load_array(simd, *v);
                let y = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
                x2 = x1;
                x1 = x;
                y2 = y1;
                y1 = y;
                *v = y.to_array();
            }
            for (c, ch) in group.iter_mut().enumerate().filter(|(c, _)| playing[*c]) {
                ch.filters[k].state = [x1[c], x2[c], y1[c], y2[c]].map(|v| dsp::signal::flush(v, 1e-10));
            }
        }
        for (c, out) in outs.iter_mut().enumerate().filter(|(c, _)| playing[*c]) {
            for (o, v) in out[skip..len].iter_mut().zip(lanes.iter()) {
                *o = v[c];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D4 key 60 at velocity 90: the trial's inputs and its first filter.
    #[test]
    fn the_cut_matches_the_trial_for_d4_key_60() {
        let inst = Instrument {
            corner_ratio: 0.65,
            second_shelf_hz: 10000.0,
            level_slope: 1.1,
            lowpass_hz: 7500.0,
            tone: 0.0,
            jitter: 0.5,
            jitter_scale: 3.0,
            corner_softening: 0.4,
        };
        let key = Key {
            pitch: 60.0,
            fundamental: 261.473_785_4,
            cut_reference: 3000.0,
            exponent: -0.3,
            cut_offset: 0.0,
            level_5: 1.0,
            level_6: 0.3,
            level: 0.196_701_56,
            low_shelf_hz: 150.0,
            low_shelf_db: [6.0; 9],
            tilt: 0.001_484_394,
            corners: [552.0, 432.0, 2000.0],
        };
        let s = Strike {
            level_gain: 0.225_488_33,
            hardness: 0.642_628_6,
            slope: -0.090_630_12,
            p4: 0.130_954_03,
            p5: 0.0,
            p6: 0.0,
            p7: 0.0,
        };
        let setup = Setup::new(&inst, &key, &s, 48000.0);
        assert!((setup.level - 0.252_72).abs() < 2e-5, "{}", setup.level);
        assert_eq!(setup.filters.len(), 3);
        let f = &setup.filters[0];
        let want = [0.059, -0.0102, 0.01044, 1.62745, -0.68669];
        let got = [f.b[0], f.b[1], f.b[2], -f.a[0], -f.a[1]];
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 1e-4, "{got:?}");
        }
        // The 150 Hz low shelf: +6 dB at DC, unity at Nyquist.
        let ls = &setup.filters[1];
        let dc = (ls.b[0] + ls.b[1] + ls.b[2]) / (1.0 + ls.a[0] + ls.a[1]);
        assert!((dc - 1.995).abs() < 0.01, "{dc}");
        assert!((ls.b[0] - 1.00574).abs() < 1e-4 && (-ls.a[0] - 1.97223).abs() < 1e-4, "{ls:?}");
        // The hammer-tone tilt.
        let t = &setup.filters[2];
        let want = [1.00401, -1.88079, 0.88082, 1.87276, -0.87681];
        let got = [t.b[0], t.b[1], t.b[2], -t.a[0], -t.a[1]];
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 1e-4, "{got:?}");
        }
    }

    /// The voice RNG at the setup (the state after the phase variation) and
    /// the trial's blends for key 60, channels 0..3.
    #[test]
    fn blends_match_the_trial_for_d4_key_60() {
        let keys =
            vec![9, 21, 24, 28, 29, 33, 34, 36, 40, 41, 45, 48, 52, 57, 60, 65, 69, 72, 76, 79, 84, 90, 96, 108, 113];
        let mut rng = [0x987f_23b3, 0x8a5e_2170, 0xc579_a915, 0xcc48_43e0];
        let want = [(14, 15, 0.920_29), (13, 14, 0.118_41), (13, 14, 0.109_62), (13, 14, 0.182_6)];
        for (lo, hi, w) in want {
            let p = 60.0 + jitter(0.5, &mut rng);
            let ((i, wl), up) = blend(&keys, p).unwrap();
            assert_eq!((i, up.unwrap().0), (lo, hi), "{p}");
            assert!((wl - w).abs() < 1e-4, "{p} {wl}");
        }
    }
}
