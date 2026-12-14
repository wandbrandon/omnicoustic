//! The NFX (vibrato / tremolo) fields of one key, from the preset; see
//! `engine::nfx`.
use engine::nfx::NfxParams;
use library::preset::NoteEffects;
use library::{Boundary, Curve};

/// `None` when the preset sets neither a vibrato nor a tremolo for `pitch`.
pub(crate) fn nfx_params(nfx: &NoteEffects, pitch: f32) -> Option<NfxParams> {
    let curve = |c: &Curve| c.at(pitch, Boundary::Clamp).unwrap_or(0.0);
    let p = NfxParams {
        shape: nfx.lfo_shape,
        skew: nfx.lfo_skew,
        rate: nfx.lfo_rate,
        phase: nfx.lfo_phase / 360.0,
        phase_locked: nfx.lfo_phase_locked,
        onset: (nfx.onset_duration + curve(&nfx.onset_duration_per_key)).clamp(0.0, 5.0),
        vibrato: (nfx.vibrato + curve(&nfx.vibrato_per_key)).clamp(0.0, 100.0),
        vibrato_offset: nfx.vibrato_offset,
        tremolo: (nfx.tremolo_depth + curve(&nfx.tremolo_depth_per_key)).clamp(0.0, 60.0),
        stereo_phase: nfx.tremolo_phase / 360.0,
    };
    (p.vibrato != 0.0 || p.tremolo != 0.0).then_some(p)
}
