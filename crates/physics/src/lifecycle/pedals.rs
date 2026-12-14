//! Pedal state: sustain, sostenuto and super-sostenuto latching.
use library::preset::Pedal;

/// Pedal and expression state. Each field is written by one [`Pedal`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PedalState {
    /// The Sustain Pedal, after `response`.
    pub sustain: f32,
    /// The previous `sustain`.
    pub sustain_previous: f32,
    /// The raw event value.
    pub sustain_raw: f32,
    /// The Soft Pedal.
    pub soft: f32,
    /// The Sostenuto Pedal.
    pub sostenuto: f32,
    /// The Super Sostenuto.
    pub super_sostenuto: f32,
    /// The Harmonic Pedal.
    pub harmonic: f32,
    /// The Rattle Pedal.
    pub rattle: f32,
    /// The Lute/Buff Stop Pedal.
    pub buff_stop: f32,
    /// The Celeste Pedal.
    pub celeste: f32,
    /// The Pinch Harmonic Pedal.
    pub pinch_harmonic: f32,
    /// The Glissando Pedal.
    pub glissando: f32,
    /// The Mozart Rail.
    pub mozart_rail: f32,
    /// The Thunder Pedal.
    pub thunder: f32,
}

/// How an instrument's dampers follow the sustain pedal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SustainKind {
    /// Down past half, or up.
    OnOff,
    /// The pedal's value.
    Continuous,
}

impl PedalState {
    /// The field write of one pedal (a protected flag forces the sustain's
    /// raw value to 1). `mapped` is the `response` value; only the sustain
    /// uses it, the others store the raw value. Side effects on the key
    /// states (sostenuto, super sostenuto) are in [`sostenuto_latch`] and the
    /// engine's super sostenuto.
    pub fn apply(&mut self, pedal: Pedal, raw: f32, mapped: f32) {
        match pedal {
            Pedal::Sustain => {
                self.sustain_previous = self.sustain;
                self.sustain = mapped;
                self.sustain_raw = raw;
            }
            Pedal::Soft => self.soft = raw,
            Pedal::Sostenuto => self.sostenuto = raw,
            Pedal::SuperSostenuto => self.super_sostenuto = raw,
            Pedal::Harmonic => self.harmonic = raw,
            Pedal::Rattle => self.rattle = raw,
            Pedal::BuffStop => self.buff_stop = raw,
            Pedal::Celeste => self.celeste = raw,
            Pedal::PinchHarmonic => self.pinch_harmonic = raw,
            Pedal::Glissando => self.glissando = raw,
            Pedal::MozartRail => self.mozart_rail = raw,
            Pedal::Thunder => self.thunder = raw,
        }
    }

    /// The sustain value the dampers see: on/off (> 0.5) for instruments
    /// with binary sustain, the continuous value for all others.
    pub fn damper_sustain(&self, kind: SustainKind) -> f32 {
        let binary_sustain = kind == SustainKind::OnOff;
        if binary_sustain { if self.sustain <= 0.5 { 0.0 } else { 1.0 } } else { self.sustain }
    }

    /// The sustain level passed to the resonance stages,
    /// `sustain < harmonic ? harmonic : sustain` (NaN keeps the sustain).
    pub fn resonance_sustain(&self) -> f32 {
        if self.sustain < self.harmonic { self.harmonic } else { self.sustain }
    }
}

/// Sostenuto: a key latches its dampers up when the pedal goes above 0.5
/// while its first voice's value is ≤ 0.5. Some instruments instead require
/// the key's largest damper position (NaN skipped) to exceed 0.5. Returns
/// the new latch; a latch is cleared (and the key released) when the pedal
/// is ≤ 0.5.
pub fn sostenuto_latch(pedal: f32, latched: bool, first_voice_damped: Option<f32>, damper_max: Option<f32>) -> bool {
    // `b.le`: a NaN pedal releases too.
    if !(pedal > 0.5) {
        return false;
    }
    let qualifies = match (first_voice_damped, damper_max) {
        (Some(v), None) => v <= 0.5,
        (Some(v), Some(m)) => v <= 0.5 && 0.5 < m,
        (None, _) => false,
    };
    latched || qualifies
}

/// A preset's celeste: the felt amount K, and R = 1 when the pedal takes the
/// felt away instead of bringing it in (Reversed Celeste).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Celeste {
    pub reversed: f32,
    pub amount: f32,
}

impl Celeste {
    /// The felt between hammers and strings with the celeste pedal at `pedal`
    /// (0 up, 1 down): `((1 − 2p)·R + p)·K`.
    pub fn factor(&self, pedal: f32) -> f32 {
        ((1.0 - pedal - pedal) * self.reversed + pedal) * self.amount
    }
}
