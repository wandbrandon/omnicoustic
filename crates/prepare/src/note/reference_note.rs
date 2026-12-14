//! Voices for every key of a model and preset:
//! tuning (the stretch cache, the scale and the Condition's mistuning),
//! per-key physics, the physical-mode solver, mode weights, amplitudes,
//! coefficient preparation and the free-bank initial state. Two-array models
//! (Steinway D) build a second mode array and append it at note-on.
//!
//! Every stage follows the reference except the values in [`Provisional`].
use crate::Error;
use crate::note::CurveRead;
use crate::note::key_note_on::{KeyContext, KeyNoteOn, key_note_on, strike_inputs};
use crate::note::note_preparation::{BoundaryQuery, boundary_without_mutation};
use library::{Instrument, Preset};
use physics::coefficients::{self, PreparedMode, emit_mode};
use physics::coupled_polynomial::Configuration;
use physics::excitation::{self, free_initial_state, sincos};
use physics::hammer;
use physics::note_on as no;
use physics::timbre::ModeTable;
use physics::{lifecycle, mode_amplitudes, mode_preparation, mode_weights, physical_inputs, physical_modes, tuning};

mod arrays;
mod inputs;
mod prepared;
mod solve;
mod stages;
pub use arrays::*;
pub use inputs::*;
pub use prepared::*;
pub use solve::*;
pub use stages::*;

#[cfg(test)]
mod tests {
    use super::*;

    fn array(rows: usize, components: usize, amplitude: f32) -> ModeArray {
        let modes = (0..rows * components)
            .map(|i| Mode { frequency: 100. * (1 + i / components) as f32, damping: 1., amplitude, phase: 0. })
            .collect();
        ModeArray { modes, rows, components }
    }

    #[test]
    fn simd4_energy_sums_lanes_then_pairs() {
        let v = [1e8f32, 1., 1., 1., -1e8, 0., 0., 0., 3.];
        // Lane 0 holds 1e16 + 1e16 + 9 (the 9 is absorbed), lanes 1..3 hold 1.
        let lanes = [(1e16f32 + 1e16) + 9., 1., 1., 0.];
        assert_eq!(energy_simd4(&v), (lanes[0] + lanes[2]) + (lanes[1] + lanes[3]));
        assert_eq!(energy_simd4(&[3., 4.]), 25.);
        assert_eq!(energy_simd4(&[]), 0.);
    }

    #[test]
    fn second_array_seed_is_the_key_lcg() {
        let s = secondary_seed(69).0;
        assert_eq!(s[0], 69);
        assert_eq!(s[1], 69u32.wrapping_mul(1103515245).wrapping_add(12345));
        assert_eq!(s[3], s[2].wrapping_mul(1103515245).wrapping_add(12345));
    }

    #[test]
    fn one_array_scales_the_first_half_of_the_rows() {
        let mut t = array(3, 2, 1.0);
        merge_arrays(&mut t, 3, None, Some(&[0.5, 0.25]), 0.5, 0.0).unwrap();
        let amps: Vec<f32> = t.modes.iter().map(|m| m.amplitude).collect();
        assert_eq!(amps, [0.5, 0.5, 0.5, 0.5, 1.0, 1.0]);
        let mut k1 = array(3, 2, 1.0);
        merge_arrays(&mut k1, 3, None, None, 0.5, 0.0).unwrap();
        assert!(k1.modes.iter().all(|m| m.amplitude == 1.0));
    }

    #[test]
    fn second_array_is_energy_normalised_and_appended() {
        let mut t = array(4, 2, 1.0);
        let second = array(2, 2, 2.0);
        merge_arrays(&mut t, 4, Some(second), Some(&[0.5, 0.25]), 0.5, 0.0).unwrap();
        assert_eq!(t.rows, 6);
        // First min(4, 2) = 2 rows take level 0.
        let amps: Vec<f32> = t.modes.iter().map(|m| m.amplitude).collect();
        assert_eq!(&amps[..8], [0.5, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0, 1.0]);
        // Energy 4 * 2^2 = 16: scale = 0.25 * 0.5 / (4 + 1e-20).
        let scale = (0.25f32 * 0.5) / (4.0 + 1.0e-20_f32);
        assert!(amps[8..].iter().all(|a| *a == scale * 2.0));
        // Appended rows keep their own frequencies.
        assert_eq!(t.modes[8].frequency, 100.);
        let mut t = array(4, 2, 1.0);
        assert!(merge_arrays(&mut t, 4, Some(array(2, 2, 1.)), Some(&[1., 1.]), 0.5, 0.3).is_err());
        assert!(merge_arrays(&mut t, 4, Some(array(2, 3, 1.)), Some(&[1., 1.]), 0.5, 0.0).is_err());
        assert!(merge_arrays(&mut t, 4, Some(array(2, 2, 1.)), None, 0.5, 0.0).is_err());
    }
}
