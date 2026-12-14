//! Per-key hammer tables and their velocity lookup at note-on.
//!
//! Callers evaluate the model and preset curves at the key's pitch (clamp
//! mode 3) and pass the values; this module holds only the arithmetic.

use dsp::math::{lerp, maxss, minss};

/// The hardness shape. `s == 0` returns `h` unchanged; otherwise `s` is clamped to [-1, 1],
/// `y = clamp((s + 1) h, 0, 2)` and, unless `s < 0.5`, `y` is pulled
/// towards 2: fma(2(s − ½), 2 − y, y).
pub fn shape(h: f32, s: f32) -> f32 {
    if s == 0.0 {
        return h;
    }
    let sc = minss(1.0, maxss(-1.0, s));
    let y = minss(2.0, maxss(0.0, (sc + 1.0) * h));
    if 0.5 > sc {
        return y;
    }
    let d = sc + -0.5;
    (d + d).mul_add(2.0 - y, y)
}

/// Preset hammer controls at the key's pitch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HardnessControls {
    /// Preset hammer hardness at piano, mezzo and forte.
    pub piano: f32,
    pub mezzo: f32,
    pub forte: f32,
    /// Preset curves for each, at pitch.
    pub piano_curve: f32,
    pub mezzo_curve: f32,
    pub forte_curve: f32,
    /// Preset shape curve at pitch and shape scalar.
    pub shape_curve: f32,
    pub shape_scalar: f32,
}

/// Model curves at the key's pitch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HammerModel {
    /// Model multi-curve (five components).
    pub knots_a: [f32; 5],
    /// Five model curves.
    pub curves_a: [f32; 5],
    /// Five auxiliary model curves.
    pub aux_a: [f32; 5],
    /// Model multi-curve (five components).
    pub knots_b: [f32; 5],
    /// Five model curves.
    pub curves_b: [f32; 5],
    /// Five auxiliary model curves.
    pub aux_b: [f32; 5],
}

/// The per-note hammer tables, two sets of knots, hardness and auxiliary values.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HammerTables {
    pub(crate) knots_a: [f32; 5],
    pub(crate) hardness_a: [f32; 5],
    pub(crate) aux_a: [f32; 5],
    pub(crate) knots_b: [f32; 5],
    pub(crate) hardness_b: [f32; 5],
    pub(crate) aux_b: [f32; 5],
    /// Three random-modifier entries from the preset; `DEFAULT_MODIFIER`
    /// when it has none.
    pub modifiers: [[u32; 4]; 3],
}

pub const DEFAULT_MODIFIER: [u32; 4] = [0, 0x29a, 0x7149f2ca, 0x7149f2ca];

pub fn tables(model: &HammerModel, preset: &HardnessControls, modifiers: [[u32; 4]; 3]) -> HammerTables {
    let x = preset.shape_curve + preset.shape_scalar;
    let s = minss(1.0, maxss(-1.0, x));
    let hp = shape(preset.piano_curve * preset.piano, s);
    let hm = shape(preset.mezzo_curve * preset.mezzo, s);
    let hf = shape(preset.forte_curve * preset.forte, s);
    let scale = [hp, hp, hm, hf, hf];
    let mut hardness_a = [0f32; 5];
    let mut hardness_b = [0f32; 5];
    for i in 0..5 {
        hardness_a[i] = model.curves_a[i] * scale[i];
        hardness_b[i] = model.curves_b[i] * scale[i];
    }
    // Clamp (NaN kept).
    let hard = |v: f32| minss(2.0, maxss(0.0, v));
    let aux = |v: f32| minss(1.0, maxss(0.1, v));
    HammerTables {
        knots_a: model.knots_a,
        hardness_a: hardness_a.map(hard),
        aux_a: model.aux_a.map(aux),
        knots_b: model.knots_b,
        hardness_b: hardness_b.map(hard),
        aux_b: model.aux_b.map(aux),
        modifiers,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LookupError {
    /// Knots must be non-decreasing.
    #[error("knots decrease")]
    UnsortedKnots,
}

/// Note-on inputs of the lookup besides the table.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Strike {
    /// Strike gain; the interpolation abscissa.
    pub velocity: f32,
    /// With `k != 0` each point is divided by `(2/aux - 2) k + 1`.
    pub k: f32,
    /// Scales point 3 by 0.75 and points 4-5 by 0.8.
    pub flag: bool,
    /// The three draws of [`draw_factors`], or
    /// `None` when no entry is on (the step is skipped).
    pub modifier_factors: Option<[f32; 3]>,
}

/// The entries as random modifiers ({active, mode, lo, hi}; an
/// entry whose first word is 0 is off).
pub fn entry_modifiers(modifiers: &[[u32; 4]; 3]) -> [Option<crate::mode_preparation::RandomModifier>; 3] {
    modifiers.map(|m| {
        (m[0] != 0).then(|| crate::mode_preparation::RandomModifier {
            mode: crate::mode_preparation::variation_kind(m[1]),
            lo: f32::from_bits(m[2]),
            hi: f32::from_bits(m[3]),
        })
    })
}

/// The three factors drawn at each timbre call (the primary and the
/// secondary plane's), or `None` when every entry is
/// off (then nothing is drawn and the lookup skips the step).
pub fn draw_factors(modifiers: &[[u32; 4]; 3], random: &mut dsp::rng::Xorshift128) -> Option<[f32; 3]> {
    if !modifiers_active(modifiers) {
        return None;
    }
    Some(entry_modifiers(modifiers).map(|m| crate::mode_preparation::random_range(1.0, m, random)))
}

/// True when the lookup would apply the modifiers.
pub fn modifiers_active(modifiers: &[[u32; 4]; 3]) -> bool {
    modifiers.iter().any(|m| m[0] != 0)
}

/// The lookup for one set (`knots`, `values`, `aux`): each point times
/// 1/fma(k, 2/aux − 2, 1) (in float) when `k != 0`, points 3..5 scaled by
/// 0.75 / 0.8 / 0.8 with the flag, the modifier factors (clamped to
/// [0, 2], NaN kept), then fma(1 − w, p_i, w·p_{i+1}) at the velocity.
///
/// # Errors
///
/// [`LookupError::UnsortedKnots`] when the velocity knots decrease.
pub fn lookup(knots: &[f32; 5], values: &[f32; 5], aux: &[f32; 5], strike: &Strike) -> Result<f32, LookupError> {
    let mut p = [0f32; 5];
    for i in 0..5 {
        let mut v = values[i];
        if strike.k != 0.0 {
            v *= 1.0 / strike.k.mul_add(2.0 / aux[i] + -2.0, 1.0);
        }
        if strike.flag {
            if i == 2 {
                v *= 0.75;
            } else if i >= 3 {
                v *= 0.8;
            }
        }
        p[i] = v;
    }
    if let Some([f0, f1, f2]) = strike.modifier_factors {
        let c = |v: f32| minss(2.0, maxss(0.0, v));
        p = [c(f0 * p[0]), c(f0 * p[1]), c(f1 * p[2]), c(f2 * p[3]), c(f2 * p[4])];
    }
    if !knots.windows(2).all(|w| w[0] <= w[1]) {
        return Err(LookupError::UnsortedKnots);
    }
    let v = strike.velocity;
    if v <= knots[0] {
        return Ok(p[0]);
    }
    if v >= knots[4] {
        return Ok(p[4]);
    }
    let mut i = 0;
    while v > knots[i + 1] {
        i += 1;
    }
    let span = knots[i + 1] - knots[i];
    let w = if span == 0.0 { 1.0 } else { (v - knots[i]) / span };
    Ok(lerp(p[i], p[i + 1], w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_follows_the_assembly_branches() {
        assert_eq!(shape(0.7, 0.0), 0.7);
        assert_eq!(shape(0.7, -0.0), 0.7);
        assert_eq!(shape(0.8, 0.25), 1.25 * 0.8);
        assert_eq!(shape(0.8, -0.5), 0.5 * 0.8);
        assert_eq!(shape(0.8, -3.0), 0.0);
        assert_eq!(shape(1.5, 0.4), 2.0); // clamped to 2
        // s >= 0.5: y = 2(s - 0.5)(2 - y) + y.
        let y = 1.5f32 * 0.6;
        assert_eq!(shape(0.6, 0.5), y);
        assert_eq!(shape(0.6, 0.75), 0.5 * (2.0 - 1.75 * 0.6) + 1.75 * 0.6);
        assert_eq!(shape(0.6, 7.0), 2.0);
    }

    fn model() -> HammerModel {
        HammerModel {
            knots_a: [0.0, 0.28125, 0.5625, 0.84375, 1.0],
            curves_a: [0.432, 0.95, 0.6555, 0.5544, 0.67],
            aux_a: [1.0, 0.05, 2.0, 0.5, 1.0],
            knots_b: [0.0, 0.25, 0.5, 0.75, 1.0],
            curves_b: [3.0, 1.0, 1.0, 1.0, -1.0],
            aux_b: [1.0; 5],
        }
    }

    fn controls() -> HardnessControls {
        HardnessControls {
            piano: 0.3,
            mezzo: 0.8,
            forte: 1.6,
            piano_curve: 1.0,
            mezzo_curve: 1.0,
            forte_curve: 1.0,
            shape_curve: 0.0,
            shape_scalar: 0.0,
        }
    }

    #[test]
    fn tables_scale_by_piano_mezzo_forte_and_clamp() {
        let t = tables(&model(), &controls(), [DEFAULT_MODIFIER; 3]);
        assert_eq!(t.hardness_a, [0.432 * 0.3, 0.95 * 0.3, 0.6555 * 0.8, 0.5544 * 1.6, 0.67 * 1.6]);
        assert_eq!(t.hardness_b, [3.0 * 0.3, 0.3, 0.8, 1.6, 0.0]);
        assert_eq!(t.aux_a, [1.0, 0.1, 1.0, 0.5, 1.0]);
        assert_eq!(t.knots_a, model().knots_a);
        assert!(!modifiers_active(&t.modifiers));
        // The shape control reaches every factor.
        let mut c = controls();
        c.shape_curve = 0.3;
        c.shape_scalar = 0.2;
        let shaped = tables(&model(), &c, [DEFAULT_MODIFIER; 3]);
        assert_eq!(shaped.hardness_a[0], 0.432 * shape(0.3, 0.5));
    }

    #[test]
    fn lookup_interpolates_and_clamps_at_the_ends() {
        let knots = [0.0, 0.25, 0.5, 0.75, 1.0];
        let values = [1.0, 2.0, 4.0, 8.0, 16.0];
        let s = |velocity| Strike { velocity, k: 0.0, flag: false, modifier_factors: None };
        assert_eq!(lookup(&knots, &values, &[1.0; 5], &s(-1.0)), Ok(1.0));
        assert_eq!(lookup(&knots, &values, &[1.0; 5], &s(0.0)), Ok(1.0));
        assert_eq!(lookup(&knots, &values, &[1.0; 5], &s(0.375)), Ok(3.0));
        assert_eq!(lookup(&knots, &values, &[1.0; 5], &s(0.5)), Ok(4.0));
        assert_eq!(lookup(&knots, &values, &[1.0; 5], &s(1.0)), Ok(16.0));
        assert_eq!(lookup(&knots, &values, &[1.0; 5], &s(3.0)), Ok(16.0));
        assert_eq!(lookup(&[0.5, 0.5, 0.5, 0.5, 0.5], &values, &[1.0; 5], &s(0.5)), Ok(1.0));
        assert_eq!(lookup(&[0.0, 0.5, 0.2, 0.7, 1.0], &values, &[1.0; 5], &s(0.5)), Err(LookupError::UnsortedKnots));
    }

    #[test]
    fn lookup_applies_k_flag_and_modifiers_before_interpolating() {
        let knots = [0.0, 0.25, 0.5, 0.75, 1.0];
        let values = [1.0; 5];
        let aux = [1.0, 0.5, 0.5, 0.25, 0.25];
        let strike = Strike { velocity: 1.0, k: 0.5, flag: false, modifier_factors: None };
        // aux 0.25: (2/0.25 - 2) * 0.5 + 1 = 4.
        assert_eq!(lookup(&knots, &values, &aux, &strike), Ok(0.25));
        let strike = Strike { velocity: 0.5, k: 0.0, flag: true, modifier_factors: None };
        assert_eq!(lookup(&knots, &values, &aux, &strike), Ok(0.75));
        let strike = Strike { velocity: 1.0, k: 0.0, flag: true, modifier_factors: Some([1.0, 1.0, 3.0]) };
        assert_eq!(lookup(&knots, &values, &aux, &strike), Ok(2.0)); // 0.8 * 3 clamped to 2
    }
}
