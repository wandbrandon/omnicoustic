//! Voice lifecycle, dampers and pedals: the manager event dispatcher, the
//! per-key damper state, the damper governor, the mode damping, voice
//! allocation, re-strike and stealing, and retirement.
//!
//! Pure arithmetic and state transitions. Callers evaluate model/preset
//! curves at the key's pitch and pass the values. The host expf / logf /
//! powf are `f32::exp`, `f32::ln` and `f32::powf`.

mod dampers;
mod envelopes;
mod pedal_thump;
mod pedals;
mod strike_gain;
mod voices;
pub use dampers::*;
pub use envelopes::*;
pub use pedal_thump::*;
pub use pedals::*;
pub use strike_gain::*;
pub use voices::*;

use dsp::math::{maxss, minss};

/// `x` limited to [0, 1]; a NaN passes.
fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

/// ln 10.
pub const LN10: f32 = std::f32::consts::LN_10;

#[cfg(test)]
mod tests {
    use super::*;
    use dsp::math::DB_TO_LN;

    use library::preset::Pedal;

    fn identity_table() -> [f32; 129] {
        let mut t = [0.0; 129];
        for (i, v) in t.iter_mut().enumerate() {
            *v = i as f32 / 128.0;
        }
        t
    }

    #[test]
    fn response_tables_interpolate_and_scale() {
        let t = identity_table();
        assert_eq!(response(&t, 0.0, ResponseKind::NoteOn), 0.0);
        assert!((response(&t, 0.5, ResponseKind::Sustain) - 0.5).abs() < 1e-6);
        assert!((response(&t, 0.5, ResponseKind::NoteOn) - 0.5 * 0.992_187_5).abs() < 1e-6);
        assert_eq!(response(&t, 0.0, ResponseKind::NoteOff), MIN_RELEASE_VELOCITY);
        assert_eq!(response(&t, 2.0, ResponseKind::Sustain), 1.0);
        assert_eq!(response(&t, -1.0, ResponseKind::Sustain), 0.0);
        // Index 128 interpolates with itself.
        assert_eq!(response(&t, 1.0, ResponseKind::Aftertouch), 1.0);
    }

    #[test]
    fn pedal_events_write_their_fields() {
        let mut p = PedalState::default();
        p.apply(Pedal::Sustain, 0.7, 0.6);
        p.apply(Pedal::Sustain, 1.0, 0.9);
        assert_eq!((p.sustain, p.sustain_previous, p.sustain_raw), (0.9, 0.6, 1.0));
        p.apply(Pedal::Soft, 0.5, 0.0);
        assert_eq!(p.soft, 0.5);
        p.apply(Pedal::Thunder, 1.0, 0.0);
        assert_eq!(p.thunder, 1.0);
        assert_eq!(p.damper_sustain(crate::lifecycle::SustainKind::OnOff), 1.0);
        p.sustain = 0.5;
        assert_eq!(p.damper_sustain(crate::lifecycle::SustainKind::OnOff), 0.0);
        assert_eq!(p.damper_sustain(crate::lifecycle::SustainKind::Continuous), 0.5);
    }

    /// A damper's motion from its speed and holder bits.
    fn motion(speed: f32, holders: u32) -> DamperMotion {
        match holders {
            0 if speed < 0.0 => DamperMotion::Falling { speed },
            0 => DamperMotion::Released { lift: speed },
            holders => DamperMotion::Held { holders, lift: speed },
        }
    }

    fn cfg() -> KeyDamperConfig {
        KeyDamperConfig {
            has_damper: true,
            mute_offset: 0.0,
            buff_offset: 0.0,
            fall_min: 0.05,
            fall_max: 0.5,
            level_shape: 1.0,
        }
    }

    #[test]
    fn release_sets_fall_speed_from_note_off_velocity() {
        let c = cfg();
        let mut d = Damper { position: 1.0, before_buff: 1.0, motion: motion(0.0, 1) };
        assert!(release(&c, &mut d, 1, 0.0, Fall::Start, None));
        assert!((d.motion.speed() + 1.0 / 0.05).abs() < 1e-3);
        let mut slow = Damper { position: 1.0, before_buff: 1.0, motion: motion(0.0, 1) };
        release(&c, &mut slow, 1, MIN_RELEASE_VELOCITY, Fall::Start, None);
        // The slowest note-off reaches the longest fall time.
        assert!((slow.motion.speed() + 1.0 / 0.5).abs() < 1e-3);
        let mut held = Damper { position: 1.0, before_buff: 1.0, motion: motion(0.0, 3) };
        assert!(!release(&c, &mut held, 1, 0.0, Fall::Start, None));
        assert_eq!(held.motion.holders(), 2);
        // A forced release lets go but does not let a lifting damper fall.
        let mut forced = Damper { position: 1.0, before_buff: 1.0, motion: motion(0.0, 1) };
        assert!(!release(&c, &mut forced, 1, 1.0, Fall::Retime, None));
        assert_eq!(forced.motion, DamperMotion::Released { lift: 0.0 });
    }

    #[test]
    fn dampers_fall_and_respect_sustain() {
        let c = cfg();
        let pedals = DamperPedals { sustain: 0.0, on_off: false, buff_stop: 0.0, mute: 0.0, mute_reduction: 0.0 };
        let mut ds = [Damper { position: 1.0, before_buff: 1.0, motion: DamperMotion::Falling { speed: -10.0 } }];
        let lim = advance_key(&c, &mut ds, 0.05, &pedals, false, false);
        assert!((ds[0].position - 0.5).abs() < 1e-6 && (lim.lift - 0.5).abs() < 1e-6);
        let v = VoiceDamperInputs {
            detached: false,
            left_behind: false,
            hold: false,
            loudness: 1.0,
            newer_loudness: None,
            buff_stop: 0.0,
            follows_buff: true,
        };
        match voice_damper(&ds[0], &lim, 0.0, &v) {
            VoiceDamperUpdate::Pending(p) => assert!(p.engaged && !p.key_held && (p.value - 0.5).abs() < 1e-6),
            _ => panic!(),
        }
        // Full sustain lifts the damper and disengages it.
        match voice_damper(&ds[0], &lim, 1.0, &v) {
            VoiceDamperUpdate::Pending(p) => assert!(!p.engaged && p.value == 1.0),
            _ => panic!(),
        }
        // A key without a damper stays lifted.
        let mut nd = [Damper { position: 0.0, before_buff: 0.0, motion: DamperMotion::Falling { speed: -10.0 } }];
        let free = KeyDamperConfig { has_damper: false, ..c };
        assert_eq!(advance_key(&free, &mut nd, 0.05, &pedals, false, false).lift, 1.0);
    }

    #[test]
    fn released_key_engages_with_mute_or_falling_damper() {
        let d = Damper { position: 0.9, before_buff: 0.9, motion: motion(0.0, 1) };
        let lim = KeyLimits { lift: 0.9, mute: 0.0 };
        let v = VoiceDamperInputs {
            detached: false,
            left_behind: false,
            hold: false,
            loudness: 1.0,
            newer_loudness: Some(1.0),
            buff_stop: 0.0,
            follows_buff: true,
        };
        // Assembly order: speed ≥ 0 but mute < 0.999 still engages.
        match voice_damper(&d, &lim, 0.0, &v) {
            VoiceDamperUpdate::Kill => {}
            other => panic!("{other:?}"),
        }
        let quiet_newer = VoiceDamperInputs { newer_loudness: Some(0.5), ..v };
        assert!(
            matches!(voice_damper(&d, &lim, 0.0, &quiet_newer), VoiceDamperUpdate::Pending(p) if p.engaged && p.key_held)
        );
    }

    fn gov() -> DamperGovernor {
        DamperGovernor {
            base_time: 1.0,
            lift_poly: [1.0, 0.0, 0.0, 2.0],
            attenuation_db: 90.0,
            extra_gain: 0.0,
            extra_coupling: 0.0,
            lift_coupling: 0.5,
        }
    }

    #[test]
    fn damper_rate_reaches_ninety_db_in_the_damping_time() {
        let r = damper_rate(&gov(), 0.0, true, 0.0).expect("engaged");
        assert!((r.rate - 90.0 * DB_TO_LN).abs() < 1e-4);
        assert_eq!(r.time, 1.0);
        assert_eq!(r.coupling, 0.5);
        // Half pedal lengthens T through lift⁴.
        let h = damper_rate(&gov(), 0.5, true, 0.0).expect("engaged");
        let y = 0.0625f32;
        assert!((h.time - ((y * 2.0) * y * y * y + y + 1.0)).abs() < 1e-6);
        assert_eq!(damper_rate(&gov(), 0.0, false, 0.0), None);
        assert!((attenuation_db(1.0, Some(2.0)) - (90.0 - 40.0 / LN10)).abs() < 1e-4);
        assert_eq!(attenuation_db(100.0, Some(5.0)), 0.0);
        assert_eq!(attenuation_db(1.0, None), 90.0);
    }

    #[test]
    fn mode_damping_band() {
        assert_eq!(mode_damping(2.0, 100.0, 1.5, 4.0, None), 7.0);
        let b = DamperBand { lo: 1000.0, hi: 2000.0, weight: 0.5 };
        assert_eq!(mode_damping(2.0, 500.0, 1.5, 4.0, Some(&b)), 4.0);
        assert_eq!(mode_damping(2.0, 3000.0, 1.5, 4.0, Some(&b)), 7.0);
        // Halfway: t = 0.5 → (0.25·(-0.5) + 1)·4 + 2.
        assert!((mode_damping(2.0, 1500.0, 1.5, 4.0, Some(&b)) - 5.5).abs() < 1e-6);
        assert_eq!(band_weight(true, 0.0, 1.0, 0.5, 1.0), 0.5);
        assert_eq!(band_weight(false, 0.0, 1.0, 0.5, 1.0), 1.0);
    }

    #[test]
    fn per_key_damper_parameters() {
        assert_eq!(damping_duration(true, 1.0, 1.0, 2.0, None), 2.0);
        assert_eq!(damping_duration(true, 100.0, 1.0, 10.0, None), 50.0);
        assert_eq!(damping_duration(false, 3.0, 1.0, 1.0, None), 1.0);
        let c = crate::resonance::Condition { amount: 5.0, seed: 1234, instrument_seed: 0 };
        let worn = damping_duration(true, 1.0, 1.0, 1.0, Some((c, 60.0)));
        assert!((1.0..=1.75).contains(&worn), "{worn}");
        assert!(has_damper(90.0, Some(90.0), 0) && !has_damper(91.0, Some(90.0), 0));
        assert!(has_damper(88.0, None, 88) && !has_damper(89.0, None, 88));
        assert_eq!(damper_position(Some(1.0 / 5.7), 1.0, 0.3), 1.0 / 5.7);
        assert_eq!(damper_position(None, 1.0, 0.3), 0.3);
        assert_eq!(voice_damping_time(30.0), 15.0);
    }

    #[test]
    fn note_on_gain_and_soft_pedal() {
        let mut p = PedalState::default();
        assert_eq!(voice_gain(0.5, &p, 0.0, 0.7, 0.8), 0.5);
        p.mozart_rail = 1.0;
        assert!((voice_gain(1.0, &p, 0.0, 0.7, 0.8) - 0.765_957_5).abs() < 1e-7);
        p.thunder = 1.0;
        assert!((voice_gain(1.0, &p, 0.0, 0.7, 0.8) - 0.765_957_5 * 1.3).abs() < 1e-6);
        assert_eq!(celeste_strike(0.5, 0.0, 1.0, 1.0, 1.0), Some(0.5));
        assert_eq!(celeste_strike(0.5, 0.0, 1.0, 1.0, 0.0), None);
    }

    fn summary(age: u32, level: f32) -> VoiceSummary {
        VoiceSummary { age, fading: false, level, key_divisor: 1 }
    }

    #[test]
    fn stealing_orders() {
        let sr = 48_000.0;
        let voices = [
            summary(48_000, 0.3),
            summary(1_000, 0.01),
            summary(10_000, 0.2),
            VoiceSummary { fading: true, ..summary(50_000, 0.0) },
        ];
        // Too young and already fading voices are skipped.
        assert_eq!(soft_steal(&voices, sr), Some(2));
        assert_eq!(quieter(None, 1, &voices, sr), None);
        assert_eq!(quieter(Some(0), 2, &voices, sr), Some(2));
    }

    #[test]
    fn restrike_terms() {
        assert_eq!(restrike_strength(0.2, 0.5), 1.0);
        assert!((restrike_strength(0.8, 0.5) - 0.49).abs() < 1e-6);
        assert_eq!(restrike_damping_per_sample(0.0, 100, 1.0), 1.0);
        assert!(restrike_damping_per_sample(60.0, 100, 1.0) < 1.0);
        assert_eq!(restrike_carry(1.0, 0.0, 0.5, 0.5, 1.0), 0.0);
        assert!((restrike_carry(1.0, 0.5, 0.5, 0.5, 0.0) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn silence_detection_and_retirement() {
        let mut s = SilenceDetector::new(SILENCE_DB, 48_000.0).unwrap();
        assert_eq!(s.window, 960);
        assert!((s.threshold - 10f32.powf(-5.5)).abs() < 1e-9);
        assert_eq!(SilenceDetector::new(SILENCE_DB, 1_000.0).unwrap().window, 64);
        assert!(SilenceDetector::new(0.0, 48_000.0).is_none());
        let quiet = [1e-7f32; 512];
        let loud = [1e-3f32; 512];
        assert!(!s.update(&quiet, 512));
        assert!(s.update(&quiet, 512));
        assert!(!s.update(&loud, 512));
        assert_eq!(s.run, 0);
        assert_eq!(max_age(20.0, 48_000.0), 2_880_000);
        assert!((record_max_seconds(21.0, 30.0, 10.0) - 30.0).abs() < 1e-6);
    }

    #[test]
    fn pitch_glide_matches_the_trial_generator_factor() {
        // A0 at velocity 127 in the trial: the frequency factor at blocks
        // 0, 1, 100 and 500.
        let glide = PitchGlide {
            a: 0.003_f32,
            b: 0.66642517_f32,
            c: 0.0,
            damping: 0.7092079_f32,
            exponential: true,
            released: 1.0,
        };
        let per_sample = 2.0833333e-5_f32;
        for (count, bits) in [(0u32, 0x3f80_2ba9u32), (64, 0x3f80_2b94), (6400, 0x3f80_2423), (32_000, 0x3f80_10f6)] {
            let f = glide.factor(count, per_sample).unwrap();
            assert!((f.to_bits() as i64 - bits as i64).abs() <= 1, "count {count}: {f}");
        }
        // Velocity 40 (B = 0.0412): A·B² is below 1e-5 from the start.
        assert_eq!(PitchGlide { b: 0.041_189_54, ..glide }.factor(0, per_sample), None);
    }

    #[test]
    fn onset_envelope_matches_the_trial_window() {
        // C4 at velocity 127: 109 samples left (n = 103 plus the 6-sample
        // tail); trial output / bare resonator output, first six.
        let mut env = OnsetEnvelope::new(102.5 / 48_000.0, 1.0, 48_000.0, false);
        let measured = [0.0032, 0.0115, 0.0228, 0.0357, 0.0496, 0.0640];
        for m in measured {
            let w = env.next();
            assert!((w - m).abs() < 1e-4, "{w} vs {m}");
        }
        for _ in 6..109 {
            env.next();
        }
        assert!(env.finished());
        assert_eq!(env.next(), 1.0);
    }
}
