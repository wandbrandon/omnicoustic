//! Sympathetic-string / soundboard network.
//!
//! The network is a modal bank. Its modes are built from the strings' own
//! partials plus extra soundboard modes (`harp_description`;
//! [`HarpDescription`] is its output). Every mode is a
//! two-pole resonator with impulse response `A r^n sin(w n + phi)`, whose
//! decay rate follows the damper position of the strings it belongs to.
//! Voices feed three input buses; each key also subtracts its own response
//! so a sounding string does not excite itself twice.
use crate::resonator_bank::ResonatorBank;
use library::{Boundary, Curve};

/// Per-mode change threshold (f64 0.001).
const APPLY_THRESHOLD: f64 = 0.001;
/// Coefficient factor -2.0.
const MINUS_TWO: f32 = -2.0;
/// Self-cancel state floor (f64 1e-8).
const KEY_STATE_FLOOR: f64 = 1.0e-8;
/// Self-cancel idle threshold (float 1e-6).
const KEY_IDLE_LEVEL: f32 = 1.0e-6;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    /// Kernels process pairs of samples and reduce four at a time; callers
    /// pass multiples of 8 (voice path), so other lengths are rejected.
    #[error("block length {0} is not a multiple of 8")]
    BlockLength(usize),
    /// Input and output lengths differ.
    #[error("input length {input} and output length {output} differ")]
    LengthMismatch { input: usize, output: usize },
    /// Source assertion that aborts (file:line).
    #[error("source assertion at {0}")]
    Assertion(&'static str),
    /// Description vectors are inconsistent.
    #[error("inconsistent description: {0}")]
    Description(&'static str),
}

/// Output of the description builder. Mode decay rates are in 1/s; the
/// applied rate is `rate_a + g * (rate_b - rate_a)` with `g` the damping
/// factor of the mode's strings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HarpDescription {
    pub(crate) freq: Vec<f32>,
    pub(crate) amplitude: Vec<f32>,
    pub(crate) phase: Vec<f32>,
    pub(crate) rate_a: Vec<f32>,
    pub(crate) rate_b: Vec<f32>,
    pub(crate) sin_cos: Vec<(f32, f32)>, // (sin, cos) of 2*pi*f/sr
    pub(crate) group: Vec<u8>,           // bank 0..=2
    pub(crate) string_value: Vec<f32>,   // the key's tuned pitch
    pub string_modes: Vec<Vec<u32>>,
    pub(crate) mode_strings: Vec<Vec<(u32, f32)>>, // (string, weight)
    pub(crate) string_level: Vec<f32>,
    pub(crate) string_entries: Vec<u32>,
    pub(crate) mode_string_count: Vec<u32>,
    pub(crate) string_mode_count: usize,
    pub(crate) group2_start: usize,
    pub(crate) update_frames: u32,
    pub(crate) sample_rate: f32,
    pub(crate) rate_step: f32,
    pub(crate) amplitude_scale: f32,
    pub(crate) is_guitar: bool,
}

/// One mode of the network.
#[derive(Debug, Clone, PartialEq)]
pub struct HarpMode {
    pub(crate) freq: f32,
    pub(crate) rate_a: f32,
    pub(crate) rate_span: f32,
    pub(crate) amp_cos: f32,
    pub(crate) amp_sin: f32,
    pub(crate) sin_w: f32,
    pub(crate) cos_w: f32,
    pub(crate) max_step: f32,
    pub(crate) rate: f32,
    pub(crate) damping: f32,
    /// The damping the rate was last moved toward; `None` makes the next
    /// update move it whatever the damping (a rate-limited step leaves it so).
    pub(crate) applied: Option<f32>,
    pub(crate) held: bool,
    /// The input bus (0, 1 or 2) that drives the mode.
    pub(crate) group: u8,
    /// Where the mode lives: its bank in [`HarpNetwork::banks`] and its
    /// lane there.
    pub(crate) bank: u32,
    pub(crate) lane: u32,
    pub(crate) strings: Vec<(u32, f32)>,
}

/// One entry of a string's self-cancel filter.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StringEntry {
    pub(crate) mode: u32,
    pub(crate) rate: f32,
    pub(crate) b0: f32,
    pub(crate) b1: f32,
    pub(crate) c1: f32,
    pub(crate) r2: f32,
}

/// One key's string.
#[derive(Debug, Clone, PartialEq)]
pub struct HarpString {
    pub(crate) value: f32,
    pub(crate) modes: Vec<u32>,
    pub(crate) damper: f32, // starts at 0
    pub(crate) damping: f32,
    pub(crate) held: bool,
    /// The self-cancel state has died away and is stale: zeroed at the next
    /// input. Going idle leaves `state` and `x_prev` as they were, so the
    /// first sample of the next input still sees the last input before it.
    pub(crate) idle: bool,
    pub(crate) gain: f32,
    pub(crate) entries: Vec<StringEntry>,
    pub(crate) state: Vec<f32>, // (y1, y2) per entry
    pub(crate) x_prev: f32,
}

/// Modes per bank: a bank is the unit of work another thread takes.
pub const BANK_MODES: usize = 512;

/// One bank of the network's modes and the input bus that drives it.
#[derive(Debug, Clone, Default)]
pub struct NetworkBank {
    pub bus: usize,
    pub bank: ResonatorBank,
}

/// The network: strings, modes and banks, with the runtime methods.
#[derive(Debug, Clone)]
pub struct HarpNetwork {
    pub(crate) strings: Vec<HarpString>,
    pub(crate) string_mode_count: usize,
    pub(crate) dt: f32,
    pub(crate) modes: Vec<HarpMode>,
    /// Each mode's stage of the coefficient update.
    stages: Stages,
    /// The modes, in banks of at most [`BANK_MODES`].
    pub banks: Vec<NetworkBank>,
    /// The pedal floor on the string modes' damping; 0 (none) until the
    /// pedal sets one.
    pub(crate) floor: f32,
}

/// Where a mode is in the coefficient update: its damping recomputed from
/// its strings, then its rate and coefficients moved toward it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Current,
    NeedsCoefficients,
    NeedsDamping,
}

/// Every mode's [`Stage`], and whether any mode waits for each stage.
#[derive(Debug, Clone, Default)]
struct Stages {
    stage: Vec<Stage>,
    damping: bool,
    coefficients: bool,
}

impl Stages {
    /// `n` modes, all waiting for their damping.
    fn all(n: usize) -> Self {
        Stages { stage: vec![Stage::NeedsDamping; n], damping: true, coefficients: true }
    }

    /// Mode `i`'s strings changed.
    fn mark_damping(&mut self, i: usize) {
        self.stage[i] = Stage::NeedsDamping;
        self.damping = true;
    }

    /// Mode `i`'s floor changed; a pending damping already moves its
    /// coefficients.
    fn mark_coefficients(&mut self, i: usize) {
        self.stage[i] = self.stage[i].max(Stage::NeedsCoefficients);
        self.coefficients = true;
    }

    fn pending(&self) -> bool {
        self.damping || self.coefficients
    }
}

fn rate_coefficients(dt: f32, rate: f32, m: &HarpMode) -> (f32, f32, f32) {
    let t = -dt * rate;
    let r = t + 1.0;
    let rc = r * m.cos_w;
    ((r * m.sin_w).mul_add(m.amp_cos, -(rc * m.amp_sin)), rc * MINUS_TWO, (t + t) + 1.0)
}

impl HarpNetwork {
    /// All modes start waiting for their damping.
    ///
    /// # Errors
    ///
    /// [`Error::Description`] when the per-mode vectors differ in length, the per-string
    /// vectors are shorter than the string list, a string names a mode that does not exist, or
    /// a mode's group is above 2. [`Error::Assertion`] when a string counts more entries than
    /// it has modes, or the modes of the third group do not match where it starts.
    pub fn new(d: &HarpDescription) -> Result<Self, Error> {
        let n = d.freq.len();
        let per_mode = [
            d.amplitude.len(),
            d.phase.len(),
            d.rate_a.len(),
            d.rate_b.len(),
            d.sin_cos.len(),
            d.group.len(),
            d.mode_strings.len(),
        ];
        if per_mode.iter().any(|&l| l != n) {
            return Err(Error::Description("per-mode vectors differ in length"));
        }
        let ns = d.string_modes.len();
        if d.string_value.len() < ns || d.string_level.len() < ns || d.string_entries.len() < ns {
            // the loop indexes these up to string_modes.len() (a bounds abort)
            return Err(Error::Description("per-string vectors shorter than the mode list"));
        }
        let dt = 1.0 / d.sample_rate;
        let mut strings = Vec::with_capacity(ns);
        for j in 0..ns {
            let count = d.string_entries[j] as usize;
            if count > d.string_modes[j].len() {
                return Err(Error::Assertion("usnp.cc:0x2f8"));
            }
            let mut entries = Vec::with_capacity(count);
            for k in 0..count {
                let mode = d.string_modes[j][k];
                let rate = *d.rate_a.get(mode as usize).ok_or(Error::Description("string mode index out of range"))?;
                entries.push(StringEntry { mode, rate, ..Default::default() });
            }
            strings.push(HarpString {
                value: d.string_value[j],
                modes: d.string_modes[j].clone(),
                damper: 0.0,
                damping: 0.0,
                held: false,
                idle: false,
                gain: 1.0 - d.string_level[j],
                entries,
                state: vec![0.0; count * 2],
                x_prev: 0.0,
            });
        }
        let mut lanes = [0u32; 3];
        let mut modes = Vec::with_capacity(n);
        for i in 0..n {
            let g = d.group[i];
            if g > 2 {
                return Err(Error::Description("mode group above 2"));
            }
            let lane = lanes[g as usize];
            lanes[g as usize] += 1;
            modes.push(HarpMode {
                freq: d.freq[i],
                rate_a: d.rate_a[i],
                rate_span: d.rate_b[i] - d.rate_a[i],
                amp_cos: (d.amplitude[i] * d.amplitude_scale) * d.phase[i].cos(),
                amp_sin: (d.amplitude_scale * d.amplitude[i]) * d.phase[i].sin(),
                sin_w: d.sin_cos[i].0,
                cos_w: d.sin_cos[i].1,
                max_step: d.rate_step * d.rate_a[i] * d.update_frames as f32 * dt,
                rate: d.rate_a[i],
                damping: 0.0,
                applied: None,
                held: false,
                group: g,
                bank: 0,
                lane,
                strings: d.mode_strings[i].clone(),
            });
        }
        // Sort indices by frequency (std::sort; equal frequencies may
        // order differently).
        let mut sorted: Vec<u32> = (0..n as u32).collect();
        sorted.sort_by(|a, b| modes[*a as usize].freq.total_cmp(&modes[*b as usize].freq));
        if lanes[2] as usize != n - d.group2_start.min(n) {
            return Err(Error::Assertion("usnp.cc:0x334"));
        }
        // Each bus's modes in banks of at most BANK_MODES, so each bank is a
        // piece of work another thread can take.
        let mut banks = Vec::new();
        let mut first = [0usize; 3];
        for (bus, &count) in lanes.iter().enumerate() {
            first[bus] = banks.len();
            let count = count as usize;
            for start in (0..count).step_by(BANK_MODES) {
                banks.push(NetworkBank { bus, bank: ResonatorBank::new((count - start).min(BANK_MODES)) });
            }
        }
        for m in &mut modes {
            let lane = m.lane as usize;
            m.bank = (first[m.group as usize] + lane / BANK_MODES) as u32;
            m.lane = (lane % BANK_MODES) as u32;
        }
        Ok(Self {
            strings,
            string_mode_count: d.string_mode_count,
            dt,
            modes,
            stages: Stages::all(n),
            banks,
            floor: 0.0,
        })
    }

    /// Per-key damper positions and flags; `curve` maps a damper position
    /// to a damping (a model curve).
    ///
    /// # Errors
    ///
    /// [`Error::Assertion`] when `values` does not hold one position per string, or `flags`
    /// holds fewer.
    pub fn update_dampers(&mut self, values: &[f32], flags: &[bool], curve: &Curve) -> Result<(), Error> {
        if values.len() != self.strings.len() || flags.len() < self.strings.len() {
            return Err(Error::Assertion("usnp.cc:0x395"));
        }
        for (j, s) in self.strings.iter_mut().enumerate() {
            if values[j] != s.damper || flags[j] != s.held {
                s.damper = values[j];
                s.damping = curve.at_divided(values[j], Boundary::Clamp);
                s.held = flags[j];
                for &m in &s.modes {
                    self.stages.mark_damping(m as usize);
                }
            }
        }
        Ok(())
    }

    /// Pedal-driven floor for the string modes, then
    /// [`update_coefficients`](Self::update_coefficients) when any mode waits.
    pub fn set_floor(&mut self, x: f32, curve: &Curve) {
        let f = curve.at_divided(x, Boundary::Clamp);
        if f != self.floor {
            self.floor = f;
            for i in 0..self.string_mode_count.min(self.modes.len()) {
                self.stages.mark_coefficients(i);
            }
        }
        if self.stages.pending() {
            self.update_coefficients();
        }
    }

    /// A mode's damping is the largest weighted damping of its
    /// strings (NaN skipped) capped at 1; the rate moves to fma(g, span,
    /// rate_a) when g changed by more than 0.001 (in double; NaN skips).
    /// A rise larger than the mode's step is cut to the step, and the mode
    /// waits for its coefficients again at the same damping.
    pub fn update_coefficients(&mut self) {
        if self.stages.damping {
            for i in 0..self.modes.len() {
                if self.stages.stage[i] != Stage::NeedsDamping {
                    continue;
                }
                let mut held = false;
                let mut g = 1.0;
                if i < self.string_mode_count {
                    let mut acc = 0.0f32;
                    held = true;
                    for &(s, w) in &self.modes[i].strings {
                        let st = &self.strings[s as usize];
                        let v = st.damping * w;
                        held = held && st.held;
                        acc = if acc < v { v } else { acc };
                    }
                    g = if acc > 1.0 { 1.0 } else { acc };
                }
                self.modes[i].damping = g;
                self.modes[i].held = held;
                self.stages.stage[i] = Stage::NeedsCoefficients;
                self.stages.coefficients = true;
            }
            self.stages.damping = false;
        }
        if !self.stages.coefficients {
            return;
        }
        let mut requeued = false;
        for i in 0..self.modes.len() {
            if self.stages.stage[i] != Stage::NeedsCoefficients {
                continue;
            }
            self.stages.stage[i] = Stage::Current;
            let m = &mut self.modes[i];
            let g = if m.held {
                m.damping
            } else if self.floor > m.damping {
                self.floor
            } else {
                m.damping
            };
            if m.applied.is_some_and(|a| !((((g - a).abs()) as f64) > APPLY_THRESHOLD)) {
                continue;
            }
            m.applied = Some(g);
            let mut v = g.mul_add(m.rate_span, m.rate_a);
            if v - m.rate > m.max_step {
                m.applied = None;
                self.stages.stage[i] = Stage::NeedsCoefficients;
                requeued = true;
                v = m.rate + m.max_step;
            }
            m.rate = v;
            let (b1, c1, r2) = rate_coefficients(self.dt, v, m);
            let (bank, lane, b0) = (m.bank as usize, m.lane as usize, m.amp_sin);
            self.banks[bank].bank.set_mode(lane, b0, b1, c1, r2);
        }
        self.stages.coefficients = requeued;
    }

    /// Adds every bank's response to its bus into `out`.
    pub fn process(&mut self, inputs: [&[f32]; 3], out: &mut [f32]) {
        for b in &mut self.banks {
            b.bank.process(inputs[b.bus], out);
        }
    }

    /// Subtracts key `j`'s own response to its sympathetic send (`None`
    /// once consumed) from the harp output, and keeps it ringing until it is idle.
    ///
    /// # Errors
    ///
    /// [`Error::BlockLength`] when the output is empty or not a multiple of 4 long.
    /// [`Error::LengthMismatch`] when the input is shorter than the output.
    /// [`Error::Description`] when there is no string `j`.
    pub fn key_self_cancel(&mut self, j: usize, input: Option<&[f32]>, out: &mut [f32]) -> Result<(), Error> {
        let n = out.len();
        if n == 0 || !n.is_multiple_of(4) {
            return Err(Error::BlockLength(n));
        }
        if let Some(x) = input
            && x.len() < n
        {
            return Err(Error::LengthMismatch { input: x.len(), output: n });
        }
        let dt = self.dt;
        let s = self.strings.get_mut(j).ok_or(Error::Description("string index out of range"))?;
        if s.entries.is_empty() || (input.is_none() && s.idle) || s.gain == 0.0 {
            return Ok(());
        }
        if input.is_none() && max_magnitude(&s.state) < KEY_IDLE_LEVEL {
            s.idle = true;
            return Ok(());
        }
        if s.idle && input.is_some() {
            s.state.fill(0.0);
        }
        for e in &mut s.entries {
            let m = &self.modes[e.mode as usize];
            if m.rate != e.rate {
                e.rate = m.rate;
                let (b1, c1, r2) = rate_coefficients(dt, m.rate, m);
                e.b0 = m.amp_sin;
                e.b1 = b1;
                e.c1 = c1;
                e.r2 = r2;
            }
        }
        s.idle = false;
        let g = s.gain;
        let count = s.entries.len();
        let mut base = 0;
        while base < count {
            let (mut b0, mut b1, mut a1, mut a2, mut y1, mut y2) =
                ([0f32; 4], [0f32; 4], [0f32; 4], [0f32; 4], [0f32; 4], [0f32; 4]);
            for l in 0..4.min(count - base) {
                let e = &s.entries[base + l];
                b0[l] = g * e.b0;
                b1[l] = g * e.b1;
                a1[l] = -e.c1;
                a2[l] = -e.r2;
                y1[l] = s.state[2 * (base + l)];
                y2[l] = s.state[2 * (base + l) + 1];
                if ((y2[l].abs() + y1[l].abs()) as f64) < KEY_STATE_FLOOR {
                    y1[l] = 0.0;
                    y2[l] = 0.0;
                }
            }
            let mut t = [[0f32; 4]; 4];
            let mut xp = s.x_prev;
            let mut p = 0;
            while p < n {
                for l in 0..4 {
                    if let Some(x) = input {
                        let (x0, x1, x2, x3) = (x[p], x[p + 1], x[p + 2], x[p + 3]);
                        let (b0, b1, a1, a2) = (b0[l], b1[l], a1[l], a2[l]);
                        t[0][l] = a2.mul_add(y2[l], a1.mul_add(y1[l], b1.mul_add(xp, b0 * x0)));
                        t[1][l] = a2.mul_add(y1[l], a1.mul_add(t[0][l], b1.mul_add(x0, b0 * x1)));
                        t[2][l] = a2.mul_add(t[0][l], a1.mul_add(t[1][l], b1.mul_add(x1, b0 * x2)));
                        t[3][l] = a2.mul_add(t[1][l], a1.mul_add(t[2][l], b1.mul_add(x2, b0 * x3)));
                    } else {
                        let (a1, a2) = (a1[l], a2[l]);
                        t[0][l] = a1.mul_add(y1[l], a2 * y2[l]);
                        t[1][l] = a2.mul_add(y1[l], a1 * t[0][l]);
                        t[2][l] = a2.mul_add(t[0][l], a1 * t[1][l]);
                        t[3][l] = a2.mul_add(t[1][l], a1 * t[2][l]);
                    }
                    y1[l] = t[3][l];
                    y2[l] = t[2][l];
                }
                for k in 0..4 {
                    let h = (t[k][0] + t[k][2]) + (t[k][1] + t[k][3]);
                    out[p + k] -= h;
                }
                if let Some(x) = input {
                    xp = x[p + 3];
                }
                p += 4;
            }
            for l in 0..4.min(count - base) {
                s.state[2 * (base + l)] = y1[l];
                s.state[2 * (base + l) + 1] = y2[l];
            }
            base += 4;
        }
        s.x_prev = match input {
            Some(x) => x[n - 1],
            None => 0.0,
        };
        Ok(())
    }
}

/// max |v| (0 for an empty buffer); any NaN makes it NaN.
fn max_magnitude(v: &[f32]) -> f32 {
    if v.iter().any(|x| x.is_nan()) {
        return f32::NAN;
    }
    let (hi, lo) = v.iter().fold((0.0f32, 0.0f32), |(h, l), &x| (h.max(x), l.min(x)));
    hi.max(0.0 - lo)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_mode(group: u8) -> HarpDescription {
        let sr = 48000.0f32;
        let w = 2.0 * std::f32::consts::PI * 440.0 / sr;
        HarpDescription {
            freq: vec![440.0],
            amplitude: vec![1.0],
            phase: vec![std::f32::consts::FRAC_PI_2],
            rate_a: vec![2.0],
            rate_b: vec![20.0],
            sin_cos: vec![(w.sin(), w.cos())],
            group: vec![group],
            string_value: vec![1.0],
            string_modes: vec![vec![0]],
            mode_strings: vec![vec![(0, 1.0)]],
            string_level: vec![0.0],
            string_entries: vec![1],
            mode_string_count: vec![1],
            string_mode_count: 1,
            group2_start: if group == 2 { 0 } else { 1 },
            update_frames: 64,
            sample_rate: sr,
            rate_step: 10.0,
            amplitude_scale: 1.0,
            is_guitar: false,
        }
    }

    #[test]
    fn damper_drives_rate_with_rate_limit() {
        let d = one_mode(0);
        let mut h = HarpNetwork::new(&d).unwrap();
        let curve = Curve::new(vec![0.0, 1.0], vec![0.0, 1.0]).unwrap();
        // fully damped key: g = 1 -> target rate 20, limited to 2 + step per update
        h.update_dampers(&[1.0], &[false], &curve).unwrap();
        h.update_coefficients();
        let step = d.rate_step * 2.0 * 64.0 / 48000.0;
        assert_eq!(h.modes[0].rate, 2.0 + step);
        assert_eq!(h.modes[0].applied, None);
        // later updates keep approaching the target
        for _ in 0..100_000 {
            h.update_coefficients();
        }
        assert_eq!(h.modes[0].rate, 20.0);
        assert_eq!(h.modes[0].applied, Some(1.0));
    }

    #[test]
    fn self_cancel_removes_the_keys_own_response() {
        let d = one_mode(0);
        let mut h = HarpNetwork::new(&d).unwrap();
        let curve = Curve::new(vec![0.0, 1.0], vec![0.0, 1.0]).unwrap();
        h.update_dampers(&[0.5], &[false], &curve).unwrap();
        for _ in 0..1000 {
            h.update_coefficients();
        }
        let mut x = vec![0.0f32; 64];
        x[0] = 1.0;
        let mut out = vec![0.0f32; 64];
        let z = vec![0.0f32; 64];
        h.process([&x, &z, &z], &mut out);
        assert!(out.iter().any(|v| v.abs() > 1e-3));
        h.key_self_cancel(0, Some(&x), &mut out).unwrap();
        // gain 1 - level 0 = 1: the key's own mode cancels to rounding
        assert!(out.iter().all(|v| v.abs() < 1e-5), "{out:?}");
    }
}
