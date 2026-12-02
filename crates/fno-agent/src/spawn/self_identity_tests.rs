use super::*;

fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |k: &str| {
        pairs
            .iter()
            .find(|(name, _)| *name == k)
            .map(|(_, v)| v.to_string())
    }
}

#[test]
fn identity_rows() {
    let get = env_of(&[("CODEX_THREAD_ID", "abc-123")]);
    let owned = resolve_owned_identity_from(&get, None, None);
    assert_eq!(owned.session_id.as_deref(), Some("abc-123"));
    assert_eq!(owned.harness.as_deref(), Some("codex"));
    assert_eq!(owned.disposition, OwnedDisposition::Single);

    let get = env_of(&[
        ("CODEX_THREAD_ID", "abc-123"),
        ("CLAUDE_CODE_SESSION_ID", "uuid-claude"),
    ]);
    let owned = resolve_owned_identity_from(&get, None, None);
    assert_eq!(owned.session_id, None);
    assert_eq!(owned.harness, None);
    assert_eq!(owned.disposition, OwnedDisposition::Ambiguous);

    let get = env_of(&[
        ("CODEX_THREAD_ID", "abc-123"),
        ("CODEX_SESSION_ID", "zzz-999"),
    ]);
    let owned = resolve_owned_identity_from(&get, None, None);
    assert_eq!(owned.session_id, None);
    assert_eq!(owned.disposition, OwnedDisposition::Ambiguous);

    let get = env_of(&[
        ("FNO_HARNESS_NAME", "claude"),
        ("FNO_HARNESS_SESSION_ID", "uuid-1"),
        ("CLAUDE_CODE_SESSION_ID", "uuid-1"),
    ]);
    let prove: ProveHook = &|_, _| Some(true);
    let collide: CollideHook = &|_, _| Some("someone-else".to_string());
    let owned = resolve_owned_identity_from(&get, Some(prove), Some(collide));
    assert_eq!(owned.session_id.as_deref(), Some("uuid-1"));
    // Proof is self: a live row holding this id is the session's own row.
    assert!(owned.rejected.is_empty(), "{:?}", owned.rejected);

    let get = env_of(&[
        ("FNO_HARNESS_NAME", "claude"),
        ("FNO_HARNESS_SESSION_ID", "uuid-2"),
    ]);
    let collide: CollideHook = &|_, _| Some("owner-x".to_string());
    let owned = resolve_owned_identity_from(&get, None, Some(collide));
    assert_eq!(owned.disposition, OwnedDisposition::Ambiguous);
    assert_eq!(owned.rejected.len(), 1);
    assert_eq!(owned.rejected[0].owner.as_deref(), Some("owner-x"));

    let get = env_of(&[("FNO_HARNESS_NAME", "")]);
    let owned = resolve_owned_identity_from(&get, None, None);
    assert_eq!(owned.disposition, OwnedDisposition::Invalid);

    let get = env_of(&[]);
    let owned = resolve_owned_identity_from(&get, None, None);
    assert_eq!(owned.disposition, OwnedDisposition::Empty);

    let get = env_of(&[
        ("CODEX_THREAD_ID", "foreign-thread"),
        ("CLAUDE_CODE_SESSION_ID", "mine"),
    ]);
    let prove: ProveHook = &|h, _| if h == "claude" { Some(true) } else { None };
    let owned = resolve_owned_identity_from(&get, Some(prove), None);
    assert_eq!(owned.session_id.as_deref(), Some("mine"));
    assert_eq!(owned.harness.as_deref(), Some("claude"));
    assert_eq!(owned.disposition, OwnedDisposition::Proven);

    assert_eq!(session_identity_key("ses_ABC"), "ses_ABC");
    assert_eq!(
        session_identity_key("ABC-DEF"),
        session_identity_key("abc-def")
    );

    // The id-shape helper is exercised in spawn_contract tests; here we
    // pin the cross-module contract: the door validates a proven session
    // parent and refuses a shape contradiction.
    use crate::spawn_contract::{
        validate, SessionRef, SpawnHow, SpawnOrigin, SpawnOwner, SpawnRequest, SpawnWork,
    };
    let req = SpawnRequest::new(
        SpawnOrigin::Session {
            parent: SessionRef {
                harness: "claude".into(),
                session_id: "0f0e7865-86b8-4a9e-8d99-6bd94b0ea9c9".into(),
                cwd: "/repo".into(),
            },
            invocation: None,
        },
        SpawnOwner::Operator {
            tty: "/dev/ttys001".into(),
        },
        SpawnHow::new("claude", "bg"),
        SpawnWork::new("w", "seed", "/repo"),
    );
    assert!(validate(&req).is_ok());
}

fn proc_row(pid: u32, ppid: u32, command: &str) -> ProcRow {
    ProcRow {
        pid,
        ppid,
        state: 'S',
        elapsed_s: 1,
        cpu_pct: 0.0,
        rss_kb: 0,
        command: command.to_string(),
    }
}

fn table_of(rows: &[ProcRow]) -> BTreeMap<u32, ProcRow> {
    rows.iter().map(|r| (r.pid, r.clone())).collect()
}

// The three measured pool shapes (2026-09-17 `ps -eo pid,ppid,command`).
const BG_SPARE: &str =
    "claude bg-spare --bg-spare /tmp/cc-daemon-501/608d3bdb/spare/6cd18353.claim.sock";
const DAEMON: &str = "/home/u/.local/bin/claude daemon run --origin transient --spawned-by {}";
const REAL_SESSION: &str =
    "/home/u/.local/share/claude/versions/2.1.0 --resume /tmp/s/abc123.jsonl --name w";

#[test]
fn session_identity_refuses_a_spare_ancestor() {
    // The walk answers the NEAREST harness ancestor: opencode sits nearer
    // than claude (claude spawned a shell that launched opencode), so the
    // walk stops at opencode, which is what makes whoami read opencode
    // from inside one.
    let table = table_of(&[
        proc_row(100, 90, "zsh -l"),
        proc_row(90, 80, "opencode"),
        proc_row(80, 70, REAL_SESSION),
    ]);
    assert_eq!(
        session_identity_from_table(&table, 100),
        Some((90, "opencode"))
    );
    // A thread worker's tool shells hang off a pooled bg-spare: the walk
    // must refuse, not continue to the daemon (pool machinery too) and
    // not pin the claim to machinery that outlives every session.
    let table = table_of(&[
        proc_row(100, 90, "bash -c fno agent claim acquire"),
        proc_row(90, 80, BG_SPARE),
        proc_row(80, 1, DAEMON),
    ]);
    assert_eq!(session_identity_from_table(&table, 100), None);
}

#[test]
fn ambient_stamp_pair_answers_both_halves() {
    // The moved Python stamp rules: a valid pair leads; a dead stamped
    // pid or an unknown harness name fails closed to the walk. The census
    // override is a spare chain, so ONLY a valid stamp can answer.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let saved_pid = std::env::var_os("FNO_SESSION_PID");
    let saved_harness = std::env::var_os("FNO_SESSION_HARNESS");
    let saved_table = TEST_ANCESTRY_TABLE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    *TEST_ANCESTRY_TABLE
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(table_of(&[
        proc_row(100, 90, "bash -c fno agent claim acquire"),
        proc_row(90, 80, BG_SPARE),
    ]));
    let me = std::process::id();
    std::env::set_var("FNO_SESSION_PID", me.to_string());
    std::env::set_var("FNO_SESSION_HARNESS", "claude");
    assert_eq!(
        session_identity_ambient(100),
        (Some(me), Some("claude")),
        "the valid pair answers both halves without a walk"
    );
    // A dead stamped pid: the pair is ignored, the walk refuses -> None.
    let corpse = {
        let mut candidate = 4_194_300u32;
        while Pid::new(candidate).is_some_and(|p| p.probe()) {
            candidate += 1;
        }
        candidate
    };
    std::env::set_var("FNO_SESSION_PID", corpse.to_string());
    assert_eq!(
        session_identity_ambient(100),
        (None, Some("claude")),
        "the harness walk behind the spare still proves claude"
    );
    // An unknown harness name invalidates the pair the same way.
    std::env::set_var("FNO_SESSION_PID", me.to_string());
    std::env::set_var("FNO_SESSION_HARNESS", "not-a-harness");
    assert_eq!(
        session_identity_ambient(100),
        (Some(me), Some("claude")),
        "pid stamp stands alone; harness falls to the walk, not the forgery"
    );
    match saved_pid {
        Some(v) => std::env::set_var("FNO_SESSION_PID", v),
        None => std::env::remove_var("FNO_SESSION_PID"),
    }
    match saved_harness {
        Some(v) => std::env::set_var("FNO_SESSION_HARNESS", v),
        None => std::env::remove_var("FNO_SESSION_HARNESS"),
    }
    *TEST_ANCESTRY_TABLE
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = saved_table;
}

#[test]
fn only_a_full_walk_with_no_harness_proves_a_plain_terminal() {
    let row = |pid: u32, ppid: u32, command: &str| {
        let proc_row = ProcRow {
            pid,
            ppid,
            state: 'S',
            elapsed_s: 0,
            cpu_pct: 0.0,
            rss_kb: 0,
            command: command.to_string(),
        };
        (pid, proc_row)
    };
    // The table skips root's rows: a real terminal's login and launchd.
    let root_rows = |pid: u32| match pid {
        70 => Some((1, "login".to_string())),
        1 => Some((0, "launchd".to_string())),
        _ => None,
    };
    let sandboxed = |_: u32| None;
    let terminal = BTreeMap::from([
        row(50, 70, "/Applications/Ghostty.app/Contents/MacOS/ghostty"),
        row(60, 50, "-zsh"),
    ]);
    assert!(walk_finds_no_harness_from_table(&terminal, &root_rows, 60));
    // A sandboxed walk loses a row: it cannot tell, so it proves nothing.
    assert!(!walk_finds_no_harness_from_table(&terminal, &sandboxed, 60));
    // A thread worker's shell walks through the shared codex daemon.
    let thread_worker = BTreeMap::from([
        row(50, 1, "/opt/bin/codex app-server --listen unix"),
        row(60, 50, "/bin/zsh -c fno whoami"),
    ]);
    assert!(!walk_finds_no_harness_from_table(
        &thread_worker,
        &root_rows,
        60
    ));
}

#[test]
fn specimen_d1aec0d9_never_resolves_neighbour_ed2495bd() {
    use std::collections::BTreeSet;
    let none = BTreeSet::new();
    // A markerless claude process shares its cwd with the neighbour's
    // claude row; the row never names it.
    assert!(!spawn_row_adoptable("claude", None, &none, false));
    assert!(!spawn_row_adoptable("claude", Some("claude"), &none, false));
    // A redispatched worker's own marker names its row, so it still adopts.
    let claude_marker = BTreeSet::from(["claude"]);
    assert!(spawn_row_adoptable(
        "claude",
        Some("claude"),
        &claude_marker,
        true
    ));
    // A codex worker's walk lands on the shared daemon, so its own row still names it.
    assert!(spawn_row_adoptable("codex", None, &none, false));
    assert!(spawn_row_adoptable("codex", Some("codex"), &none, false));
    // A walk or marker from another family still refuses the row.
    assert!(!spawn_row_adoptable("codex", Some("claude"), &none, false));
    assert!(!spawn_row_adoptable("codex", None, &claude_marker, false));
}
