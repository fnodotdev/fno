use super::*;

#[test]
fn a_system_arm_address_maps_to_one_safe_segment_and_other_slashes_stay_refused() {
    assert!(validate_recipient("fno/quiet-recovery").is_ok());
    for bad in ["a/b/c", "/arm", "fno/", "a/..", "../x", "./x", "a\\b"] {
        assert!(validate_recipient(bad).is_err(), "{bad} must stay refused");
    }
}
