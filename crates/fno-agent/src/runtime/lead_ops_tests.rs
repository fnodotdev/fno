use super::*;

const T0: i64 = 1_788_000_000;

fn manifest(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("leads").join("epic-x.md");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, body).unwrap();
    path
}

fn lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn admit_refuses_inside_the_debounce_and_at_the_ceiling_then_bills() {
    let dir = tempfile::tempdir().unwrap();
    let path = manifest(dir.path(), "---\nfno_id: k-1\nrespawn_count: 0\n---\n");
    assert_eq!(admit_wake(&path, T0, 2, 600, 32).unwrap(), ("", 1));
    // The stamp lands after the last lead field, never at the top.
    assert_eq!(lines(&path)[3], format!("wake_times: {}", format_stamp(T0)));
    assert_eq!(
        admit_wake(&path, T0 + 60, 2, 600, 32).unwrap(),
        ("debounce", 1)
    );
    assert_eq!(admit_wake(&path, T0 + 700, 2, 600, 32).unwrap(), ("", 2));
    assert_eq!(
        admit_wake(&path, T0 + 1400, 2, 600, 32).unwrap(),
        ("ceiling", 2)
    );
    // A ceiling of 0 is unbounded; the keep then bounds the line alone.
    assert_eq!(admit_wake(&path, T0 + 2100, 0, 600, 1).unwrap(), ("", 1));
}

#[test]
fn removal_keeps_a_manifest_another_session_holds() {
    let dir = tempfile::tempdir().unwrap();
    let path = manifest(dir.path(), "---\nharness_session_id: successor\n---\n");
    assert!(!remove_manifest(dir.path(), "epic-x", Some("expired")));
    assert!(path.exists());
    assert!(remove_manifest(dir.path(), "epic-x", Some("successor")));
    assert!(!path.exists());
    assert!(!remove_manifest(dir.path(), "../escape", None));
}

#[test]
fn a_drain_under_an_external_tracker_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::env::set_var("FNO_TRACKER_BACKEND", "github");
    let answer = drain("epic-x", dir.path());
    std::env::remove_var("FNO_TRACKER_BACKEND");
    let err = answer.expect_err("an external tracker has no local scope");
    assert!(err.contains("tracker metadata unavailable"), "{err}");
}

#[test]
fn an_escalation_is_one_operator_notice_per_stalled_set() {
    use crate::operator_notice::Verdict;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("signals.json");
    let send = |sent: &mut u32| {
        *sent += 1;
        true
    };
    let mut sent = 0;
    let first = send_escalation_notice(&path, 1, "lead-escalation", "k1", "stopped", || {
        send(&mut sent)
    });
    assert!(matches!(first, Verdict::Sent));
    let again = send_escalation_notice(&path, 2, "lead-escalation", "k1", "stopped", || {
        send(&mut sent)
    });
    assert!(matches!(again, Verdict::Deduped));
    let changed = send_escalation_notice(&path, 3, "lead-escalation", "k2", "stopped", || {
        send(&mut sent)
    });
    assert!(matches!(changed, Verdict::Sent));
    assert_eq!(sent, 2);
    let failed = send_escalation_notice(&path, 4, "lead-escalation", "k3", "stopped", || false);
    assert!(matches!(failed, Verdict::SendFailed));
}
