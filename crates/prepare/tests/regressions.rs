//! Property tests of bugs the history fixed, over prepare's public API.
use prepare::{DEFAULT_POLYPHONY, Error, engine_config, safety_clamp};
use proptest::prelude::*;

proptest! {
    /// 0f75fe0: the engine configuration is refused (not built to panic later) for a rate the engine cannot run at;
    /// otherwise it has a slot for every voice and room for the ones fading out after a steal.
    #[test]
    fn the_engine_configuration_is_refused_for_a_rate_the_engine_cannot_run_at(
        rate in prop_oneof![0u32..20_000, 380_000u32..400_000, any::<u32>()],
        modes in 0usize..1000,
        polyphony in 0usize..500,
    ) {
        match engine_config(rate, modes, polyphony) {
            Err(Error::Engine(engine::Error::SampleRate(r))) => {
                prop_assert_eq!(r, rate);
                prop_assert!(!engine::SAMPLE_RATES.contains(&rate));
            }
            Err(other) => prop_assert!(false, "unexpected {other:?}"),
            Ok(config) => {
                prop_assert!(engine::SAMPLE_RATES.contains(&rate));
                prop_assert_eq!(config.sample_rate, rate);
                prop_assert!(config.max_modes >= 1);
                prop_assert!(config.max_voices >= config.polyphony + 32 && config.max_voices >= 128);
            }
        }
    }

    /// The output stage's safety clamp keeps every finite sample in full scale and passes the ones in it unchanged.
    #[test]
    fn the_safety_clamp_keeps_samples_in_full_scale(x in -1e6f32..1e6) {
        let y = safety_clamp(x);
        prop_assert!((-1.0..=1.0).contains(&y));
        if x.abs() <= 1.0 {
            prop_assert_eq!(y, x);
        }
    }
}

/// 0f75fe0: the default polyphony builds at the usual host rates.
#[test]
fn the_default_polyphony_builds_at_usual_rates() {
    for rate in [44_100, 48_000, 88_200, 96_000, 192_000] {
        assert!(engine_config(rate, 256, DEFAULT_POLYPHONY).is_ok(), "{rate}");
    }
    assert!(engine_config(7_999, 256, DEFAULT_POLYPHONY).is_err());
}
