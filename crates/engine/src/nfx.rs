//! NFX: the voice's LFO for tremolo and vibrato.
//!
//! * setup at note-on, then one block update;
//! * update at the end of every voice block (64 samples on the engine's
//!   grid): the per-sample LFO phases and onset weights of the next block,
//!   and the vibrato for its pitch (summed into the voice's pitch);
//! * tremolo on the folded planes before the pickup chain:
//!   g = 1 − onset·(1 − m)·(1 − lfo), m = 10^(−depth/20), smoothed by a
//!   second-order Butterworth low-pass at 70 Hz.
//!
//! The per-key parameters come from the preset's NFX section: shape, skew,
//! rate (Hz), phase (degrees), phase locked, onset (s, + per-key curve,
//! 0..5), vibrato (+ curve, 0..100), the vibrato offset, tremolo (dB, +
//! curve, 0..60) and the stereo phase (degrees).

use dsp::math::db_to_gain;
use dsp::signal::one_pole::OnePole;
use dsp::signal::ramp::Linear;
use effects::lfo::Lfo;

/// 1/1200, cents to octaves, as f32.
const CENTS_TO_OCTAVES: f32 = 0.000_833_333_35;

/// NFX settings for one key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NfxParams {
    pub shape: f32,
    pub skew: f32,
    pub rate: f32,
    /// Degrees / 360.
    pub phase: f32,
    pub phase_locked: bool,
    pub onset: f32,
    pub vibrato: f32,
    pub vibrato_offset: f32,
    pub tremolo: f32,
    /// Degrees / 360.
    pub stereo_phase: f32,
}

/// Samples per voice block.
pub const BLOCK: usize = 64;

/// One voice's NFX state.
#[derive(Debug, Clone)]
pub struct Nfx {
    lfo: Lfo,
    phase: f32,
    dt: f32,
    onset: Linear,
    rate: Linear,
    vibrato: Linear,
    vibrato_offset: f32,
    tremolo: Linear,
    phases: [f32; BLOCK],
    onsets: [f32; BLOCK],
    /// Butterworth low-pass `[b0, b1, b2, −a1, −a2]` and its history
    /// `[x1, x2, y1, y2]` (none before the first gain, which starts it at
    /// rest).
    coef: [f32; 5],
    state: Option<[f32; 4]>,
    /// Grid index the tremolo has run to in the current block.
    done: usize,
    /// The vibrato (cents) for the next block's pitch.
    pub(crate) vibrato_cents: f32,
}

impl Nfx {
    /// Sets up for `p` at `sample_rate`; `global_phase` is the engine's
    /// LFO phase, taken when the phase is locked.
    pub fn new(p: &NfxParams, sample_rate: f32, global_phase: f32) -> Option<Self> {
        if p.vibrato == 0.0 && p.tremolo == 0.0 {
            return None;
        }
        let s = p.shape;
        let (a, b) = if 1.0 <= s { (0.0, if s <= 2.0 { s + -1.0 } else { 0.0 }) } else { (1.0 - s, 0.0) };
        let q = [a, b, p.skew / 1.01, 0.0, 1.0, 0.0];
        let lfo = Lfo::new(q);
        let dt = 1.0 / sample_rate;
        let block_dt = dt * BLOCK as f32;
        let mut onset = Linear::default();
        onset.set(0.0, 0.0);
        onset.set(1.0, p.onset / block_dt);
        let mut rate = Linear::default();
        rate.set(0.0, 0.0);
        rate.set(p.rate, 0.0);
        let mut vibrato = Linear::default();
        vibrato.set(p.vibrato, 0.0);
        let mut tremolo = Linear::default();
        tremolo.set(p.tremolo, 0.0);
        // tan(min(w, 0.95)·π/2), w = 70 Hz over Nyquist.
        let w = 70.0 / (sample_rate as f64 * 0.5);
        let (b, a) = dsp::design::butterworth::lowpass(w);
        let mut n = Self {
            lfo,
            phase: if p.phase_locked { global_phase } else { p.phase + 0.5 },
            dt,
            onset,
            rate,
            vibrato,
            vibrato_offset: p.vibrato_offset,
            tremolo,
            phases: [0.0; BLOCK],
            onsets: [0.0; BLOCK],
            coef: [b[0] as f32, b[1] as f32, b[2] as f32, -a[0] as f32, -a[1] as f32],
            state: None,
            done: 0,
            vibrato_cents: 0.0,
        };
        n.update();
        Some(n)
    }

    /// The next block's phases and onset weights, and its
    /// vibrato.
    pub fn update(&mut self) {
        let weight = |o: f32| if o < 0.5 { 0.0 } else { ((o as f64 + -0.5) + (o as f64 + -0.5)) as f32 };
        let o0 = weight(self.onset.next());
        let o1 = weight(self.onset.value);
        let r0 = self.rate.next();
        let r1 = self.rate.value;
        let inv = 1.0 / BLOCK as f32;
        let mut phase = self.phase;
        for i in 0..BLOCK {
            let f = inv * i as f32;
            self.onsets[i] = o0 + f * (o1 - o0);
            self.phases[i] = phase;
            phase += self.dt * (r0 + f * (r1 - r0));
        }
        self.phase = phase - phase as i32 as f32;
        let l = self.lfo.value(self.phases[0]);
        let c = self.vibrato_offset;
        let v = self.vibrato.next();
        self.vibrato_cents = v * o0 * (c + l + -0.5 + l + -0.5);
        self.done = 0;
    }

    fn gain_at(&mut self, i: usize, m: f32) -> f32 {
        let l = self.lfo.value(self.phases[i]);
        let g = 1.0 - self.onsets[i] * (1.0 - m) * (1.0 - l);
        let [b0, b1, b2, na1, na2] = self.coef;
        let [x1, x2, y1, y2] = *self.state.get_or_insert_with(|| {
            let y0 = (g * (b0 + b1 + b2)) / ((1.0 - na1) - na2);
            [g, g, y0, y0]
        });
        let y = b1 * x1 + b0 * g + x2 * b2 + y1 * na1 + y2 * na2;
        self.state = Some([g, x1, y, y1]);
        y
    }

    /// On grid indices `start..start + gains.len()` of the
    /// current block: the smoothed tremolo gain every plane is multiplied
    /// by, or `false` when the tremolo is off. Indices before `start` not
    /// yet run (a voice starting inside the block) run the filter without
    /// output, as a full block does.
    pub fn tremolo(&mut self, start: usize, gains: &mut [f32]) -> bool {
        if self.tremolo.value == 0.0 && self.tremolo.count == 0 {
            return false;
        }
        let depth = |v: f32| db_to_gain(-v);
        let mut m = depth(self.tremolo.value);
        for i in self.done.min(start)..start + gains.len() {
            let g = self.gain_at(i, m);
            if i >= start {
                gains[i - start] = g;
            }
            if self.tremolo.count != 0 {
                m = depth(self.tremolo.next());
            }
        }
        self.done = start + gains.len();
        true
    }
}

/// The voice's pitch offset in cents (the vibrato here) follows its target
/// by at most 128 cents a block and through a first-order low-pass at 40 Hz
/// on the block rate; the frequency factor is 2^(cents/1200), times the
/// strike's glide term while it runs.
#[derive(Debug, Clone, Copy)]
pub struct PitchSmoother {
    filter: OnePole,
    slew: f32,
    /// None before the first step, which starts it at its target.
    state: Option<PitchState>,
}

/// The smoother's low-pass output and input, the slewed input it follows
/// and the pitch it gives.
#[derive(Debug, Clone, Copy)]
struct PitchState {
    follow: f32,
    out: f32,
}

impl PitchSmoother {
    pub fn new(sample_rate: f32) -> Self {
        Self { filter: OnePole::lowpass(80.0 / (sample_rate as f64 / BLOCK as f64)), slew: 128.0, state: None }
    }

    /// One governor run toward `target`; false when nothing changed.
    pub fn step(&mut self, target: f32) -> bool {
        let Some(s) = self.state.as_mut() else {
            // The low-pass starts settled at its target.
            let f = &mut self.filter;
            f.y1 = (target * (f.b_x + f.b_x1)) / (f.a1 + 1.0);
            f.x1 = target;
            self.state = Some(PitchState { follow: target, out: target });
            return true;
        };
        if s.out == target {
            return false;
        }
        let mut f = s.follow;
        if f != target {
            let up = f + self.slew;
            let mut down = f - self.slew;
            if down <= target {
                down = target;
            }
            f = if target <= up { down } else { up };
            s.follow = f;
        }
        let y = self.filter.tick(f);
        s.out = if (y - target).abs() < 0.05 { target } else { y };
        true
    }

    /// The frequency factor without the glide term, with `bend` (cents)
    /// added to the smoothed pitch.
    pub fn factor(&self, bend: f32) -> f32 {
        Self::bend_factor(self.state.map_or(0.0, |s| s.out) + bend)
    }

    /// 2^(cents/1200) (1 at 0).
    pub fn bend_factor(cents: f32) -> f32 {
        if cents == 0.0 { 1.0 } else { (cents * CENTS_TO_OCTAVES).exp2() }
    }

    /// The smoothed pitch, cents (0 before the first step).
    pub fn cents(&self) -> f32 {
        self.state.map_or(0.0, |s| s.out)
    }
}

/// The generator's high shelf under a raised pitch (the governor's filter,
/// generator +0x840: set up by 0x100357ed0 for every voice, designed by
/// 0x1001e9250, run by 0x10014e8ac right after the bank's planes). For a
/// smoothed pitch c > 0 cents, every plane goes through a high shelf at
/// 3000 + 2000·c/1200 Hz (at most min(fs/2.5, 9000)), gain −20·c/1200 dB
/// (at least −70), Q 1/√2, so the partials a bend raises keep the level of
/// those it moves into (DG C4 bent 200 cents: −3.3 dB from 6 kHz, matching
/// the trial's planes to −125 dB). The plane is mixed with its shelved copy,
/// m·shelved + (1 − m)·plane, the mix m ramping over 128 samples to 1 while
/// c > 0 and back to 0 at c = 0; one ramp steps through each plane in turn.
#[derive(Debug, Clone, Default)]
pub struct BendShelf {
    /// The shelf's cents, max(0, smoothed pitch), and whether it moved.
    cents: f32,
    moved: bool,
    mix: Linear,
    planes: Vec<dsp::signal::biquad::Biquad>,
}

impl BendShelf {
    /// Follows the smoothed pitch, `cents`, after a governor run.
    pub fn follow(&mut self, cents: f32) {
        let cents = cents.max(0.0);
        if cents != self.cents {
            self.cents = cents;
            self.moved = true;
        }
    }

    /// Shelves `planes[..][span]`, while the mix or its target is above 0.
    pub fn apply(&mut self, planes: &mut [Vec<f32>], span: std::ops::Range<usize>, sample_rate: f32) {
        if self.mix.value == 0.0 && self.mix.target == 0.0 && !self.moved {
            return;
        }
        if self.planes.len() != planes.len() {
            self.planes = vec![dsp::signal::biquad::Biquad::PASS; planes.len()];
        }
        if std::mem::take(&mut self.moved) {
            let hz = (self.cents * 2000.0 / 1200.0 + 3000.0).max(0.0).min((sample_rate / 2.5).min(9000.0));
            let gain_db = (self.cents / -1200.0 * 20.0).clamp(-70.0, 0.0);
            let shelf = dsp::signal::biquad::Biquad::from_section(dsp::design::eq::design(
                dsp::design::eq::BandKind::HighShelf,
                hz / (sample_rate * 0.5),
                std::f32::consts::FRAC_1_SQRT_2,
                gain_db,
            ));
            // The sections keep their state across a redesign.
            for f in &mut self.planes {
                (f.b, f.a) = (shelf.b, shelf.a);
            }
            self.mix.set(if self.cents != 0.0 { 1.0 } else { 0.0 }, 128.0);
        }
        for (plane, f) in planes.iter_mut().zip(&mut self.planes) {
            for x in &mut plane[span.clone()] {
                let shelved = f.tick(*x);
                let m = self.mix.next();
                *x = m * shelved + *x * (1.0 - m);
            }
        }
    }
}

/// The engine's LFO phase, advanced once per block by
/// rate·64/fs (f32, wrapped by subtracting 1) after the block's voices.
pub fn advance_global(phase: f32, rate: f32, sample_rate: f32) -> f32 {
    let p = phase + (rate * BLOCK as f32 / sample_rate);
    if p >= 1.0 { p - 1.0 } else { p }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_shape_runs_from_lo_to_hi() {
        let p = NfxParams {
            shape: 1.0,
            skew: 0.0,
            rate: 5.0,
            phase: 0.0,
            phase_locked: true,
            onset: 0.0,
            vibrato: 0.0,
            vibrato_offset: 0.0,
            tremolo: 4.0,
            stereo_phase: 0.0,
        };
        let mut n = Nfx::new(&p, 48000.0, 0.0).unwrap();
        assert!(n.lfo.value(0.0).abs() < 1e-6);
        assert!((n.lfo.value(0.5) - 1.0).abs() < 1e-6);
        assert!((n.lfo.value(0.25) - 0.5).abs() < 1e-5);
        assert!((n.phases[1] - 5.0 / 48000.0).abs() < 1e-9);
    }

    #[test]
    fn global_phase_matches_the_trial() {
        let mut p = 0.0f32;
        for _ in 0..375 {
            p = advance_global(p, 5.0, 48000.0);
        }
        assert_eq!(p, 0.499_998_1);
        for _ in 375..1500 {
            p = advance_global(p, 5.0, 48000.0);
        }
        assert_eq!(p, 0.999_991_8);
    }
}
