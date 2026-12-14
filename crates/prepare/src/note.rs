//! Note-on preparation from a model and a preset: what the trial's note-on
//! stage builds for each key, with the arithmetic in `physics`.

pub(crate) mod damper_noise;
pub(crate) mod grid;
pub(crate) mod key_lifecycle;
pub(crate) mod key_note_on;
pub mod note_preparation;
pub mod note_record;
pub(crate) mod partial_levels;
pub mod reference_note;
pub mod resonance;
pub(crate) mod response_tables;

use crate::Error;
use library::{Boundary, Curve, Preset};

/// The preset's Condition (amount and seed) on one instrument layer, so with
/// instrument seed 0.
pub(crate) fn condition(preset: &Preset) -> physics::resonance::Condition {
    physics::resonance::Condition { amount: preset.condition.amount, seed: preset.condition.seed, instrument_seed: 0 }
}

/// The preset's celeste: Reversed Celeste and the felt thickness (its amount).
pub(crate) fn celeste(preset: &Preset) -> physics::lifecycle::Celeste {
    physics::lifecycle::Celeste { reversed: preset.celeste.reversed, amount: preset.celeste.felt_thickness }
}

/// Reading the instrument's curves: clamped at the end knots, an error
/// naming the field.
pub(crate) trait CurveRead {
    /// The value at `x`.
    fn clamped(&self, x: f32, what: &'static str) -> Result<f32, Error>;
    /// Every component at `x`.
    fn row(&self, x: f32, what: &'static str) -> Result<Vec<f32>, Error>;
    /// Every component at `x`; a curve without knots or values has none.
    fn row_or_empty(&self, x: f32, what: &'static str) -> Result<Vec<f32>, Error>;
}

impl CurveRead for Curve {
    fn clamped(&self, x: f32, what: &'static str) -> Result<f32, Error> {
        self.at(x, Boundary::Clamp).map_err(|error| Error::Curve { what, error })
    }
    fn row(&self, x: f32, what: &'static str) -> Result<Vec<f32>, Error> {
        self.row_at(x).map_err(|error| Error::Curve { what, error })
    }
    fn row_or_empty(&self, x: f32, what: &'static str) -> Result<Vec<f32>, Error> {
        // A stored multi-curve without values (celesta, marimba, steel drum)
        // has no components.
        if self.values.is_empty() && self.knots.is_empty() {
            return Ok(Vec::new());
        }
        self.row(x, what)
    }
}
