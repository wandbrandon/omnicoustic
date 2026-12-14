//! The pedals: what each pedal input plays, and how some respond.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Pedals {
    /// The pedal each input plays, for controllers 67, 69, 66 and 64 in
    /// that order; `None` plays nothing.
    pub inputs: [Option<Pedal>; 4],
    /// Reversed sustain, 0..1: the sustain pedal's response turned over.
    pub reversed_sustain: f32,
    /// Reversed thunder, 0..1.
    pub reversed_thunder: f32,
    /// The sostenuto holds its keys whatever the sustain pedal does.
    pub sostenuto_ignores_sustain: bool,
    /// Soft level: how much the soft pedal softens, 0..1.
    pub soft_level: f32,
    /// The glissando pedal is set up.
    pub glissando: bool,
}

/// The pedals a preset can assign to an input, as the engine applies them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pedal {
    Sustain,
    Soft,
    Sostenuto,
    SuperSostenuto,
    Harmonic,
    Rattle,
    /// The lute's buff stop.
    BuffStop,
    Celeste,
    PinchHarmonic,
    Glissando,
    MozartRail,
    Thunder,
}

impl Pedal {
    /// The pedal a preset's "Pedal assignments" entry names: SK-EX
    /// [2, 3, 4, 1] gives soft, harmonic, sostenuto, sustain; the harps and
    /// guitars [10, 9, 7] give glissando, pinch harmonic, buff stop;
    /// Steingraeber [2, 8, 11] gives soft, celeste, Mozart rail. No factory
    /// preset assigns 5, the super sostenuto. 0 or unknown: `None`, the input
    /// plays nothing.
    pub fn from_assignment(assignment: u32) -> Option<Pedal> {
        Some(match assignment {
            1 => Pedal::Sustain,
            2 => Pedal::Soft,
            3 => Pedal::Harmonic,
            4 => Pedal::Sostenuto,
            5 => Pedal::SuperSostenuto,
            6 => Pedal::Rattle,
            7 => Pedal::BuffStop,
            8 => Pedal::Celeste,
            9 => Pedal::PinchHarmonic,
            10 => Pedal::Glissando,
            11 => Pedal::MozartRail,
            12 => Pedal::Thunder,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Pedal;

    #[test]
    fn assignments_name_pedals() {
        assert_eq!(Pedal::from_assignment(0), None);
        assert_eq!(Pedal::from_assignment(13), None);
        assert_eq!(Pedal::from_assignment(8), Some(Pedal::Celeste));
    }
}
