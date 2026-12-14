use prepare::safety_clamp;

#[test]
fn safety_clamp_limits_to_full_scale() {
    assert_eq!(safety_clamp(1.5), 1.);
    assert_eq!(safety_clamp(-3.), -1.);
    assert_eq!(safety_clamp(0.25), 0.25);
}
