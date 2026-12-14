//! The four MIDI response tables: note-on, sustain, note-off and aftertouch
//! (read by `physics::lifecycle::response`).
//!
//! For i = 0..=127, x = i/127 (in float):
//! * note-on: the preset Velocity curve at model curve(x);
//! * note-off: the preset Note-Off Velocity curve at x;
//! * sustain: s = model curve at preset Sustain Velocity curve(x), then
//!   s + r·((1 − s) − s) with r the preset Reversed Sustain (fused);
//! * aftertouch: the preset Aftertouch Velocity curve at x.
//!
//! Entry 128 is min(2·t₁₂₇ − t₁₂₆, 1) for note-on and note-off, t₁₂₇ for the
//! others. Curves are evaluated linearly with clamped ends. The host's
//! global velocity curves, which would replace the preset ones, are off here.
use crate::Error;
use library::{Boundary, Curve, Instrument, Preset};

pub(crate) type Table = [f32; 129];

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResponseTables {
    pub(crate) note_on: Table,
    pub(crate) note_off: Table,
    pub(crate) sustain: Table,
    pub(crate) aftertouch: Table,
}

/// The tables for the instrument and `preset`.
pub(crate) fn response_tables(inst: &Instrument, preset: &Preset) -> Result<ResponseTables, Error> {
    let d = &preset.dynamics;
    tables(
        [
            &inst.level.note_on_response,
            &d.velocity,
            &d.note_off_velocity,
            &d.sustain_velocity,
            &inst.level.sustain_response,
            &d.aftertouch_velocity,
        ],
        preset.pedals.reversed_sustain,
    )
}

/// The tables from the curves (model note-on, preset note-on, preset
/// note-off, preset sustain, model sustain, preset aftertouch) and Reversed
/// Sustain.
fn tables(c: [&Curve; 6], reversed: f32) -> Result<ResponseTables, Error> {
    let at =
        |c: &Curve, x: f32| c.at(x, Boundary::Clamp).map_err(|error| Error::Curve { what: "response curve", error });
    let mut t =
        ResponseTables { note_on: [0.0; 129], note_off: [0.0; 129], sustain: [0.0; 129], aftertouch: [0.0; 129] };
    for i in 0..128 {
        let x = i as f32 / 127.0;
        t.note_on[i] = at(c[1], at(c[0], x)?)?;
        t.note_off[i] = at(c[2], x)?;
        let s = at(c[4], at(c[3], x)?)?;
        t.sustain[i] = ((1.0 - s) - s).mul_add(reversed, s);
        t.aftertouch[i] = at(c[5], x)?;
    }
    for table in [&mut t.note_on, &mut t.note_off] {
        table[128] = (table[127] + table[127] - table[126]).min(1.0);
    }
    for table in [&mut t.sustain, &mut t.aftertouch] {
        table[128] = table[127];
    }
    Ok(t)
}
