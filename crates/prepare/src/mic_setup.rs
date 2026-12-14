//! The preset's microphones as the engine places and mixes them.
use effects::microphones::Mic;
use library::preset::{Microphone, Microphones, OutputMode};
pub use physics::mic_model::MicModel;

pub fn model(m: &Microphone) -> MicModel {
    MicModel(m.model)
}

/// Mic delays are compensated: the Sound Recording mode with the switch on.
pub fn delays_compensated(setup: &Microphones) -> bool {
    setup.mode == OutputMode::SoundRecording && setup.delay_compensation
}

/// Mic levels are compensated: the Sound Recording mode with the switch on.
pub fn levels_compensated(setup: &Microphones) -> bool {
    setup.mode == OutputMode::SoundRecording && setup.level_compensation
}

/// Mic `i`'s position. The Binaural pair's ears sit on the head instead of
/// their stored positions: the centre plus ∓diameter/2 along (cos a, sin a,
/// 0), the left ear on the minus side.
pub fn position(setup: &Microphones, i: usize) -> [f32; 3] {
    let m = &setup.mics[i];
    if !model(m).is_ear() {
        return m.position;
    }
    let h = &setup.head;
    // ±half the spacing along the head's angle (degrees to radians in
    // double), fused onto the centre.
    let s = h.diameter_cm * 0.5 / 100.0;
    let s = if model(m) != MicModel::LEFT_EAR { s } else { -s };
    let a = (h.angle_deg as f64).to_radians() as f32;
    let mut p = h.position;
    let (sin, cos) = a.sin_cos();
    p[0] = s.mul_add(cos, p[0]);
    p[1] = s.mul_add(sin, p[1]);
    p
}

/// The mics as the mixer takes them, at their positions, with their sends.
pub fn mixer_mics(setup: &Microphones) -> Vec<Mic> {
    setup
        .mics
        .iter()
        .enumerate()
        .map(|(i, m)| Mic {
            on: m.on,
            position: position(setup, i),
            azimuth: m.azimuth,
            elevation: m.elevation,
            model: model(m),
            sends: m.sends.clone(),
        })
        .collect()
}
