//! The mode bank's coefficients: the per-mode decay (a fused polynomial for a small exponent,
//! else a vector exponential: [`dsp::math::exp_fitted`], or [`dsp::math::exp_fitted`] on a last odd
//! group), the feedback and drive pairs, the
//! retune of a bank's state, and the generator setup's mode selection.

/// One mode's prepared inputs to [`emit_mode`].
#[derive(Debug, Clone, Copy)]
pub struct PreparedMode {
    /// The decay r.
    pub decay: f32,
    /// cos ω.
    pub cos_omega: f32,
    /// a·cos φ for a driven mode.
    pub drive_cos: f32,
    /// sin ω.
    pub sin_omega: f32,
    /// a·sin φ for a driven mode.
    pub drive_sin: f32,
}

/// Coefficient pairs for one mode, before placement in packed model arrays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModeCoefficients {
    pub feedback: [f32; 2],
    pub excitation: [f32; 2],
}

/// The layout of a mode's feedback pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// `[((0 − r)·(1/c))·0.5, (c·r) + (c·r)]`, with an exact 1/c.
    Alternate,
    /// `[(0 − r)·r, (c + c)·r]`.
    Standard,
}

/// Whether a mode has a drive pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drive {
    /// `[e, fma(−e, c, a·s)·r]`.
    Driven,
    /// Zero.
    Free,
}
/// One mode's feedback and drive pairs: the standard layout
/// `[(0 − r)·r, (c + c)·r]`; the alternate one `[((0 − r)·(1/c))·0.5,
/// (c·r) + (c·r)]` with an exact 1/c; driven, `[e, fma(−e, c, a·s)·r]`,
/// else zero.
pub fn emit_mode(input: PreparedMode, layout: Layout, drive: Drive) -> ModeCoefficients {
    let (alternate, driven) = (layout == Layout::Alternate, drive == Drive::Driven);
    let r = input.decay;
    let c = input.cos_omega;
    let negative_r = 0.0f32 - r;
    let feedback = if alternate {
        let product = c * r;
        [(negative_r / c) * 0.5, product + product]
    } else {
        [negative_r * r, (c + c) * r]
    };
    let excitation = if driven {
        let e = input.drive_sin;
        [e, (-e).mul_add(c, input.drive_cos * input.sin_omega) * r]
    } else {
        [0.0f32; 2]
    };
    ModeCoefficients { feedback, excitation }
}

/// Per-mode decay r = e^x, x = (-dt)·damping, by a fourth-order
/// polynomial with each step fused. Returns `None` when |x| exceeds the 0.15 threshold, where the
/// builder switches to the exponential (it tests the max over a pair of
/// four-mode groups).
pub fn decay(neg_dt: f32, damping: f32) -> Option<f32> {
    let x = neg_dt * damping;
    if !(x.abs() <= 0.15_f32) {
        return None;
    }
    let p = x.mul_add(0.041710194_f32, 0.16683996_f32);
    let p = x.mul_add(p, 0.49999973_f32);
    let p = x.mul_add(p, 1.0);
    Some(x.mul_add(p, 1.0))
}

pub fn decay_group(neg_dt: f32, damping: &[f32; 8]) -> [f32; 8] {
    let x = damping.map(|d| neg_dt * d);
    let threshold = 0.15_f32;
    if x.iter().all(|v| v.abs() <= threshold) {
        damping.map(|d| decay(neg_dt, d).expect("lane within polynomial range"))
    } else {
        x.map(dsp::math::exp_fitted)
    }
}

/// The cosine floor: values with
/// |c| <= 1e-9 become exactly 1e-9.
pub fn floor_cosine(c: f32) -> f32 {
    let floor = 1.0e-9_f32;
    if c.abs() <= floor { floor } else { c }
}

/// One mode as the builder keeps it between calls: frequency, damping,
/// cos ω floored, 1/(sin ω + 1e-10) and the decay r.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ModeTuning {
    pub frequency: f32,
    /// The mode's own damping (1/s), before the damping scale and the
    /// damper's rate.
    pub damping: f32,
    pub cos: f32,
    pub inv_sin: f32,
    pub decay: f32,
}

/// Above 0.9π radians per sample a mode is damped at once
/// ([`ABOVE_MAX_DAMPING`] per second).
const MAX_FREE_OMEGA: f32 = 0.9 * std::f32::consts::PI;
const ABOVE_MAX_DAMPING: f32 = 1036.1633;
/// Keeps 1/sin ω finite at ω = 0.
const SIN_FLOOR: f32 = 1e-10;

impl ModeTuning {
    /// The mode at the angle step `step` (dt·2π·factor, with factor the
    /// frequency factor): ω = frequency·step, its sine and floored cosine,
    /// and above 0.9π per sample the damping becomes 1036.1633.
    /// Returns the mode (decay not yet set) and sin ω.
    pub fn at(frequency: f32, damping: f32, step: f32) -> (Self, f32) {
        let omega = frequency * step;
        let (sin, cos) = crate::excitation::sincos(omega);
        let damping = if omega <= MAX_FREE_OMEGA { damping } else { ABOVE_MAX_DAMPING };
        let inv_sin = dsp::math::coarse_reciprocal(sin + SIN_FLOOR);
        (ModeTuning { frequency, damping, cos: floor_cosine(cos), inv_sin, decay: 0.0 }, sin)
    }

    /// The feedback pair of the standard layout, `[-r², 2·cos·r]`.
    pub fn feedback(&self) -> [f32; 2] {
        emit_mode(
            PreparedMode { decay: self.decay, cos_omega: self.cos, drive_cos: 0., sin_omega: 0., drive_sin: 0. },
            crate::coefficients::Layout::Standard,
            crate::coefficients::Drive::Free,
        )
        .feedback
    }
}

/// Each mode's decay for damping × `scale` (a damping factor · max(1,
/// frequency factor): a raised frequency factor damps in proportion), the slice
/// being one plane: pairs of four-mode groups as [`decay_group`], a last
/// odd group through [`dsp::math::exp_fitted`] whatever its size.
pub fn set_decays(modes: &mut [ModeTuning], scale: f32, neg_dt: f32) {
    for group in modes.chunks_mut(8) {
        let mut damping = [0f32; 8];
        for (d, m) in damping.iter_mut().zip(group.iter()) {
            *d = m.damping * scale;
        }
        let decays = if group.len() <= 4 {
            damping.map(|d| dsp::math::exp_fitted(d * neg_dt))
        } else {
            decay_group(neg_dt, &damping)
        };
        for (m, r) in group.iter_mut().zip(decays) {
            m.decay = r;
        }
    }
}

/// When the frequency factor moved: each mode takes the new angle step, and its older state
/// is rewritten so the resonator's phasor carries on unchanged,
/// old' = (1/r)·(cur·cos' + sin'·((1/sin)·(r·old − cos·cur))) with the old
/// r, cos and 1/sin and the build's reciprocals; then the decays for the
/// new factor.
pub fn retune(modes: &mut [ModeTuning], old: &mut [f32], current: &[f32], step: f32, scale: f32, neg_dt: f32) {
    for ((m, old), &y) in modes.iter_mut().zip(old.iter_mut()).zip(current) {
        let (next, sin) = ModeTuning::at(m.frequency, m.damping, step);
        let x = (-m.cos).mul_add(y, m.decay * *old);
        *old = dsp::math::coarse_reciprocal(m.decay) * y.mul_add(next.cos, sin * (m.inv_sin * x));
        *m = ModeTuning { decay: m.decay, ..next };
    }
    set_decays(modes, scale, neg_dt);
}

/// On a driven bank, at the build and at every retune (in the Concert
/// Harp's C4 the second lane moves with each new factor, the first
/// stays): the input weight on the previous drive sample,
/// (a·cos φ·sin ω − a·sin φ·cos ω)·r as [`emit_mode`] forms it, for the
/// mode as [`retune`] left it at `step`. `a_cos` is a·cos φ, `a_sin` the
/// first lane a·sin φ.
pub fn drive_weight(mode: &ModeTuning, a_cos: f32, a_sin: f32, step: f32) -> f32 {
    let (sin, _) = crate::excitation::sincos(mode.frequency * step);
    emit_mode(
        PreparedMode { decay: mode.decay, cos_omega: mode.cos, drive_cos: a_cos, sin_omega: sin, drive_sin: a_sin },
        crate::coefficients::Layout::Standard,
        crate::coefficients::Drive::Driven,
    )
    .excitation[1]
}

/// The amplitude limits a generator keeps its modes above. The trial's
/// setup word has two more modes, (1e-6, 5e-5) and (1e-4, 1e-4), that no
/// instrument selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmplitudeLimit {
    /// 1e-6: the usual limit.
    Standard,
    /// 1e-9: blooming notes, and the spectrum-EQ electric pianos.
    Deep,
}

impl AmplitudeLimit {
    /// (floor, cut).
    pub fn limits(self) -> (f32, f32) {
        match self {
            AmplitudeLimit::Standard => (1.0e-6_f32, 1.0e-6_f32),
            AmplitudeLimit::Deep => (1.0e-9_f32, 1.0e-9_f32),
        }
    }
}

/// The modes one generator keeps, by plane, as indices into
/// the row-major `rows x components` table. With one plane every mode is a
/// candidate; with more, a mode's plane is its component, plus one from
/// `base_rows` on, wrapped by the plane count, and modes above
/// `plane_band` outside plane 0 fall back to plane 0. Within a plane the
/// table is walked component by component. A candidate is kept up to
/// 0.485·fs unless it is quiet after 64 samples, a·fma(−64/fs, damping, 1)
/// being at most `cut`, and either below `floor` or, damped at least
/// 1e-15, its decay to `cut` takes at most 64 samples: (exponent of a −
/// log2 cut)·(fs·ln 2/damping in double). (The builder keeps every mode
/// when a generator flag is set and asserts on a non-positive damping with
/// a nonzero amplitude; neither is ported.) `log2_cut` is the host `log2f`.
#[expect(
    clippy::too_many_arguments,
    reason = "the routine's inputs, passed one by one as the trial's routine takes them"
)]
pub fn select_modes(
    frequency: &[f32],
    damping: &[f32],
    amplitude: &[f32],
    components: usize,
    rows: usize,
    base_rows: usize,
    planes: usize,
    plane_band: f32,
    sample_rate: f32,
    (floor, cut): (f32, f32),
    log2_cut: f32,
) -> Vec<Vec<usize>> {
    let band = sample_rate * 0.485_f32;
    let per_sample = 64.0_f32 / sample_rate;
    (0..planes)
        .map(|plane| {
            let mut kept = Vec::new();
            for c in 0..components {
                for r in 0..rows {
                    let i = r * components + c;
                    let f = frequency[i];
                    if planes != 1 {
                        let group = c + usize::from(base_rows <= r);
                        let group = if group != 0 && plane_band < f { 0 } else { group % planes };
                        if group != plane {
                            continue;
                        }
                    }
                    if f > band {
                        continue;
                    }
                    let (d, a) = (damping[i], amplitude[i]);
                    if !(a * (-per_sample).mul_add(d, 1.0) > cut) {
                        let keep = if a < floor {
                            false
                        } else if d < 1.0e-15_f32 {
                            true
                        } else {
                            let exponent = libm::ilogbf(a);
                            (exponent as f32 - log2_cut)
                                * ((sample_rate as f64 * std::f64::consts::LN_2) / d as f64) as f32
                                > 64.0_f32
                        };
                        if !keep {
                            continue;
                        }
                    }
                    kept.push(i);
                }
            }
            kept
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retune_keeps_the_phasor() {
        // A mode retuned mid-ring continues as one sinusoid at the new
        // frequency with the amplitude it had.
        let (dt, f) = (1.0 / 48000.0f32, 41.05f32);
        let step = |k: f32| dt * std::f32::consts::TAU * k;
        let mut modes = [ModeTuning::at(f, 0.0, step(1.1)).0];
        set_decays(&mut modes, 1.0, -dt);
        let w = f * step(1.1);
        let (mut old, mut cur) = (0.3 * (0.4f32).sin(), 0.3 * (0.4 + w).sin());
        let phasor = |o: f32, c: f32, w: f32| ((o * o + c * c - 2.0 * o * c * w.cos()) / (w.sin() * w.sin())).sqrt();
        let before = phasor(old, cur, w);
        let mut o = [old];
        retune(&mut modes, &mut o, &[cur], step(1.0), 1.0, -dt);
        old = o[0];
        let [a, b] = modes[0].feedback();
        for _ in 0..1000 {
            let next = b * cur + a * old;
            (old, cur) = (cur, next);
        }
        let after = phasor(old, cur, f * step(1.0));
        assert!((after / before - 1.0).abs() < 1e-3, "{before} {after}");
    }

    fn input() -> PreparedMode {
        // Hand-computable arithmetic inputs, not an instrument preset.
        PreparedMode { decay: 0.5, cos_omega: 0.25, drive_cos: 2.0, sin_omega: 3.0, drive_sin: 4.0 }
    }

    #[test]
    fn standard_driven_emission() {
        assert_eq!(
            emit_mode(input(), crate::coefficients::Layout::Standard, crate::coefficients::Drive::Driven),
            ModeCoefficients { feedback: [-0.25, 0.25], excitation: [4.0, 2.5] }
        );
    }

    #[test]
    fn alternate_driven_emission() {
        assert_eq!(
            emit_mode(input(), crate::coefficients::Layout::Alternate, crate::coefficients::Drive::Driven),
            ModeCoefficients { feedback: [-1.0, 0.25], excitation: [4.0, 2.5] }
        );
    }

    #[test]
    fn undriven_does_not_read_excitation_operands() {
        let mut value = input();
        value.drive_cos = f32::NAN;
        value.sin_omega = f32::NAN;
        value.drive_sin = f32::NAN;
        for alternate in [false, true] {
            assert_eq!(
                emit_mode(
                    value,
                    if alternate {
                        crate::coefficients::Layout::Alternate
                    } else {
                        crate::coefficients::Layout::Standard
                    },
                    crate::coefficients::Drive::Free
                )
                .excitation
                .map(f32::to_bits),
                [0; 2]
            );
        }
    }

    #[test]
    fn alternate_division_is_not_clamped() {
        let mut value = input();
        value.cos_omega = 0.0;
        let coefficients = emit_mode(value, crate::coefficients::Layout::Alternate, crate::coefficients::Drive::Free);
        assert_eq!(coefficients.feedback[0], f32::NEG_INFINITY);
        assert_eq!(coefficients.feedback[1].to_bits(), 0);
    }

    #[test]
    fn decay_polynomial_matches_exp_and_hands_large_arguments_back() {
        for k in 0..=150 {
            let damping = k as f32 * 48.;
            let r = decay(-1. / 48_000., damping).unwrap();
            let expected = (-(damping as f64) / 48_000.).exp();
            assert!((r as f64 - expected).abs() < 1e-6, "{damping}: {r} {expected}");
        }
        assert_eq!(decay(-1. / 48_000., 0.), Some(1.0));
        assert!(decay(-0.2, 1.).is_none());
        assert!(decay(-1., f32::NAN).is_none());
    }

    #[test]
    fn cosine_floor_only_replaces_tiny_magnitudes() {
        assert_eq!(floor_cosine(0.), 1.0e-9_f32);
        assert_eq!(floor_cosine(-1e-10), 1.0e-9_f32);
        assert_eq!(floor_cosine(-0.5), -0.5);
        assert_eq!(floor_cosine(0.998), 0.998);
    }

    #[test]
    fn exp_is_accurate_and_saturates() {
        assert_eq!(dsp::math::exp_fitted(0.0), 1.0);
        for k in -800..=800 {
            let x = k as f32 * 0.1;
            let r = dsp::math::exp_fitted(x) as f64;
            let e = (x as f64).exp();
            assert!(((r - e) / e).abs() < 3e-7, "{x}: {r} {e}");
        }
        // Clamped at both ends: the top overflows to infinity, as the trial's
        // does, and the bottom gives at most the smallest subnormal.
        assert_eq!(dsp::math::exp_fitted(200.0), f32::INFINITY);
        assert!(dsp::math::exp_fitted(-200.0) < 1e-44);
    }

    #[test]
    fn decay_group_switches_all_lanes_on_the_largest_argument() {
        let neg_dt = -1. / 48_000.;
        let small = [48.0; 8];
        assert_eq!(decay_group(neg_dt, &small), [decay(neg_dt, 48.0).unwrap(); 8]);
        let mut mixed = small;
        mixed[7] = 48_000.0 * 0.2;
        let r = decay_group(neg_dt, &mixed);
        assert_eq!(r[0], dsp::math::exp_fitted(neg_dt * 48.0));
        assert_eq!(r[7], dsp::math::exp_fitted(neg_dt * mixed[7]));
        // Exactly at the 0.15 threshold the polynomial is still used.
        let edge = 0.15_f32;
        assert_eq!(decay_group(-1.0, &[edge, 0., 0., 0., 0., 0., 0., 0.])[0], decay(-1.0, edge).unwrap());
    }

    #[test]
    fn select_modes_splits_planes_and_drops_quiet_or_high_modes() {
        // Two components, three rows; row 2 is past the base rows.
        let frequency = [100., 110., 3000., 3100., 200., 210.];
        let damping = [1., 1., 1., 1., 1., 1.];
        let amplitude = [0.5, 0.5, 0.5, 0.5, 0.5, 0.5];
        let limits = AmplitudeLimit::Standard.limits();
        let log2_cut = limits.1.log2();
        let planes = select_modes(&frequency, &damping, &amplitude, 2, 3, 2, 3, 2500., 48_000., limits, log2_cut);
        // Component 0 base rows -> plane 0, its extra row -> 1; component 1
        // base rows -> 1 unless above 2500 Hz (plane 0), extra row -> 2.
        assert_eq!(planes, vec![vec![0, 2, 3], vec![4, 1], vec![5]]);
        // Above 0.485 fs, or quiet and gone within 64 samples: dropped.
        let gone = select_modes(&[30_000., 100.], &[1., 1e6], &[0.5, 1e-7], 1, 2, 2, 1, 0., 48_000., limits, log2_cut);
        assert_eq!(gone, vec![Vec::<usize>::new()]);
    }
}
