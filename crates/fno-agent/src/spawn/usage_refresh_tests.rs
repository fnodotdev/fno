use super::*;

/// A reading must never age out between beats, and a tiny TTL must never
/// turn the arm into a probe every daemon tick.
#[test]
fn beat_lands_inside_the_ttl_with_a_one_minute_floor() {
    assert_eq!(beat_interval(300.0), Duration::from_secs(240));
    assert!(beat_interval(120.0) < Duration::from_secs(120));
    assert_eq!(beat_interval(10.0), Duration::from_secs(60));
}
