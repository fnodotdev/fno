use super::*;
use serde_json::json;

#[test]
fn pulls_payload_maps_to_facts_and_the_stub_fallback_stays_bounded() {
    // AC5-HP: the pulls payload maps field-for-field; a null body reads
    // as Some("") and auto_merge null reads unarmed.
    let payload = json!({
        "number": 7, "head": {"sha": "abc", "ref": "feat"}, "base": {"ref": "main"},
        "html_url": "u", "body": null, "state": "closed",
        "merged_at": "2026-10-16T00:00:00Z", "auto_merge": null
    });
    let facts = pulls_facts(&payload, 7).unwrap();
    assert_eq!(facts.head_sha, "abc");
    assert_eq!(facts.head_ref, "feat");
    assert_eq!(facts.base_ref, "main");
    assert_eq!(facts.body, Some(String::new()), "null body is Some(\"\")");
    assert_eq!(facts.state, "MERGED");
    assert!(!facts.armed);
    assert_eq!(facts.url, "u");
    assert_eq!(facts.number, 7);

    // AC5-EDGE: no head sha is an Err naming it, never a stale value.
    let err = pulls_facts(&json!({"number": 7, "head": {}}), 7).unwrap_err();
    assert!(err.contains("no head sha"), "{err}");

    // The `fno do pr info` spawn survives for the missing-slug case
    // (this tempdir has no git), and the bounded, malformed-refusing
    // contract rides with it.
    let dir = tempfile::tempdir().unwrap();
    let bin = crate::write_exec_stub(dir.path(), "fno", "#!/bin/sh\n[ \"$*\" = 'do pr info 7' ] || exit 1\nprintf '%s' '{\"pr\":7,\"head_sha\":\"old-head\"}'\n");
    assert_eq!(
        read_with(bin.as_os_str(), dir.path(), Some(7), Duration::from_secs(2))
            .unwrap()
            .head_sha,
        "old-head"
    );
    let bin = crate::write_exec_stub(dir.path(), "fno", "#!/bin/sh\n/bin/sleep 30\n");
    let start = std::time::Instant::now();
    let error = read_with(
        bin.as_os_str(),
        dir.path(),
        Some(7),
        Duration::from_millis(100),
    )
    .unwrap_err();
    assert!(error.contains("outcome=timeout"), "{error}");
    // The stub sleeps 30s; the slack absorbs a loaded runner.
    assert!(start.elapsed() < Duration::from_secs(10));
}
