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
    // The phase deadline is process-global: hold the lock the held-pipe test
    // takes, so neither reads the other's deadline.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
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
    // reads progress. A cut with zero completed roots is a carry too, until
    // the same root has been cut STRANDED_WEDGE_CUTS ticks running.
    assert_eq!(stranded_cut_token(1, 0), Some("progressing"));
    assert_eq!(stranded_cut_token(7, 9), Some("progressing"));
    assert_eq!(stranded_cut_token(0, 1), Some("progressing"));
    assert_eq!(
        stranded_cut_token(0, STRANDED_WEDGE_CUTS - 1),
        Some("progressing")
    );
    assert_eq!(stranded_cut_token(0, STRANDED_WEDGE_CUTS), None);
    // A paused sweep names the roots that landed, any that failed, and the
    // root the next run starts at.
    assert_eq!(
        stranded_pause_note(&["/roots/fno".to_string()], &[], 3, "/roots/fno-web"),
        "walked 1 of 3 root(s) inside the slice (/roots/fno); the next run starts at /roots/fno-web"
    );
    let note = stranded_pause_note(&[], &["/roots/a".to_string()], 2, "/roots/b");
    assert!(note.contains("(no root); failed: /roots/a;"), "{note}");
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
    // The report takes half of the watchdog phase. A restart must still fit.
    let cap = phase_cap("watchdog", 0.0).expect("the watchdog phase has a cap");
    assert!(crate::watchdog::tick::START_FLOOR_S < cap / 2.0);
}

// Model: 1 child, 1 grandchild, 2 bytes.
#[test]
fn a_clock_read_with_a_held_pipe_is_not_a_clean_answer() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let pgid_file = tmp.path().join("pgid");
    let args = vec![
        "-c".to_string(),
        "echo $$ > \"$0\"; (sleep 30) & echo x".to_string(),
        pgid_file.display().to_string(),
    ];
    let call = || Call {
        program: std::ffi::OsStr::new("sh"),
        args: &args,
        stdin: None,
        cwd: None,
        env: &[],
        timeout_s: 1.0,
    };
    let kill_holder = || {
        if let Ok(raw) = std::fs::read_to_string(&pgid_file) {
            if let Some(pgid) = raw.trim().parse::<u32>().ok().and_then(Pid::new) {
                let _ = pgid.signal_group(libc::SIGKILL);
            }
        }
    };
    let started = Instant::now();
    let answer = clock::run(call());
    let elapsed = started.elapsed();
    kill_holder();
    assert!(elapsed < std::time::Duration::from_secs(3), "{elapsed:?}");
    if let Ok(out) = answer {
        panic!(
            "a held pipe read as a clean answer: code {} stdout {:?}",
            out.code, out.stdout
        );
    }
    // A spawn reads the same child through the settled form: the exit code
    // and what arrived, so a finished spawn is not run again.
    let settled = clock::run_settled(call());
    kill_holder();
    let out = settled.unwrap_or_else(|e| panic!("settled read refused: {e:?}"));
    assert_eq!((out.code, out.stdout.as_str()), (0, "x\n"));
}

#[test]
fn a_cut_root_leads_the_next_stranded_tick() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    for root in [&a, &b] {
        std::fs::create_dir_all(root).expect("root");
    }
    let roots = || vec![a.clone(), b.clone()];
    // Never swept: configured order holds.
    assert_eq!(carry_order(roots(), state::stranded_swept_at), roots());
    // A landed, B was cut: B leads the next tick.
    state::mark_stranded_swept(&a, 100);
    assert_eq!(
        carry_order(roots(), state::stranded_swept_at),
        vec![b.clone(), a.clone()]
    );
    // B lands later: A is the oldest again.
    state::mark_stranded_swept(&b, 200);
    assert_eq!(carry_order(roots(), state::stranded_swept_at), roots());
}

#[test]
fn a_finished_sweep_ends_the_cut_streak() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("a");
    std::fs::create_dir_all(&root).expect("root");
    assert_eq!(state::stranded_cut_streak(&root), 0);
    assert_eq!(state::bump_stranded_cut_streak(&root), 1);
    assert_eq!(state::bump_stranded_cut_streak(&root), 2);
    state::mark_stranded_swept(&root, 100);
    assert_eq!(state::stranded_cut_streak(&root), 0);
}
