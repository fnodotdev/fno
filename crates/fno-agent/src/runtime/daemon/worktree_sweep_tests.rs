use super::*;
use crate::paths::AgentsHome;

fn tmp_home(tag: &str) -> AgentsHome {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "fno-agent-wt-sweep-{}-{}-{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let home = AgentsHome::at(&p);
    home.ensure_root().unwrap();
    home
}

#[test]
fn sweep_skips_a_repo_when_its_order_probe_is_unreadable() {
    let home = tmp_home("order-unreadable");
    let emitter = EventEmitter::new(home.events_jsonl(), "daemon");
    let ran_cleanup = std::sync::atomic::AtomicBool::new(false);

    let swept = worktree_sweep(
        &home,
        &emitter,
        1_000_000,
        &["/repo/a".into()],
        &|_| WorktreeSweepOrderRead {
            standing: None,
            exit_code: Some(7),
            stderr: "claim store unreadable\nextra detail\n".into(),
        },
        &|_, _| {
            ran_cleanup.store(true, std::sync::atomic::Ordering::Relaxed);
            unreachable!("an unreadable order probe must skip cleanup")
        },
    );

    assert_eq!(swept, 0);
    assert!(!ran_cleanup.load(std::sync::atomic::Ordering::Relaxed));
    let log = crate::events::committed_journal_text(&home.events_jsonl());
    assert!(log.contains("\"error\":\"unreadable-orders\""));
    assert!(log.contains("\"exit_code\":7"));
    assert!(log.contains("\"stderr\":\"claim store unreadable\""));
    assert!(!log.contains("extra detail"));
    assert!(!log.contains("report-only"));
}

#[test]
fn apply_authority_no_false_authority() {
    // A probe that cannot read never widens the sweep's authority, and
    // zero eligible trees is not a proof either.
    let zero = "Summary: 0 would archive, 4 kept (2 unmerged, 1 dirty), 0 failed\n";
    assert!(!apply_authority(false, Some(zero)));
    assert!(!apply_authority(false, None));
    assert!(!apply_authority(false, Some("no summary line\n")));
}
