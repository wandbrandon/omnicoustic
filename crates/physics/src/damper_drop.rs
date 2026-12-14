//! The damper drop of the electric pianos: when a key's damper falls, a
//! second modal bank built from the strike's own modes rings once into the
//! voice's noise buffer.
//!
//! Two setups. Rows (model kind 1 or 5): the merged table's extra-partial
//! rows, frequency times a model scale, damping plus 10.36 / (time scale ·
//! damping time), amplitude and phase as they are. Single (kind 3 with the
//! single-mode flag): one mode at 1000 · frequency scale Hz, damping
//! 90 f / (80 · time scale), amplitude 1, phase 0.
//!
//! At the trigger every amplitude is scaled by G = A · exp(−d · held / fs):
//! A = strike level · damper level · volume, times exp(−level term) for the
//! rows; d = the merged table's reference-row damping (component 0), half of
//! it for the single mode. The generator then starts as a voice's does:
//! modes kept with amplitude limits 3, the initial state current =
//! r·a·sin(p + ω), and its output times the onset window over key · 0.3/21
//! periods (0.2/21 for the single mode) of the first row's mean frequency,
//! squared when the key's window is squared.
//!
//! Checked against the arm64 trial (MKII Basic Mono, C4 staccato): with the
//! trial's own arrays, this bank, gain and window give its buffer to 8e-5.

use crate::coefficients::{AmplitudeLimit, PreparedMode, decay_group, emit_mode, floor_cosine, select_modes};
use crate::excitation::{free_initial_state, sincos};
use crate::lifecycle::OnsetEnvelope;
use crate::mode_bank::ModeBank;

/// The two setups.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// The extra-partial rows: frequency scale and the damping added to
    /// every mode, 10.36 / (time scale · damping time).
    Rows { frequency_scale: f32, extra_damping: f32 },
    /// One mode at `frequency` Hz with `damping` 1/s.
    Single { frequency: f32, damping: f32 },
}

/// The per-key part, fixed for every strike of the key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyDrop {
    pub(crate) kind: Kind,
    /// The onset window's length in periods.
    pub(crate) periods: f32,
    /// The window is squared.
    pub(crate) square: bool,
    /// A without the strike's level gain: damper level · volume (· exp(−level
    /// term) for the rows).
    pub(crate) level: f32,
}

impl KeyDrop {
    /// `electric_piano` (the pickup electric pianos) selects the row setup and
    /// `clavinet_pickup` (the Clavinet with its pickup word set) the single
    /// one; `frequency_scale` and
    /// `time_scale` are model constants, `damping_time` is in seconds, `key`
    /// the key number and `hammer_tine_noise_nepers` the level term. `None` when neither
    /// setup applies.
    #[expect(
        clippy::too_many_arguments,
        reason = "the routine's inputs, passed one by one as the trial's routine takes them"
    )]
    pub fn new(
        electric_piano: bool,
        clavinet_pickup: bool,
        frequency_scale: f32,
        time_scale: f32,
        damping_time: f32,
        key: f32,
        square: bool,
        damper_level: f32,
        volume: f32,
        hammer_tine_noise_nepers: f32,
    ) -> Option<Self> {
        if electric_piano {
            Some(KeyDrop {
                kind: Kind::Rows { frequency_scale, extra_damping: 10.36 / (time_scale * damping_time) },
                periods: (key * 0.3) / 21.0,
                square,
                level: damper_level * volume * (-hammer_tine_noise_nepers).exp(),
            })
        } else if clavinet_pickup {
            let frequency = frequency_scale * 1000.0;
            if frequency == 0.0 {
                return None;
            }
            Some(KeyDrop {
                kind: Kind::Single { frequency, damping: 90.0 / (((time_scale * 4.0) / frequency) * 20.0) },
                periods: (key * 0.2) / 21.0,
                square,
                level: damper_level * volume,
            })
        } else {
            None
        }
    }

    /// The strike's bank: `modes` is the merged table (rows × `components`,
    /// each [Hz, 1/s, amplitude, phase]) after the phase variation,
    /// `extra` its extra-partial rows, `reference_row` the table's
    /// reference row and `level_gain` the voice's level. `None` for the rows setup without extra partials.
    pub fn at_strike(
        &self,
        modes: &[[f32; 4]],
        components: usize,
        extra: std::ops::Range<usize>,
        reference_row: usize,
        level_gain: f32,
    ) -> Option<DamperDrop> {
        let reference = modes.get(reference_row * components).map_or(0.0, |m| m[1]);
        match self.kind {
            Kind::Rows { frequency_scale, extra_damping } => {
                if extra.is_empty() || components == 0 {
                    return None;
                }
                let rows = &modes[extra.start * components..(extra.end * components).min(modes.len())];
                Some(DamperDrop {
                    modes: rows.iter().map(|m| [m[0] * frequency_scale, m[1] + extra_damping, m[2], m[3]]).collect(),
                    components,
                    periods: self.periods,
                    square: self.square,
                    gain: level_gain * self.level,
                    decay: reference,
                })
            }
            Kind::Single { frequency, damping } => Some(DamperDrop {
                modes: vec![[frequency, damping, 1.0, 0.0]],
                components: 1,
                periods: self.periods,
                square: self.square,
                gain: level_gain * self.level,
                decay: reference * 0.5,
            }),
        }
    }
}

/// One strike's damper-drop bank, before the trigger.
#[derive(Debug, Clone, PartialEq)]
pub struct DamperDrop {
    /// Row-major rows × `components`: [Hz, 1/s, amplitude, phase].
    pub modes: Vec<[f32; 4]>,
    pub components: usize,
    pub periods: f32,
    pub square: bool,
    /// G = `gain` · exp(−`decay` · held / fs).
    pub gain: f32,
    pub decay: f32,
}

/// A triggered bank.
#[derive(Debug, Clone)]
pub struct Running {
    feedback: Vec<f32>,
    excitation: Vec<f32>,
    old: Vec<f32>,
    current: Vec<f32>,
    onset: OnsetEnvelope,
    buf: Vec<f32>,
}

impl DamperDrop {
    /// The trigger after `held` samples of the note: `None` when no mode
    /// survives the selection.
    pub fn start(&self, held: f32, sample_rate: f32) -> Option<Running> {
        let g = self.gain * (-(self.decay * (held / sample_rate))).exp();
        let rows = self.modes.len() / self.components.max(1);
        if rows == 0 {
            return None;
        }
        let column = |i: usize| self.modes.iter().map(|m| m[i]).collect::<Vec<f32>>();
        let amplitude: Vec<f32> = self.modes.iter().map(|m| m[2] * g).collect();
        let limits = AmplitudeLimit::Deep.limits();
        let log2_cut = dsp::math::log2_positive(limits.1).ok()?;
        let kept = select_modes(
            &column(0),
            &column(1),
            &amplitude,
            self.components,
            rows,
            rows,
            1,
            0.0,
            sample_rate,
            limits,
            log2_cut,
        );
        let kept = kept.into_iter().next().unwrap_or_default();
        if kept.is_empty() {
            return None;
        }
        let dt = 1.0 / sample_rate;
        let neg_dt = -dt;
        let mut decays = Vec::with_capacity(kept.len());
        for group in kept.chunks(8) {
            let mut damping = [0f32; 8];
            for (lane, &i) in group.iter().enumerate() {
                damping[lane] = self.modes[i][1];
            }
            decays.extend_from_slice(&decay_group(neg_dt, &damping)[..group.len()]);
        }
        let mut r = Running {
            feedback: Vec::with_capacity(kept.len() * 2),
            excitation: Vec::with_capacity(kept.len() * 2),
            old: Vec::with_capacity(kept.len()),
            current: Vec::with_capacity(kept.len()),
            onset: OnsetEnvelope::new(
                self.periods,
                {
                    let row = &self.modes[..self.components.min(self.modes.len())];
                    row.iter().map(|m| m[0]).sum::<f32>() / row.len() as f32
                },
                sample_rate,
                self.square,
            ),
            buf: Vec::new(),
        };
        for (&i, decay) in kept.iter().zip(decays) {
            let [f, _, _, p] = self.modes[i];
            let omega = dt * std::f32::consts::TAU * f;
            let (sin_omega, cos_omega) = sincos(omega);
            let state = free_initial_state(amplitude[i], omega, p);
            let c = emit_mode(
                PreparedMode { decay, cos_omega: floor_cosine(cos_omega), drive_cos: 0.0, sin_omega, drive_sin: 0.0 },
                crate::coefficients::Layout::Standard,
                crate::coefficients::Drive::Free,
            );
            r.feedback.extend_from_slice(&c.feedback);
            r.excitation.extend_from_slice(&c.excitation);
            r.old.push(state.old);
            r.current.push(state.current * decay);
        }
        Some(r)
    }
}

impl Running {
    /// Adds the next `out.len()` samples into `out`.
    pub fn render_add(&mut self, out: &mut [f32]) -> bool {
        let n = self.old.len();
        self.buf.resize(out.len(), 0.0);
        let mut bank = ModeBank {
            feedback: &self.feedback,
            excitation: &self.excitation,
            old: &mut self.old,
            current: &mut self.current,
            layout_shift: 0,
        };
        if bank.render_free(0..n, &mut self.buf).is_err() {
            return false;
        }
        for (o, b) in out.iter_mut().zip(&self.buf) {
            *o += *b * self.onset.next();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The arm64 trial's bank at the trigger (MKII Basic Mono, C4 staccato,
    /// held 7232 samples) and the first samples of its buffer.
    #[test]
    fn mkii_c4_matches_the_trial() {
        let f = [262.72006, 262.72006, 341.53607, 341.53607, 1928.36523, 1928.36523, 2198.33643, 2198.33643];
        let d = [24.72867, 24.72867, 28.71039, 28.71039, 49.47438, 49.47438, 60.36164, 60.36164];
        let a = [0.01033, 0.01033, 0.01178, 0.01178, 0.00119, 0.00119, 0.00011, 0.00011];
        let p = [-0.00234, 0.02621, 0.02544, -0.0041, 0.0001, 0.01453, -0.01173, -0.01382];
        let drop = DamperDrop {
            modes: (0..8).map(|i| [f[i], d[i], a[i], p[i]]).collect(),
            components: 2,
            periods: 0.857_142_9,
            square: false,
            gain: 0.325_009_55,
            decay: 0.568_816_5,
        };
        let mut r = drop.start(7232.0, 48000.0).expect("modes survive");
        let mut out = vec![0f32; 256];
        assert!(r.render_add(&mut out));
        // The trial's first samples (only the first four rows of its 14 are
        // used here, which carry nearly all of the level at the start).
        let trial = [3.228_37e-7, 6.817_68e-6, 2.419_63e-5, 5.366_20e-5];
        for (o, t) in out.iter().zip(trial) {
            assert!((o - t).abs() < 0.03 * t.abs() + 1e-8, "{o} vs {t}");
        }
        let peak = out.iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak > 3e-3 && peak < 1.2e-2, "peak {peak}");
    }

    #[test]
    fn setups_follow_the_model_kind() {
        let rows = KeyDrop::new(true, false, 1.005, 3.0, 0.15, 60.0, false, 1.0, 1.0, 0.0).unwrap();
        assert!(matches!(rows.kind, Kind::Rows { .. }));
        assert!((rows.periods - 60.0 * 0.3 / 21.0).abs() < 1e-6);
        let single = KeyDrop::new(false, true, 1.0, 1.0, 0.15, 60.0, false, 1.0, 1.0, 0.0).unwrap();
        match single.kind {
            Kind::Single { frequency, damping } => assert!(frequency == 1000.0 && (damping - 1125.0).abs() < 1e-3),
            k => panic!("{k:?}"),
        }
        assert!(KeyDrop::new(false, false, 1.0, 1.0, 0.15, 60.0, false, 1.0, 1.0, 0.0).is_none());
    }
}
