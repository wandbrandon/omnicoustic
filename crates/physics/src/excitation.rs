//! Note-on excitation: how a voice's resonator bank is set ringing.
//!
//! - Note-on selects the mode: noise when the note-on noise argument is
//!   set, else sampled when the instrument has a sampled excitation, else
//!   initial state. The K2 has one, from its type-7 sample.
//! - Each block's excitation chunk is filled by mode: noise runs a noise
//!   generator (not translated), sampled reads the instrument's waveform
//!   (the voice's drive), initial state none.
//! - The bank is driven only for noise and sampled. Otherwise it runs free
//!   and the strike is the initial resonator state: [`free_initial_state`].
//!
//! There is no per-sample hammer force law on these paths; hammer character
//! reaches the bank through the per-mode amplitude and phase.

/// Excitation selected at note-on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Free bank, initial state only.
    InitialState = 0,
    /// Driven bank, impulse plus scaled instrument waveform.
    Sampled = 1,
    /// Driven bank, banded noise (not translated).
    Noise = 2,
}

impl Mode {
    /// Without noise: sampled when there is a sampled waveform, else the
    /// free bank's initial state.
    pub fn without_noise(has_sampled_waveform: bool) -> Self {
        if has_sampled_waveform { Mode::Sampled } else { Mode::InitialState }
    }

    /// Whether the bank is driven rather than free.
    pub fn drives_bank(self) -> bool {
        self != Mode::InitialState
    }
}

/// `(sin x, cos x)` as the trial computes them: x reduced to r = |x| − k·π/2,
/// k the nearest whole number of quarter turns (π/2 in three parts, so r
/// stays exact), then the short Taylor-like polynomials
///   sin r ≈ r + r³·(−1/6 + r²·(1/120 − r²/5040)),
///   cos r ≈ 1 − r²/2 + r⁴·(1/24 + r²·(−1/720 + r²/40320)),
/// with fitted coefficients, and the quadrant picking which is which.
/// Kept instead of `f32::sin_cos`: for the tiny per-sample angle of a low
/// string, cos ω sits next to 1, where one float step is 3·10⁻⁴ of the
/// frequency, and std's cosine lands a step away often enough for a
/// long-ringing string to drift from the trial (J. Broadwood under the
/// pedal: 0.02 → 0.54 audible).
pub fn sincos(x: f32) -> (f32, f32) {
    // π/2 = 2·(0.78515625 + 0.00024187565 + 3.774895e-8).
    const QUARTER_PI_PARTS: [f32; 3] = [0.78515625, 0.00024187565, 3.774895e-8];
    let ax = x.abs();
    // The nearest quarter turn at or above: |x| in eighths of a turn
    // (4/π), halved and rounded up.
    let k = ((ax * (4.0 / std::f32::consts::PI)) as u32).div_ceil(2);
    let two_k = (2 * k) as f32;
    let r = QUARTER_PI_PARTS.iter().fold(ax, |r, part| two_k.mul_add(-part, r));
    let z = r * r;
    let sin_r = r.mul_add(z * z.mul_add(z.mul_add(-0.00019515296, 0.008332161), -0.16666655), r);
    let cos_r = z.mul_add(z * z.mul_add(z.mul_add(2.4433157e-5, -0.0013887316), 0.041666646), z * -0.5) + 1.0;
    let (sin, cos) = match k % 4 {
        0 => (sin_r, cos_r),
        1 => (cos_r, -sin_r),
        2 => (-sin_r, -cos_r),
        _ => (-cos_r, sin_r),
    };
    // sin is odd, cos even.
    (if x < 0.0 { -sin } else { sin }, cos)
}

/// Free-bank note-on state for one mode: a², sin φ·a and
/// fma(sin φ, cos ω, cos φ·sin ω)·a. `amplitude` is the mode's amplitude
/// before it is replaced by the decay, `omega` the angle per sample and
/// `phase` φ.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InitialState {
    /// Amplitude squared.
    pub(crate) energy: f32,
    /// Summed into the output before each update.
    pub old: f32,
    /// The state after the first step.
    pub current: f32,
}

pub fn free_initial_state(amplitude: f32, omega: f32, phase: f32) -> InitialState {
    let (sin_omega, cos_omega) = sincos(omega);
    let (sin_phase, cos_phase) = sincos(phase);
    let energy = amplitude * amplitude;
    let old = amplitude * sin_phase;
    let current = sin_phase.mul_add(cos_omega, cos_phase * sin_omega) * amplitude;
    InitialState { energy, old, current }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::mode_bank::ModeBank;

    #[test]
    fn sincos_is_accurate_and_keeps_odd_even_symmetry() {
        for k in -20_000..=20_000 {
            let x = k as f32 * 0.000_9;
            let (s, c) = sincos(x);
            let (rs, rc) = (x as f64).sin_cos();
            assert!((s as f64 - rs).abs() < 2e-7, "sin {x}: {s} vs {rs}");
            assert!((c as f64 - rc).abs() < 2e-7, "cos {x}: {c} vs {rc}");
            let (ns, nc) = sincos(-x);
            assert_eq!(ns, -s, "{x}");
            assert_eq!(nc, c, "{x}");
        }
        assert_eq!(sincos(0.0), (0.0, 1.0));
    }

    #[test]
    fn zero_phase_initial_state_starts_a_sine_and_free_bank_continues_it() {
        let amplitude = 0.75f32;
        let omega = 0.0576f32;
        let state = free_initial_state(amplitude, omega, 0.);
        assert_eq!(state.energy, amplitude * amplitude);
        assert_eq!(state.old, 0.);
        assert_eq!(state.current, sincos(omega).0 * amplitude);

        // Undamped (r = 1) free bank: output n is the pre-update old state.
        let (_, c) = sincos(omega);
        let r = 1.0f32;
        let coefficients = crate::coefficients::emit_mode(
            crate::coefficients::PreparedMode { decay: r, cos_omega: c, drive_cos: 0., sin_omega: 0., drive_sin: 0. },
            crate::coefficients::Layout::Standard,
            crate::coefficients::Drive::Free,
        );
        let mut old = [state.old];
        let mut current = [state.current];
        let mut output = [0f32; 64];
        ModeBank {
            feedback: &coefficients.feedback,
            excitation: &coefficients.excitation,
            old: &mut old,
            current: &mut current,
            layout_shift: 0,
        }
        .render_free(0..1, &mut output)
        .unwrap();
        for (n, value) in output.iter().enumerate() {
            let expected = amplitude as f64 * (n as f64 * omega as f64).sin();
            assert!((*value as f64 - expected).abs() < 2e-5, "{n}: {value} {expected}");
        }
    }

    #[test]
    fn nonzero_phase_uses_angle_sum_operand_order() {
        let (a, w, p) = (1.5f32, 0.3f32, 0.4f32);
        let state = free_initial_state(a, w, p);
        let (sw, cw) = sincos(w);
        let (sp, cp) = sincos(p);
        assert_eq!(state.old, a * sp);
        assert_eq!(state.current, (sp * cw + cp * sw) * a);
        assert!((state.current - a * (w + p).sin()).abs() < 1e-6);
    }

    #[test]
    fn mode_selection_follows_note_on_priority() {
        assert_eq!(Mode::without_noise(true), Mode::Sampled);
        assert_eq!(Mode::without_noise(false), Mode::InitialState);
        assert!(!Mode::InitialState.drives_bank());
        assert!(Mode::Sampled.drives_bank() && Mode::Noise.drives_bank());
    }
}
