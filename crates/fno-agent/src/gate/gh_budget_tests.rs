use super::*;

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

/// The injected spawn-admit seam: tests pin a temp ledger, a fixed
/// clock and a small cap through the shape the production entry takes.
fn admit_spawn_at(
    path: &Path,
    now: i64,
    cap: u32,
    program: &OsStr,
    args: &[String],
) -> Option<String> {
    if !is_github_program(program) {
        return None;
    }
    let verdict = admit(path, args, now, cap);
    if verdict.admitted {
        None
    } else {
        verdict.refusal
    }
}

/// The injected core-stamp seam.
fn record_core_at(path: &Path, remaining: i64, reset_epoch_s: i64, now: i64) {
    let (_lock, locked) = ledger_lock(Some(path));
    record_core_locked(&locked, remaining, reset_epoch_s, now);
}

/// A held flock must name itself fast instead of queueing the next shim
/// call behind a blocking LOCK_EX. The bound is driven through the
/// parametric form so the test waits 2ms, not the real 2s; the released
/// lock must free for the next caller.
#[test]
fn a_held_flock_names_itself_instead_of_queueing() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("github-request-budget.json.lock");
    let held = FileLock::try_acquire(&path).expect("the first caller takes the lock");
    let started = std::time::Instant::now();
    let err =
        FileLock::try_acquire_with(&path, 2, 1).expect_err("a held lock refuses the second caller");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "the bound is short, not a blocking wait: {:?}",
        started.elapsed()
    );
    assert!(
        err.contains("locked elsewhere"),
        "the error names the wait: {err}"
    );
    drop(held);
    assert!(
        FileLock::try_acquire(&path).is_ok(),
        "the lock frees for the next caller"
    );
}

/// A flock held through a leaked descriptor outlives its holder. The lock
/// file names a pid that is gone, so the next taker unlinks it and locks a
/// fresh inode instead of degrading until a hand `rm`.
#[test]
fn a_lock_stamped_by_a_dead_pid_is_stolen() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("pr-status.lock");
    let _leaked = FileLock::try_acquire(&path).expect("the first caller takes the lock");
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let dead_pid = child.id();
    child.wait().unwrap();
    std::fs::write(&path, dead_pid.to_string()).unwrap();
    let taken = FileLock::try_acquire_with(&path, 2, 1);
    assert!(taken.is_ok(), "a dead holder's lock is stolen: {taken:?}");
}

#[test]
fn backoff_holds_this_token_with_one_half_open_probe() {
    // AC2-EDGE: a refusal at t=0 opens a 60s window; a second
    // refusal inside it widens nothing; the +20s admit is the half-open
    // probe; the +35s admit is refused `backoff`; a 0-point version probe
    // at +40s admits and writes nothing.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("budget.json");
    let t0 = 1_760_000_000_000i64;
    record_refusal(&path, t0, "secondary", "unknown").unwrap();
    // A second caller (a different session, same machine ledger) reporting
    // the same refusal widens nothing: the budget is per machine token,
    // never session-scoped.
    record_refusal(&path, t0 + 10_000, "secondary", "unknown").unwrap();
    let (ledger, _) = read_ledger(&path);
    assert_eq!(ledger.backoff_until_ms, t0 + 60_000);

    let v = admit(&path, &argv(&["api", "user"]), t0 + 20_000, 450);
    assert!(v.admitted, "the half-open probe passes");
    let v = admit(&path, &argv(&["api", "user"]), t0 + 35_000, 450);
    assert!(!v.admitted);
    assert_eq!(v.cause, Some("backoff"));

    let before = std::fs::read(&path).unwrap();
    let v = admit(&path, &argv(&["--version"]), t0 + 40_000, 450);
    assert!(v.admitted);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "0-point admit writes nothing"
    );
}

#[test]
fn a_live_hold_routes_other_channels_and_refuses_the_same_token() {
    // Law: a hold is this token's own refusal, and a call on another
    // channel goes out. A ledger pinned at step 4 by an older binary
    // opens only the base window; a peer's hold is never read.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("budget.json");
    let t0 = 1_760_000_000_000i64;
    std::fs::write(
            &path,
            r#"{"stamps":[],"backoff_until_ms":1760000900000,"backoff_step":4,"refusal_kind":"secondary","last_refusal_ms":1760000000000,"last_half_open_ms":0}"#,
        )
        .unwrap();
    // The pinned hold expired at its own deadline: admitted.
    let v = admit(
        &path,
        &argv(&["api", "repos/o/r/pulls/1"]),
        t0 + 900_000,
        450,
    );
    assert!(v.admitted, "an expired own hold admits");

    record_refusal(&path, t0 + 900_001, "core", "unknown").unwrap();
    let (ledger, _) = read_ledger(&path);
    assert_eq!(ledger.backoff_until_ms, t0 + 900_001 + 60_000);
    assert_eq!(snapshot(&path, t0 + 900_001).refusal_kind, "core");
    let t1 = t0 + 900_002;
    // The first call in the window takes the half-open probe slot.
    assert!(admit(&path, &argv(&["api", "user"]), t1, 450).admitted);

    let rest = argv(&["api", "repos/o/r/pulls/1"]);
    let v = admit(&path, &rest, t1 + 1_000, 450);
    assert_eq!(v.cause, Some("backoff"), "the same token stays held");
    let line = v.refusal.unwrap();
    assert!(
        line.contains("held locally") && line.contains("no other channel"),
        "{line}"
    );

    let v = admit_routed(&path, &rest, t1 + 2_000, 450, &|| true);
    assert!(v.admitted, "a call on another token goes out");
    let gql = argv(&["api", "graphql", "-f", "query=query{viewer{login}}"]);
    assert!(
        admit(&path, &gql, t1 + 3_000, 450).admitted,
        "a core-only hold leaves GraphQL open"
    );

    record_refusal(&path, t1 + 120_000, "secondary", "unknown").unwrap();
    assert!(
        admit(&path, &rest, t1 + 120_500, 450).admitted,
        "probe slot"
    );
    let v = admit(&path, &gql, t1 + 121_000, 450);
    assert_eq!(v.cause, Some("backoff"), "a secondary hold covers GraphQL");
}

#[test]
fn refusal_kind_defaults_to_unknown_for_older_ledgers() {
    // AC2-EDGE: a ledger written before the kind field existed reads
    // unknown, and a refusal recorded with no kind stamps unknown.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("budget.json");
    std::fs::write(
            &path,
            r#"{"stamps":[],"backoff_until_ms":0,"backoff_step":0,"last_refusal_ms":0,"last_half_open_ms":0}"#,
        )
        .unwrap();
    record_refusal(&path, 1_760_000_000_000, "unknown", "unknown").unwrap();
    let (ledger, _) = read_ledger(&path);
    assert_eq!(ledger.refusal_kind, "unknown");
    assert_eq!(ledger.backoff_step, 0, "a first refusal opens at the base");
    assert_eq!(ledger.backoff_until_ms, 1_760_000_000_000 + 60_000);
}

#[test]
fn an_app_channel_hold_binds_no_local_call_and_the_injector_routes_to_user() {
    // The mirror of the user-to-app route: a hold keyed "app" is the
    // installation bucket's own refusal. It binds no call locally - the
    // user bucket carries no hold, so a user call goes out, and an
    // App-visible read is routed to the user token at the injector
    // (app_channel_held). Refusing it would strand an open channel.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("budget.json");
    let t0 = 1_760_000_000_000i64;
    record_refusal(&path, t0, "secondary", "app").unwrap();
    let (ledger, _) = read_ledger(&path);
    assert_eq!(ledger.refusal_channel, "app");
    assert_eq!(snapshot(&path, t0 + 1_000).refusal_channel, "app");

    let user_read = argv(&["api", "repos/o/r/pulls/1"]);
    let v = admit(&path, &user_read, t0 + 1_000, 450);
    assert!(v.admitted, "a user call is not bound by an app hold: {v:?}");
    let v = admit_routed(&path, &user_read, t0 + 2_000, 450, &|| true);
    assert!(
        v.admitted,
        "an App-visible read routes to the open user channel: {v:?}"
    );

    // The hold still expires at its own deadline, and a later user
    // refusal re-keys it: one hold window, the live key stands until
    // then.
    record_refusal(&path, t0 + 60_000, "core", "user").unwrap();
    let v = admit(&path, &user_read, t0 + 61_000, 450);
    assert!(v.admitted, "the first call under the hold is the probe");
    let v = admit(&path, &user_read, t0 + 62_000, 450);
    assert_eq!(
        v.cause,
        Some("backoff"),
        "the re-keyed hold binds user calls"
    );
    assert_eq!(snapshot(&path, t0 + 61_000).refusal_channel, "user");
}

#[test]
fn a_user_channel_refusal_names_the_held_channel_and_its_reset() {
    // AC: the refusal names each channel and its reset time. A
    // user-keyed core hold names the user token's bucket; the backoff
    // line keeps its no-other-channel sentence (still true: the call is
    // not App-visible).
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("budget.json");
    let t0 = 1_760_000_000_000i64;
    record_refusal(&path, t0, "core", "user").unwrap();
    let v = admit(&path, &argv(&["api", "user"]), t0 + 20_000, 450);
    assert!(v.admitted, "the half-open probe passes");
    let v = admit(&path, &argv(&["api", "user"]), t0 + 35_000, 450);
    assert!(!v.admitted);
    let line = v.refusal.unwrap();
    assert!(line.contains("held locally"), "{line}");
    assert!(line.contains("user token"), "{line}");
    assert!(
        line.contains("resets in") || line.contains("backoff"),
        "{line}"
    );
    assert!(
        !line.contains("HTTP 403"),
        "the 403 marker stays out: {line}"
    );

    let v = admit(
        &path,
        &argv(&["api", "repos/o/r/pulls/1"]),
        t0 + 900_000,
        450,
    );
    assert!(v.admitted, "the hold expired");
}

#[test]
fn the_refusal_channel_defaults_to_unknown_and_holds_non_app_calls() {
    // An older ledger carries no refusal_channel. It reads unknown and
    // holds exactly what the channel-blind gate held: the non-App
    // calls. An App-visible call rides another token, so it goes out
    // as before.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("budget.json");
    let t0 = 1_760_000_000_000i64;
    std::fs::write(
            &path,
            r#"{"stamps":[],"backoff_until_ms":1760000600000,"backoff_step":0,"last_refusal_ms":1759999540000,"last_half_open_ms":1760000000000}"#,
        )
        .unwrap();
    let s = snapshot(&path, t0);
    assert_eq!(s.refusal_channel, "unknown");
    let v = admit(&path, &argv(&["api", "user"]), t0, 450);
    assert_eq!(v.cause, Some("backoff"), "a non-App call stays held");
    let v = admit_routed(&path, &argv(&["api", "user"]), t0 + 1_000, 450, &|| true);
    assert!(v.admitted, "an App call rides the other token");
}

#[test]
fn app_channel_held_answers_only_under_an_app_keyed_live_hold() {
    // The injector's routing word: true only when the live hold is
    // keyed "app" (the user bucket is then free by construction - one
    // hold window), and disarmed under a unit-test build like the
    // admission consult.
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let _state = DoorEnvGuard::set("FNO_STATE_DIR", tmp.path().as_os_str());
    let ledger = ledger_path();
    std::fs::create_dir_all(ledger.parent().unwrap()).unwrap();
    let now = now_ms();
    let stage = |channel: &str, until_ms: i64| {
        std::fs::write(
                &ledger,
                format!(
                    r#"{{"stamps":[],"backoff_until_ms":{until_ms},"backoff_step":0,"refusal_kind":"secondary","refusal_channel":"{channel}","last_refusal_ms":{},"last_half_open_ms":{}}}"#,
                    now - 1_000,
                    now
                ),
            )
            .unwrap();
    };

    // Disarmed (no FNO_GH_BUDGET_TEST_ARMED): the consult answers false
    // whatever the ledger says.
    stage("app", now + 60_000);
    assert!(!app_channel_held(), "disarmed consult stays false");

    let _armed = DoorEnvGuard::set("FNO_GH_BUDGET_TEST_ARMED", std::ffi::OsStr::new("1"));
    assert!(app_channel_held(), "an app-keyed live hold routes");

    stage("user", now + 60_000);
    assert!(!app_channel_held(), "a user-keyed hold does not route");

    stage("app", now - 1_000);
    assert!(!app_channel_held(), "an expired hold does not route");
}

#[test]
fn admit_spawn_refuses_github_programs_only() {
    // A live backoff with the half-open probe spent (the shape the
    // 2026-10-15 fleet repro seeded): every 1-point gh ask refuses,
    // other programs never consult the ledger, and a 0-point gh shape
    // admits without a write.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("budget.json");
    let now = 1_760_000_000_000i64;
    std::fs::write(
            &path,
            r#"{"stamps":[],"backoff_until_ms":1760000600000,"backoff_step":0,"last_refusal_ms":1759999540000,"last_half_open_ms":1760000000000}"#,
        )
        .unwrap();
    let gh = std::ffi::OsStr::new("gh");
    let args = &["api".to_string(), "user".to_string()];
    let line = admit_spawn_at(&path, now, 450, gh, args).expect("gh refuses under the backoff");
    assert!(line.contains("gh budget:"), "line: {line}");

    // An absolute path and the internal coverage adapter are the same
    // traffic under other names.
    let abs = std::ffi::OsStr::new("/opt/homebrew/bin/gh");
    assert!(
        admit_spawn_at(&path, now, 450, abs, args).is_some(),
        "an absolute gh path refuses too"
    );
    let adapter = std::ffi::OsStr::new("fno-gh-coverage");
    let pr_view = &["pr".to_string(), "view".to_string()];
    assert!(
        admit_spawn_at(&path, now, 450, adapter, pr_view).is_some(),
        "the coverage adapter refuses too"
    );

    // git never reaches the ledger; `gh --version` is a 0-point shape
    // that admits untouched. Neither writes a stamp.
    let before = std::fs::read(&path).unwrap();
    let git = std::ffi::OsStr::new("git");
    assert!(admit_spawn_at(&path, now, 450, git, &["status".to_string()]).is_none());
    assert!(admit_spawn_at(&path, now, 450, gh, &["--version".to_string()]).is_none());
    assert_eq!(std::fs::read(&path).unwrap(), before, "no stamp for either");
}

#[test]
fn child_charges_names_consulting_children_for_agents_only() {
    // The stand-down table: an adapter name is a consulting child for an
    // agent and never for anyone else; a bare gh stands down only when
    // its first PATH hit resolves inside the proxy dir; every
    // unresolvable or outside shape charges.
    let tmp = tempfile::tempdir().unwrap();
    let proxy_dir = tmp.path().join("proxy");
    let other_dir = tmp.path().join("other");
    std::fs::create_dir(&proxy_dir).unwrap();
    std::fs::create_dir(&other_dir).unwrap();
    crate::write_exec_stub(&proxy_dir, "gh", "#!/bin/sh\nexit 0\n");
    crate::write_exec_stub(&other_dir, "gh", "#!/bin/sh\nexit 0\n");
    crate::write_exec_stub(&proxy_dir, "fno-gh-proxy", "#!/bin/sh\nexit 0\n");
    let proxy_path: std::ffi::OsString = proxy_dir.clone().into_os_string();
    let other_path: std::ffi::OsString = other_dir.clone().into_os_string();
    let adapter = std::ffi::OsStr::new("fno-gh-coverage");
    let shim = std::ffi::OsStr::new("fno-gh-proxy");
    let gh = std::ffi::OsStr::new("gh");
    let abs = std::ffi::OsStr::new("/opt/homebrew/bin/gh");

    // An adapter stands down for an agent and charges for everyone else.
    assert!(child_charges_at(
        adapter,
        true,
        Some(&proxy_dir),
        Some(&proxy_path)
    ));
    assert!(!child_charges_at(
        adapter,
        false,
        Some(&proxy_dir),
        Some(&proxy_path)
    ));
    // The proxy shim itself consults through the Python doors.
    assert!(child_charges_at(
        shim,
        true,
        Some(&proxy_dir),
        Some(&proxy_path)
    ));
    // A bare gh whose first PATH hit is the proxy shim is a consulting
    // child; the same bare gh found elsewhere is unknown traffic.
    assert!(child_charges_at(
        gh,
        true,
        Some(&proxy_dir),
        Some(&proxy_path)
    ));
    assert!(!child_charges_at(
        gh,
        true,
        Some(&proxy_dir),
        Some(&other_path)
    ));
    // No proxy dir, no resolution, and any absolute gh outside the
    // proxy dir all charge: unknown always means charge.
    assert!(!child_charges_at(gh, true, None, Some(&proxy_path)));
    assert!(!child_charges_at(
        abs,
        true,
        Some(&proxy_dir),
        Some(&proxy_path)
    ));
    assert!(!child_charges_at(gh, true, Some(&proxy_dir), None));
}

/// Sets one env var for a door test and restores the previous value on
/// drop, so a failing assert cannot poison the process env for sibling
/// tests. Caller-kind tests must hold the shared env lock first.
struct DoorEnvGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);
impl DoorEnvGuard {
    fn set(key: &'static str, value: &std::ffi::OsStr) -> Self {
        let guard = DoorEnvGuard(vec![(key, std::env::var_os(key))]);
        std::env::set_var(key, value);
        guard
    }
}
impl Drop for DoorEnvGuard {
    fn drop(&mut self) {
        for (key, value) in &self.0 {
            match value {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }
}

/// Seeds a hermetic ledger (FNO_STATE_DIR) with a live backoff whose
/// half-open probe is already spent, so any consult refuses: Some from
/// a door proves the consult happened, None under the same ledger
/// proves the stand-down, and a foreign consult from a sibling test
/// thread cannot flip either observable.
fn seed_backoff_ledger(state: &std::path::Path) -> std::path::PathBuf {
    let locks = state.join("locks");
    std::fs::create_dir_all(&locks).unwrap();
    let path = locks.join("github-request-budget.json");
    let now_ms = now_ms();
    std::fs::write(
            &path,
            format!(
                r#"{{"stamps":[],"backoff_until_ms":{},"backoff_step":0,"last_refusal_ms":{},"last_half_open_ms":{}}}"#,
                now_ms + 120_000,
                now_ms - 1_000,
                now_ms
            ),
        )
        .unwrap();
    path
}

#[test]
fn admit_spawn_charges_by_caller_kind() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let proxy = tmp.path().join("proxy");
    let other = tmp.path().join("other");
    std::fs::create_dir(&proxy).unwrap();
    std::fs::create_dir(&other).unwrap();
    crate::write_exec_stub(&proxy, "gh", "#!/bin/sh\nexit 0\n");
    crate::write_exec_stub(&other, "gh", "#!/bin/sh\nexit 0\n");
    let _state = DoorEnvGuard::set("FNO_STATE_DIR", tmp.path().join("state").as_os_str());
    let _armed = DoorEnvGuard::set("FNO_GH_BUDGET_TEST_ARMED", std::ffi::OsStr::new("1"));
    let _proxy = DoorEnvGuard::set("FNO_GH_PROXY_DIR", proxy.as_os_str());
    seed_backoff_ledger(&tmp.path().join("state"));
    let args = &["api".to_string(), "user".to_string()];
    let gh = std::ffi::OsStr::new("gh");

    // User origin: the transport charges regardless of where gh sits.
    let _attended = DoorEnvGuard::set("CLAUDE_CODE_SESSION_ATTENDED", std::ffi::OsStr::new("1"));
    let _path = DoorEnvGuard::set("PATH", proxy.as_os_str());
    assert!(
        admit_spawn(gh, args).is_some(),
        "a user-origin spawn keeps the transport consult"
    );
    drop(_path);

    // Agent origin, bare gh first hit inside the proxy: the child
    // consults, so the transport stands down under a live backoff.
    let _agent = crate::spawn_gate_admission::AgentSelfFixture::set();
    let _path = DoorEnvGuard::set("PATH", proxy.as_os_str());
    assert!(
        admit_spawn(gh, args).is_none(),
        "a consulting child stands the transport down"
    );
    // An adapter name is a consulting child at any PATH.
    let adapter = std::ffi::OsStr::new("fno-gh-coverage");
    assert!(
        admit_spawn(adapter, args).is_none(),
        "an adapter spawn stands the transport down"
    );
    drop(_path);

    // Agent origin, gh resolving outside the proxy: unknown means the
    // transport charges, and the seeded backoff refuses it.
    let _path = DoorEnvGuard::set("PATH", other.as_os_str());
    assert!(
        admit_spawn(gh, args).is_some(),
        "an unresolvable-as-child spawn keeps the consult"
    );
}

#[test]
fn auth_status_reads_zero_points_and_other_auth_subcommands_charge() {
    let argv = |words: &[&str]| words.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        points_for(&argv(&["auth", "status", "--json", "hosts"])),
        0,
        "the login read is exempt so it cannot re-enter admit"
    );
    assert_eq!(points_for(&argv(&["auth", "refresh"])), 1);
}

#[test]
fn core_gate_refuses_at_zero_stands_down_pollers_and_never_outlives_its_reset() {
    // AC3-HP: an exhausted bucket refuses the core read with the
    // reset-shaped retry, never the GraphQL read.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("budget.json");
    let now = 1_760_000_000_000i64;
    record_core_at(&path, 0, now / 1000 + 600, now);
    let core_read = argv(&["api", "repos/o/r/pulls/1"]);
    let v = admit(&path, &core_read, now, 450);
    assert!(!v.admitted);
    assert_eq!(v.cause, Some("core"));
    assert!((v.retry_after_s - 600).abs() <= 1);
    let graphql = argv(&["api", "graphql", "-f", "query=query { x }"]);
    let v = admit(&path, &graphql, now, 450);
    assert!(v.admitted, "GraphQL is a different bucket: {v:?}");

    // AC3-HP, the reserve: remaining 300 against the default 500
    // reserve refuses the poller and admits the merge. FNO_GH_CALLER
    // pins the label per call, so the test serializes on the env lock
    // and sets it around each admit.
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let path2 = tmp.path().join("budget2.json");
    record_core_at(&path2, 300, now / 1000 + 600, now);
    let wait_read = argv(&["api", "repos/o/r/pulls/7/reviews?per_page=100"]);
    std::env::set_var("FNO_GH_CALLER", "fno do pr wait");
    let v = admit(&path2, &wait_read, now, 450);
    assert!(!v.admitted);
    assert_eq!(v.cause, Some("core-reserve"));
    std::env::set_var("FNO_GH_CALLER", "fno do pr merge");
    let v = admit(&path2, &wait_read, now, 450);
    assert!(v.admitted, "the merge keeps the bucket's tail: {v:?}");
    std::env::remove_var("FNO_GH_CALLER");
    drop(_env);

    // AC3-EDGE: an exhausted reading whose reset has passed gates
    // nothing - an old exhaustion never outlives its reset.
    let path3 = tmp.path().join("budget3.json");
    record_core_at(&path3, 0, now / 1000 - 100, now);
    let v = admit(&path3, &core_read, now, 450);
    assert!(v.admitted, "a passed reset ignores core state: {v:?}");
}

#[test]
fn a_poll_class_caller_past_its_reference_still_admits_and_keeps_counting() {
    // The 2026-11-03 runaway (one unlabeled poller, 12,410 rows at
    // 4.5 Hz for 4.3 h) is why the per-caller spend is counted. Law
    // D3210 is why it refuses nothing: a poll-class caller past
    // POLLER_CAP_PER_MIN admits, and the caller's stamps keep the
    // spend visible to `status`.
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("budget.json");
    let now = 1_760_000_000_000i64;
    let read = argv(&["api", "repos/o/r/pulls/1"]);
    std::env::set_var("FNO_GH_CALLER", "unknown");
    for _ in 0..POLLER_CAP_PER_MIN {
        let v = admit(&path, &read, now, 450);
        assert!(
            v.admitted && v.cause.is_none(),
            "a poll caller past the reference line still admits: {v:?}"
        );
    }
    let (ledger, _) = read_ledger(&path);
    let caller_60s: i64 = ledger
        .caller_stamps
        .iter()
        .filter(|(t, l, _)| *l == "unknown" && now - *t < WINDOW_MS)
        .map(|(_, _, p)| *p as i64)
        .sum();
    assert_eq!(
        caller_60s, POLLER_CAP_PER_MIN as i64,
        "the caller's own telemetry counts every read"
    );

    // The window ages: the stamps prune, the spend reads fresh.
    let v = admit(&path, &read, now + WINDOW_MS as i64 + 1_000, 450);
    assert!(v.admitted, "a caller's window prunes: {v:?}");
    std::env::remove_var("FNO_GH_CALLER");
    drop(_env);
}

#[test]
fn a_machine_cap_past_its_reference_admits_and_the_window_counts_the_spend() {
    // The law's own specimen: fno refused 176 reads at 25 of 450
    // points while GitHub showed 4886 of 5000 left. Over-cap calls
    // go out; the window telemetry reads the true spend, never a
    // refusal.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("budget.json");
    let now = 1_760_000_000_000i64;
    let read = argv(&["api", "repos/o/r/pulls/1"]);
    let mut last = None;
    for _ in 0..6 {
        last = Some(admit(&path, &read, now, 5));
    }
    let v = last.unwrap();
    assert!(v.admitted, "a call past the cap admits: {v:?}");
    assert_eq!(v.cause, None);
    assert_eq!(
        v.points_60s, 6,
        "the window telemetry counts every point spent"
    );
    assert_eq!(read_ledger(&path).0.stamps.len(), 6, "each admit stamps");
}

#[test]
fn a_rate_limit_payload_stamps_the_core_bucket_and_engages_the_gate() {
    // The exempt probe's payload names both buckets; the core half is a
    // fresh account-wide reading. Parse: remaining and reset come off
    // /resources/core, and a payload without the bucket reads None.
    let reset_s = now_ms() / 1000 + 600;
    let payload = json!({
        "resources": {
            "core": {"limit": 5000, "used": 5000, "remaining": 0, "reset": reset_s},
            "graphql": {"remaining": 4900, "reset": reset_s},
        }
    });
    assert_eq!(core_from_rate_limit(&payload), Some((0, reset_s)));
    assert_eq!(core_from_rate_limit(&json!({"resources": {}})), None);

    // Limit 60 is GitHub's keyless bucket; a token reads 5000.
    let anonymous =
        json!({"resources": {"core": {"limit": 60, "remaining": 59, "reset": reset_s}}});
    assert!(is_anonymous_core(&anonymous), "limit 60 means no token");
    assert!(!is_anonymous_core(&payload), "limit 5000 is authed");
    assert!(!is_anonymous_core(&json!({"resources": {}})));

    // A tokenless failure is named; a token-bearing failure passes untouched.
    let keyless = "HTTP 403: API rate limit exceeded for 1.2.3.4. (But here's the good news: Authenticated requests get a higher rate limit.)";
    let named = name_anonymous_failure(keyless);
    assert!(named.starts_with("gh auth: no GitHub token"), "{named}");
    assert!(named.ends_with(keyless), "original text stays: {named}");
    assert!(name_anonymous_failure("HTTP 401: Requires authentication").starts_with("gh auth:"));
    let authed = "HTTP 403: API rate limit exceeded for user ID 1";
    assert_eq!(name_anonymous_failure(authed), authed);
    assert_eq!(
        name_anonymous_failure("HTTP 401: Bad credentials"),
        "HTTP 401: Bad credentials"
    );

    // The full entry under the real ledger: disarmed (the unit-test
    // default) it writes nothing anywhere; armed over a staged state
    // dir it stamps the ledger, and the gate holds the next core read.
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let _state = DoorEnvGuard::set("FNO_STATE_DIR", tmp.path().as_os_str());
    let ledger = ledger_path();
    record_core_from_rate_limit(&payload);
    assert!(!ledger.exists(), "a disarmed stamp writes nothing");

    let _armed = DoorEnvGuard::set("FNO_GH_BUDGET_TEST_ARMED", std::ffi::OsStr::new("1"));
    record_core_from_rate_limit(&payload);
    let (stamped, _) = read_ledger(&ledger);
    assert_eq!(stamped.core_remaining, 0);
    assert_eq!(stamped.core_reset_ms, reset_s * 1000);
    let v = admit_with(
        None,
        &argv(&["api", "repos/o/r/pulls/1"]),
        stamped.core_seen_ms,
        450,
        &|| false,
    );
    assert!(!v.admitted, "the fresh exhaustion holds the next core read");
    assert_eq!(v.cause, Some("core"));
}

#[test]
fn the_snapshot_reports_the_core_reading_age_and_freshness() {
    // AC: a positive reading past the freshness bound stops vouching
    // for the bucket, and a never-seen ledger reads unknown, never
    // fresh. This is the field the refusal downgrade consults.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("budget.json");
    let now = 1_760_000_000_000i64;
    record_core_at(&path, 4706, now / 1000 + 3_000, now);
    let s = snapshot(&path, now + 1_000);
    assert!(s.core_reading_fresh, "a just-stamped reading is fresh");
    assert_eq!(s.core_seen_age_s, 1);
    let s = snapshot(&path, now + CORE_READING_FRESH_MS + 2_000);
    assert!(!s.core_reading_fresh, "an old positive vouches for nothing");
    assert_eq!(s.core_seen_age_s, (CORE_READING_FRESH_MS + 2_000) / 1000);
    let empty = tmp.path().join("empty.json");
    let s = snapshot(&empty, now);
    assert_eq!(s.core_seen_age_s, -1);
    assert!(!s.core_reading_fresh);
    // A recent reading against a window that has already rolled over
    // describes a bucket that no longer exists: never fresh, no matter
    // how young it is (the boundary-downgrade finding).
    let rolled = tmp.path().join("rolled.json");
    record_core_at(&rolled, 4706, now / 1000 - 100, now);
    let s = snapshot(&rolled, now + 1_000);
    assert_eq!(s.core_seen_age_s, 1);
    assert!(
        !s.core_reading_fresh,
        "a past-reset reading vouches for nothing"
    );
}

// --- the guard against a new bare gh spawn ------------------------------

/// One production line carrying a bare gh constructor:
/// `Command::new("gh")`, `Command::new(&gh)`, `Command::new(gh)`, or
/// `Command::new("fno-gh-<lowercase>")`. Hand-rolled over the line text
/// so the gate needs no regex dependency.
fn bare_gh_constructor(line: &str) -> bool {
    let Some(pos) = line.find("Command::new(") else {
        return false;
    };
    let rest = line[pos + "Command::new(".len()..].trim_start();
    let rest = match rest.strip_prefix('&') {
        Some(r) => r.trim_start(),
        None => rest,
    };
    let after = if let Some(quoted) = rest.strip_prefix('"') {
        let Some(end) = quoted.find('"') else {
            return false;
        };
        let name = &quoted[..end];
        let named = name == "gh"
            || (name.starts_with("fno-gh-")
                && name["fno-gh-".len()..]
                    .chars()
                    .all(|c| c.is_ascii_lowercase()));
        if !named {
            return false;
        }
        &quoted[end + 1..]
    } else {
        let ident: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if ident != "gh" {
            return false;
        }
        &rest[ident.len()..]
    };
    after.trim_start().starts_with(')')
}

/// The cfg(test) items cut out by brace depth, the skipper
/// scripts/ci/check-mux-process-admission.sh uses. Returns (number,
/// line) so hits keep their on-disk line numbers.
fn production_lines(source: &str) -> Vec<(usize, String)> {
    let mut kept = Vec::new();
    let mut pending_test_item = false;
    let mut skip_depth: i64 = 0;
    for (idx, line) in source.lines().enumerate() {
        let stripped = line.trim();
        if skip_depth > 0 {
            skip_depth += line.matches('{').count() as i64 - line.matches('}').count() as i64;
            if skip_depth <= 0 {
                skip_depth = 0;
            }
            continue;
        }
        if pending_test_item {
            if stripped.is_empty() || stripped.starts_with("//") {
                continue;
            }
            pending_test_item = false;
            let depth = line.matches('{').count() as i64 - line.matches('}').count() as i64;
            if depth > 0 {
                skip_depth = depth;
            }
            continue;
        }
        if stripped == "#[cfg(test)]" {
            pending_test_item = true;
            continue;
        }
        kept.push((idx + 1, line.to_string()));
    }
    kept
}

fn fn_name_of(line: &str) -> Option<String> {
    let pos = line.find("fn ")?;
    let rest = &line[pos + 3..];
    let ident: String = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if ident.is_empty() {
        None
    } else {
        Some(ident)
    }
}

/// Every production `Command::new(gh...)` whose enclosing fn reaches no
/// admitting sink (`gh_budget::output(` or `bounded_cmd::output_with_timeout`),
/// minus the allowlist. Pure over the source so a mutated fixture can
/// drive it, in the shape `direct_wait_bypasses` established.
fn bare_gh_spawns(rel_path: &str, source: &str) -> Vec<String> {
    // Test files carry gh-named stubs by design; the walk skips them.
    if rel_path.contains("/tests/")
        || rel_path.ends_with("tests.rs")
        || rel_path.ends_with("_tests.rs")
    {
        return Vec::new();
    }
    let lines = production_lines(source);
    let hit_idxs: Vec<usize> = lines
        .iter()
        .enumerate()
        // A comment never spawns; a doc aside quoting the constructor
        // must not read as a violation.
        .filter(|(_, (_, line))| !line.trim_start().starts_with("//") && bare_gh_constructor(line))
        .map(|(i, _)| i)
        .collect();
    let mut violations = Vec::new();
    for &idx in &hit_idxs {
        // The fn runs from the last `fn ` line at or above the hit to
        // the next `fn ` line below it; the file top counts as one fn.
        // Comment lines never bound a fn: a `// fn foo()` aside must not
        // cut the body short of its admitting sink.
        let is_code = |l: &String| !l.trim_start().starts_with("//");
        let mut start = 0usize;
        let mut fn_name = String::new();
        for i in (0..=idx).rev() {
            if !is_code(&lines[i].1) {
                continue;
            }
            if let Some(name) = fn_name_of(&lines[i].1) {
                start = i;
                fn_name = name;
                break;
            }
        }
        let mut end = lines.len();
        for i in (idx + 1)..lines.len() {
            if is_code(&lines[i].1) && lines[i].1.contains("fn ") {
                end = i;
                break;
            }
        }
        let body = lines[start..end]
            .iter()
            .map(|(_, l)| l.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let behind_sink = body.contains("gh_budget::output(")
            || body.contains("bounded_cmd::output_with_timeout");
        // Allowlist (one site, one reason each):
        // - crates/fno/src/setup/setup_run.rs step_gh_auth: the `fno` crate
        //   cannot depend on fno-agent, and the one-time `gh auth
        //   status` probe carries no fleet identity (a human runs setup
        //   once).
        // - fno-agent/src/gate/merge_hold.rs disarm_command: the emergency
        //   auto-merge disarm must reach GitHub even under a fleet hold;
        //   an armed queue merging server-side is the outcome the hold
        //   exists to prevent.
        // - fno-agent/src/gate/github_app.rs token_for_read_argv_in: the
        //   Command is never spawned; it exists so injection_decision
        //   can read its env, args and cwd for the token decision.
        // - fno-agent/src/gate/gh_budget.rs local_gh_anonymous: the anonymity
        //   probe reads the rate limit under the quota lock. Admission
        //   could refuse the very read that diagnoses a held budget.
        let allowlist = [
            ("fno/src/setup/setup_run.rs", "step_gh_auth"),
            ("fno-agent/src/gate/merge_hold.rs", "disarm_command"),
            ("fno-agent/src/gate/github_app.rs", "token_for_read_argv_in"),
            ("fno-agent/src/gate/gh_budget.rs", "local_gh_anonymous"),
        ];
        let allowlisted = allowlist
            .iter()
            .any(|(p, f)| rel_path == *p && fn_name == *f);
        if !behind_sink && !allowlisted {
            let (number, line) = &lines[idx];
            violations.push(format!("{rel_path}:{number}: {line}"));
        }
    }
    violations
}

fn literal_hits(source: &str) -> Vec<(usize, String)> {
    production_lines(source)
        .into_iter()
        .filter(|(_, line)| !line.trim_start().starts_with("//") && bare_gh_constructor(line))
        .collect()
}

fn rs_files_under(
    dir: &std::path::Path,
    rel_base: &std::path::Path,
    out: &mut Vec<(String, String)>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rs_files_under(&path, rel_base, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            let rel = path
                .strip_prefix(rel_base)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            if let Ok(source) = std::fs::read_to_string(&path) {
                out.push((rel, source));
            }
        }
    }
}

#[test]
fn every_gh_spawn_sits_behind_the_budget_seam() {
    // (c) Every transport still carries its admission call in the
    // production half: a removed consult fails here before a spawn can
    // slip past it.
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let transports = [
        "src/bounded_cmd.rs",
        "src/gate/gate_probes.rs",
        "src/runtime/org_board/budget.rs",
        "src/gate/loopcheck/bounded_run.rs",
        "src/gate/pr_draft_ready.rs",
        "src/backlog/pr_link.rs",
        "src/runtime/operator_notice.rs",
    ];
    for rel in transports {
        let path = manifest.join(rel);
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let prod_text = production_lines(&source)
            .iter()
            .map(|(_, l)| l.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            prod_text.contains("gh_budget::admit_"),
            "transport {rel} lost its fleet-budget admission"
        );
    }

    let crates_dir = manifest.parent().unwrap().to_path_buf();
    let mut files = Vec::new();
    rs_files_under(&manifest.join("src"), &crates_dir, &mut files);
    rs_files_under(&crates_dir.join("fno/src"), &crates_dir, &mut files);

    let mut raw = 0usize;
    let mut violations = Vec::new();
    for (rel_path, source) in &files {
        raw += literal_hits(source).len();
        violations.extend(bare_gh_spawns(rel_path, source));
    }
    // (b) A wrong haystack must not read clean: the walk on the real
    // tree finds well over a dozen literal gh constructors.
    assert!(
        raw >= 12,
        "the haystack decayed: only {raw} literal gh constructors found"
    );

    // (a) The scanner refuses a bare fn and passes the same fn behind
    // the door.
    let bare =
        "fn f() {\n    std::process::Command::new(\"gh\").args([\"api\", \"x\"]).output();\n}\n";
    assert_eq!(bare_gh_spawns("x.rs", bare).len(), 1, "bare fn is a hit");
    let behind = "fn f() {\n    let cmd = std::process::Command::new(\"gh\");\n    let _ = crate::gh_budget::output(cmd);\n}\n";
    assert!(
        bare_gh_spawns("x.rs", behind).is_empty(),
        "fn behind the door passes"
    );

    assert!(
        violations.is_empty(),
        "bare gh spawns outside the fleet budget seam:\n{}\n\
             route each through crate::gh_budget::output or a bounded_cmd \
             transport, or add an allowlist entry with a reason",
        violations.join("\n")
    );
}

#[test]
fn the_gh_door_kills_a_stalled_child_at_its_budget() {
    let dir = tempfile::tempdir().unwrap();
    let stub = crate::write_exec_stub(dir.path(), "gh-stall", "#!/bin/bash\nsleep 30\n");
    let started = std::time::Instant::now();
    let out = output_within(std::process::Command::new(&stub), 1).expect("stub must spawn");
    assert!(!out.status.success(), "a killed child must read failed");
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
}
