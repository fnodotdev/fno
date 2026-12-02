use super::*;

#[test]
fn the_sender_floor_reads_unknown_and_never_fno() {
    assert_eq!(stamp_or_unknown(Some("candor"), || None), "candor");
    assert_eq!(
        stamp_or_unknown(Some("fno"), || Some("own".to_string())),
        "own"
    );
    assert_eq!(stamp_or_unknown(Some("fno"), || None), UNKNOWN_SENDER);
    assert_eq!(stamp_or_unknown(None, || Some("own".to_string())), "own");
    assert_eq!(stamp_or_unknown(Some(""), || None), UNKNOWN_SENDER);
    assert_eq!(stamp_or_unknown(None, || None), UNKNOWN_SENDER);
}

#[test]
fn system_names_map_and_the_bare_fno_guard_hold() {
    assert_eq!(canonical("lead-settle"), "fno/lead-settle");
    assert_eq!(canonical("fno-mail-hold"), "fno/mail-hold");
    assert_eq!(canonical("fno/lead-settle"), "fno/lead-settle");
    assert_eq!(canonical("candor"), "candor");
    assert!(is_system_sender("fno/pr-nudge"));
    assert!(is_system_sender("burn-watch"));
    assert!(!is_system_sender("candor"));
    assert!(is_system_sender("fno"));
    assert!(guard_sender("fno").is_err());
    assert!(guard_sender("fno/fleet-incident").is_ok());
    assert!(guard_sender("candor").is_ok());
    let msg = guard_sender("fno").unwrap_err();
    assert!(msg.contains("--from-name fno/<arm>"), "{msg}");
    for arm in SYSTEM_ARMS {
        assert_eq!(system_name(arm), format!("fno/{arm}"));
    }
}
