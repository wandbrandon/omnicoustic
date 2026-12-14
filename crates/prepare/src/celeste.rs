//! The voice's celeste equalizer.
//!
//! It is on when the voice's celeste amount C (Reversed Celeste × the
//! celeste amount with the pedal up) is above 0. The first generator plane
//! is scaled by 10^(2C·g_p/20) and runs through the equalizer, so the other
//! planes pass untouched; the percussion channels of the second source are
//! scaled by 10^(2C·g_s/20) and each runs through its own copy. While the
//! key-release player or the damper drop is active, the noise buffer is
//! scaled by 10^(2C·g_n/20) and equalized too, before the damper noise
//! joins it.
//!
//! The equalizer's bands and the gain curves g_p, g_s, g_n (dB by key) come
//! from the model. Band gains are scaled by C·(8 − 4C)/3.
use dsp::math::db_to_gain;
use effects::eq::{BandKind, BandSpec, EqSpec};

/// The celeste equalizer with `bands` (Hz, dB, Q, kind) at celeste `c` (band
/// gains scaled by c·(8 − 4c)/3) and master gain `master`.
pub(crate) fn spec(bands: &[[f32; 4]], c: f32, master: f32) -> EqSpec {
    let k = (c * (c * -4.0 + 8.0)) / 3.0;
    EqSpec {
        master_gain: master,
        bands: bands.iter().map(|&[f, g, q, kind]| BandSpec::new(BandKind::from_stored(kind), f, k * g, q)).collect(),
        zero_gain_without_gain_control: false,
    }
}

/// The equalizer and the plane, second-source and noise gains for celeste
/// `c` with the model's `bands` and the key's `gains_db`, or `None` when the
/// celeste is off.
pub(crate) fn celeste_eq(c: f32, bands: &[[f32; 4]], gains_db: [f32; 3]) -> Option<engine::CelesteEq> {
    if c <= 0.0 {
        return None;
    }
    let two = c + c;
    let gain = |db: f32| {
        let x = two * db;
        db_to_gain(x)
    };
    Some(engine::CelesteEq {
        spec: spec(bands, c, 1.0),
        plane_gain: gain(gains_db[0]),
        second_gain: gain(gains_db[1]),
        noise_gain: gain(gains_db[2]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bands every factory model stores.
    const BANDS: [[f32; 4]; 3] = [[360.0, 12.0, 0.7, 2.0], [1000.0, 0.0, 0.7, 1.0], [3000.0, 25.0, 0.6, 3.0]];

    #[test]
    fn off_without_celeste_and_scaled_with_it() {
        assert!(celeste_eq(0.0, &BANDS, [-6.0, -6.0, -4.0]).is_none());
        let e = celeste_eq(0.55, &BANDS, [-6.0, -6.0, -4.0]).unwrap();
        assert_eq!(e.spec.bands[0].kind, BandKind::LowShelf);
        assert!((e.spec.bands[2].gain_db - 25.0 * 0.55 * 5.8 / 3.0).abs() < 1e-4);
        assert!((e.plane_gain - 10f32.powf(-6.6 / 20.0)).abs() < 1e-6);
    }
}
