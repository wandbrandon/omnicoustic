//! The console as a preset holds it: what an [`Action`] leaves in the
//! preset's registration, and whether a keyboard has a stop to play. The
//! engine applies the same actions to its own state while it plays; a
//! preset kept in step with them sets the engine up as the console stands.

use library::preset::organ::OrganPreset;

use super::Action;
use super::keyboard::MONO_COUPLERS;

/// Applies `action` to the registration `preset` stores: a stop drawn, a
/// coupler, a tremulant, the Tutti, a pedal's place. Notes, combinations
/// and the sustain pedals leave a preset as it is.
pub fn apply(preset: &mut OrganPreset, action: Action) {
    let registration = &mut preset.registration;
    let put = |switches: &mut [bool], index: usize, on: bool| {
        if let Some(switch) = switches.get_mut(index) {
            *switch = on;
        }
    };
    match action {
        Action::Stop { keyboard, slot, on } => {
            if let Some(slot) = preset.keyboards.get_mut(keyboard).and_then(|k| k.slots.get_mut(slot)) {
                slot.drawn = on;
            }
        }
        Action::Coupler { index, on } => put(&mut registration.couplers, index, on),
        Action::MonoCoupler { index, on } => put(&mut registration.mono_couplers, index, on),
        Action::Tremulant { index, on } => put(&mut registration.tremulants, index, on),
        Action::Tutti { on } => registration.tutti = on,
        Action::Expression { swell_box, value } => {
            if let Some(pedal) = registration.expression_pedals.get_mut(swell_box) {
                *pedal = value;
            }
        }
        Action::Crescendo { value } => registration.crescendo_pedal = value,
        Action::Volume { db } => preset.volume_db = db,
        Action::GeneralCancel => {
            for slot in preset.keyboards.iter_mut().flat_map(|k| &mut k.slots) {
                slot.drawn = false;
            }
            registration.couplers.fill(false);
            registration.mono_couplers.fill(false);
            registration.tremulants.fill(false);
            registration.tutti = false;
        }
        Action::NoteOn { .. }
        | Action::NoteOff { .. }
        | Action::Combination { .. }
        | Action::Sustain { .. }
        | Action::Sostenuto { .. }
        | Action::Hold { .. }
        | Action::AllNotesOff
        | Action::KeyboardOff { .. } => {}
    }
}

/// Whether a key of `keyboard` sounds a pipe as `preset`'s console stands:
/// a stop is drawn on it or on a keyboard coupled to it, or the Tutti or
/// the crescendo may draw one.
pub fn speaks(preset: &OrganPreset, keyboard: usize) -> bool {
    let registration = &preset.registration;
    let drawn = |k: usize| preset.keyboards.get(k).is_some_and(|k| k.slots.iter().any(|s| s.drawn && s.stop.is_some()));
    let on = |switches: &[bool], i: usize| switches.get(i).copied().unwrap_or(false);
    let coupled = preset
        .couplers
        .iter()
        .enumerate()
        .any(|(i, c)| on(&registration.couplers, i) && c.from as usize == keyboard && drawn(c.to as usize));
    let mono = MONO_COUPLERS.iter().enumerate().any(|(i, (_, target, sources))| {
        on(&registration.mono_couplers, i) && sources.contains(&keyboard) && drawn(*target)
    });
    registration.tutti || registration.crescendo_pedal > 0.0 || drawn(keyboard) || coupled || mono
}
