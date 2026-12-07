use super::*;

#[test]
fn the_deadline_stays_under_the_interval_and_the_env_seam_is_unclamped() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::env::remove_var(ENV_TICK_TIMEOUT);
    assert_eq!(resolve_deadline(600, None), 510);
    assert_eq!(resolve_deadline(600, Some(9999)), 595);
    assert_eq!(resolve_deadline(600, Some(100)), 100);
    assert_eq!(resolve_deadline(30, None), 25);
    std::env::set_var(ENV_TICK_TIMEOUT, "9000");
    assert_eq!(resolve_deadline(600, Some(100)), 9000);
    std::env::remove_var(ENV_TICK_TIMEOUT);
}

#[test]
fn a_cut_child_dies_and_reads_as_a_cut() {
    clock::set_deadline(Some(Instant::now() + std::time::Duration::from_millis(100)));
    let args = vec!["5".to_string()];
    let answer = clock::run(Call {
        program: std::ffi::OsStr::new("sleep"),
        args: &args,
        stdin: None,
        cwd: None,
        env: &[],
        timeout_s: 30.0,
    });
    clock::set_deadline(None);
    assert_eq!(answer.err(), Some(DoorError::Cut));
    // The cut classifier rides the same semantics: work already landed
    // reads progress; a wedge (zero completed roots) keeps the starved
    // cut row.
    assert_eq!(stranded_cut_token(0), None);
    assert_eq!(stranded_cut_token(1), Some("progressing"));
    assert_eq!(stranded_cut_token(7), Some("progressing"));
    // The merge queue follows the same rule: a handled row is progress, and a
    // budget row is a deferral, not work handled.
    assert_eq!(merge_cut_token(&QueueCounts::default()), None);
    let budget_only = QueueCounts {
        budget: 4,
        ..Default::default()
    };
    assert_eq!(merge_cut_token(&budget_only), None);
    let held = QueueCounts {
        held: 2,
        ..Default::default()
    };
    assert_eq!(merge_cut_token(&held), Some("progressing"));
}
