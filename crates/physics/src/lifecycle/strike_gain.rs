//! A strike's gain: the velocity response, the soft pedal, the celeste and
//! the onset delay.
use super::*;
use dsp::math::lerp;

/// Event kinds that go through a 129-point response table, built from the
/// preset Velocity / Note-Off / Sustain / Aftertouch curves and model
/// curves (`prepare::note::response_tables`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseKind {
    /// Event types 0 and 2 (note-on). 0 maps to 0 exactly.
    NoteOn,
    /// Event type 1 (note-off).
    NoteOff,
    /// Event type 3 (sustain pedal).
    Sustain,
    /// Event type 0x10 (polyphonic aftertouch).
    Aftertouch,
}

/// Table points per unit input.
pub const RESPONSE_TABLE_SCALE: f32 = 128.0;

/// 127/128, applied to note-on and note-off values.
pub const VELOCITY_RESPONSE_SCALE: f32 = 0.992_187_5;

/// 1/127, the note-off floor.
pub const MIN_RELEASE_VELOCITY: f32 = 0.007_874_016;

/// Clamp the input to [0, 1] (NaN passes), interpolate the
/// table at `x * 128` (fma), scale note-on / note-off values by 127/128,
/// floor note-off at 1/127, then clamp to [0, 1] ([−1, 1] for aftertouch)
/// with selects that keep NaN. (Event type 2 reads the note-on table
/// without the scale or the zero shortcut; it has no kind here.)
pub fn response(table: &[f32; 129], value: f32, kind: ResponseKind) -> f32 {
    if kind == ResponseKind::NoteOn && value == 0.0 {
        return value;
    }
    // An unordered compare takes the `le` branch, so NaN passes.
    let x = if value > 1.0 { 1.0 } else { value };
    let x = if value < 0.0 { 0.0 } else { x };
    let scaled = x * RESPONSE_TABLE_SCALE;
    let i = scaled as u32;
    let frac = scaled - i as f32;
    let j = if i + 1 < 129 { i + 1 } else { i };
    let y = lerp(table[i as usize], table[j as usize], frac);
    let s = y * VELOCITY_RESPONSE_SCALE;
    let y = match kind {
        ResponseKind::NoteOn => s,
        ResponseKind::NoteOff => {
            if s < MIN_RELEASE_VELOCITY {
                MIN_RELEASE_VELOCITY
            } else {
                s
            }
        }
        _ => y,
    };
    let lo = if kind == ResponseKind::Aftertouch { -1.0 } else { 0.0 };
    let y = if y < lo { lo } else { y };
    if y > 1.0 { 1.0 } else { y }
}

/// Strike value after the celeste divisor,
/// `v · (1 / fma(m, 2 / k − 2, 1))` with `k` = `celeste_strike_scale`,
/// `m = setting_b · fma(setting_a, (1 − c) − c, c)`, `c` = celeste, and
/// `setting_a` / `setting_b` pedal settings. Returns `None` for a zero
/// `celeste_strike_scale`.
pub fn celeste_strike(v: f32, celeste: f32, setting_a: f32, setting_b: f32, celeste_strike_scale: f32) -> Option<f32> {
    if celeste_strike_scale == 0.0 {
        return None;
    }
    let m = setting_b * setting_a.mul_add((1.0 - celeste) - celeste, celeste);
    Some(v * (1.0 / m.mul_add(2.0 / celeste_strike_scale + -2.0, 1.0)))
}

/// [`voice_gain_with`] with `shape` 0.
pub fn voice_gain(v: f32, pedals: &PedalState, gliss: f32, pinch_gain: f32, glissando_gain: f32) -> f32 {
    voice_gain_with(v, pedals, gliss, pinch_gain, glissando_gain, 0.0)
}

/// The voice's gain. `mix(a, x) = fma(a, x, 1 − a)`;
/// `gain = v · mix(pinch, `pinch_gain`) · mix(gliss, `glissando_gain`) ·
/// mix(mozart, 0.7659575)`, then with `t = fma(shape, (1 − thunder) −
/// thunder, thunder)` (`shape` a pedal setting) times
/// `mix(t, 1.3)` when t ≠ 0. `gliss` is the glissando pedal value, or an
/// instrument-specific replacement (caller's choice).
pub fn voice_gain_with(
    v: f32,
    pedals: &PedalState,
    gliss: f32,
    pinch_gain: f32,
    glissando_gain: f32,
    shape: f32,
) -> f32 {
    let mix = |a: f32, x: f32| a.mul_add(x, 1.0 - a);
    let mut g = v * mix(pedals.pinch_harmonic, pinch_gain);
    g *= mix(gliss, glissando_gain);
    g *= mix(pedals.mozart_rail, 0.7659575_f32);
    let t = shape.mul_add((1.0 - pedals.thunder) - pedals.thunder, pedals.thunder);
    if t != 0.0 {
        g *= t.mul_add(1.3_f32, 1.0 - t);
    }
    g
}
