//! Tests for the native `fno update` command. Unit-shaped: pure parsing,
//! marker IO, guard parsing, and verdict-row folding. Anything that shells to
//! cargo/uv belongs to the manual verify pass on a scratch CARGO_INSTALL_ROOT.

// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

use crate::doctor_update::*;

fn os(args: &[&str]) -> Vec<std::ffi::OsString> {
    args.iter().map(std::ffi::OsString::from).collect()
}

#[test]
fn classify_claims_update_and_no_other_root() {
    assert_eq!(classify(&os(&["update", "-N"])), Some(os(&["-N"])));
    assert_eq!(classify(&os(&["update"])), Some(os(&[])));
    assert_eq!(classify(&os(&["doctor", "bundle"])), None);
    assert_eq!(classify(&os(&["doctor"])), None);
    assert_eq!(classify(&os(&["version"])), None);
}

#[test]
fn only_no_source_without_a_marker_is_a_release_install() {
    let pin =
        |eligibility: &str| serde_json::json!({"decision": "refuse", "eligibility": eligibility});
    assert!(is_release_install(&pin("no_source"), None));
    assert!(!is_release_install(&pin("no_source"), Some("abc123")));
    assert!(!is_release_install(&pin("invalid_override"), None));
}

#[test]
fn receipt_channel_wins_only_over_the_cwd_derived_pin() {
    use crate::release_install::InstallChannel;
    let wheel = InstallChannel::Wheel {
        tool_root: PathBuf::from("/tools/fno"),
    };
    // The 2026-11-06 shape: a release install whose pin resolved the checkout
    // the shell sits in takes the release path, never a source reinstall of
    // that checkout.
    assert!(receipt_channel_wins(&wheel, Some("checkout")));
    assert!(receipt_channel_wins(
        &InstallChannel::Binary,
        Some("checkout")
    ));
    // Deliberate input and a source-channel exe keep the source path.
    for origin in ["explicit", "env", "cache", "candidate"] {
        assert!(!receipt_channel_wins(&wheel, Some(origin)), "{origin}");
    }
    assert!(!receipt_channel_wins(&wheel, None));
    assert!(!receipt_channel_wins(
        &InstallChannel::Other,
        Some("checkout")
    ));
}

#[test]
fn readiness_takes_the_release_world_exactly_where_run_does() {
    use crate::release_install::InstallChannel;
    let checkout = serde_json::json!({"origin": "checkout", "decision": "ok", "eligibility": "ok"});
    let no_source = serde_json::json!({"decision": "refuse", "eligibility": "no_source"});
    let explicit = serde_json::json!({"origin": "explicit", "decision": "ok", "eligibility": "ok"});
    // The reported bug: a binary install run inside a checkout is release-world
    // even with the rev marker present, so no source-pin rows or behind distance.
    assert!(release_world(
        &InstallChannel::Binary,
        Some(&checkout),
        Some("abc123")
    ));
    assert!(release_world(
        &InstallChannel::Binary,
        Some(&no_source),
        None
    ));
    // Deliberate source input keeps the source world.
    assert!(!release_world(
        &InstallChannel::Binary,
        Some(&explicit),
        Some("abc123")
    ));
    // An unresolved pin keeps the source-world degradation rows.
    assert!(!release_world(&InstallChannel::Binary, None, None));
    // An install `run` refuses is never reported as release.
    assert!(!release_world(
        &InstallChannel::Other,
        Some(&no_source),
        None
    ));
}

#[test]
fn release_guidance_names_the_release_command_never_a_source_pin() {
    let g = release_guidance("0.0.17", 2, true);
    assert_eq!(
        g,
        "release install 0.0.17 - `fno update` installs the newest release; the check does not touch 2 live shell(s)"
    );
    assert!(!g.contains("source"), "{g}");
    assert!(!g.contains("WIRE BUMP"), "{g}");
    assert!(release_guidance("0.0.17", 0, false).contains("an unknown number of live shells"));
}

#[test]
fn parse_args_reads_every_flag() {
    let f = parse_args(&os(&[
        "--source",
        "/tmp/src",
        "--dry-run",
        "--force",
        "--rust",
    ]))
    .expect("parses");
    assert_eq!(f.source, Some(PathBuf::from("/tmp/src")));
    assert!(f.dry_run && f.force && f.rust && !f.no_rust && !f.check);

    let f = parse_args(&os(&["-N", "-F", "--no-rust", "--check", "--published"])).expect("parses");
    assert!(f.dry_run && f.force && f.no_rust && f.check && f.published);
    assert_eq!(f.published_rev, None);

    // A rev after --published pins that build; a flag after it does not.
    let f = parse_args(&os(&["--published", "a3670af2", "-N"])).expect("parses");
    assert_eq!(f.published_rev.as_deref(), Some("a3670af2"));
    assert!(f.published && f.dry_run);
    let f = parse_args(&os(&["--published", "--no-restart"])).expect("parses");
    assert!(f.published && f.no_restart && f.published_rev.is_none());

    assert!(parse_args(&os(&["--bogus"])).is_err());
    assert!(parse_args(&os(&["--source"])).is_err());
}

#[test]
fn guard_reads_target_state_frontmatter() {
    let _g = crate::model_catalog::state_env_lock();
    let tmp = std::env::temp_dir().join(format!("fno-du-guard-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join(".fno")).unwrap();
    std::env::set_var("FNO_REPO_ROOT", &tmp);

    std::fs::write(
        tmp.join(".fno").join("target-state.md"),
        "---\nstatus: IN_PROGRESS\n---\nbody\n",
    )
    .unwrap();
    assert!(target_in_progress());

    std::fs::write(
        tmp.join(".fno").join("target-state.md"),
        "---\nstatus: COMPLETE\n---\nbody\n",
    )
    .unwrap();
    assert!(!target_in_progress());

    // No file: the gate is open.
    std::fs::remove_file(tmp.join(".fno").join("target-state.md")).unwrap();
    assert!(!target_in_progress());

    // Unreadable hides an active loop: fail safe as IN_PROGRESS.
    std::fs::write(
        tmp.join(".fno").join("target-state.md"),
        "---\nstatus: IN_PROGRESS\n---\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            tmp.join(".fno").join("target-state.md"),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        assert!(target_in_progress());
        std::fs::set_permissions(
            tmp.join(".fno").join("target-state.md"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
    }

    std::env::remove_var("FNO_REPO_ROOT");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn marker_write_read_round_trip_is_atomic_and_trimmed() {
    let tmp = std::env::temp_dir().join(format!("fno-du-marker-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let path = tmp.join("nested").join("installed-rev");
    write_marker(&path, "abc12345").unwrap();
    assert_eq!(read_marker(&path).as_deref(), Some("abc12345"));
    // A missing marker reads None, never an empty string.
    assert_eq!(read_marker(&tmp.join("absent")), None);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn component_lines_extract_only_non_fresh_rows() {
    let report: Value = serde_json::json!({
        "converged": false,
        "components": [
            {"component": "fno-agent", "status": "fresh", "line": "fresh line"},
            {"component": "fno", "status": "stale", "line": "image is stale"},
            {"component": "fno-app", "status": "absent", "line": "app absent"}
        ]
    });
    let lines = component_lines(Some(&report), "fno update");
    assert_eq!(
        lines,
        vec!["fno update: image is stale", "fno update: app absent"]
    );
    // A None report carries no rows: the call site names the path instead.
    assert!(component_lines(None, "fno update").is_empty());
}
const REV_A: &str = "2e55d52aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REV_B: &str = "19bbc27bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const REV_C: &str = "ffc2af6ccccccccccccccccccccccccccccccccccc";
#[test]
fn mixed_component_line_fires_only_when_two_builds_disagree() {
    let mixed: Value = serde_json::json!({
        "components": [
            {"component": "fno-agent", "observed_rev": REV_A},
            {"component": "fno", "observed_rev": REV_B}
        ]
    });
    let line = mixed_component_line(Some(&mixed)).expect("a mix is provable");
    assert!(
        line.contains(&format!("fno-agent at {}", &REV_A[..12])),
        "{line}"
    );
    assert!(
        line.contains(&format!("vs fno at {}", &REV_B[..12])),
        "{line}"
    );
    // Same build everywhere, a single self-report, and a dark verdict: no flag.
    let same: Value = serde_json::json!({
        "components": [
            {"component": "fno-agent", "observed_rev": REV_A},
            {"component": "fno", "observed_rev": REV_A},
            {"component": "fno-app", "observed_rev": null}
        ]
    });
    assert_eq!(mixed_component_line(Some(&same)), None);
    let single: Value = serde_json::json!({
        "components": [{"component": "fno", "observed_rev": REV_A}]
    });
    assert_eq!(mixed_component_line(Some(&single)), None);
    assert_eq!(mixed_component_line(None), None);
}

#[test]
fn revisions_summary_names_every_compared_rev_with_its_label() {
    let revs = vec![
        ("fno-agent".to_string(), REV_A.to_string()),
        ("fno".to_string(), REV_B.to_string()),
    ];
    let line = revisions_summary(&revs, Some(REV_C)).expect("both labels present");
    assert!(
        line.contains(&format!(
            "build revs: fno-agent {}, fno {}",
            &REV_A[..12],
            &REV_B[..12]
        )),
        "{line}"
    );
    assert!(
        line.contains(&format!("crates/ pin {}", &REV_C[..12])),
        "{line}"
    );
    // A pin with no answering component still names the pin; a dark machine
    // names nothing.
    assert_eq!(
        revisions_summary(&[], Some(REV_C)).as_deref(),
        Some(format!("crates/ pin {}", &REV_C[..12])).as_deref()
    );
    assert_eq!(revisions_summary(&[], None), None);
}
#[test]
fn guidance_release_branch_names_the_upgrade_command() {
    let _lock = crate::model_catalog::state_env_lock();
    let tmp = std::env::temp_dir().join(format!("fno-du-rel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    std::env::set_var("FNO_STATE_DIR", &tmp);
    let before = std::env::var_os("FNO_AGENT_BIN");
    std::env::set_var("FNO_AGENT_BIN", "/usr/bin/false");
    let payload = update_readiness(None);
    let guidance = payload
        .get("guidance")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    std::env::remove_var("FNO_STATE_DIR");
    match before {
        Some(v) => std::env::set_var("FNO_AGENT_BIN", v),
        None => std::env::remove_var("FNO_AGENT_BIN"),
    }
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(
        guidance.contains("refreshes with `fno update`"),
        "guidance: {guidance}"
    );
    assert!(!guidance.contains("treated as a wire bump"));
}

#[test]
fn the_check_payload_names_its_compared_revisions() {
    let _lock = crate::model_catalog::state_env_lock();
    let tmp = std::env::temp_dir().join(format!("fno-du-revs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    std::env::set_var("FNO_STATE_DIR", &tmp);
    let before = std::env::var_os("FNO_AGENT_BIN");
    std::env::set_var("FNO_AGENT_BIN", "/usr/bin/false");
    let payload = update_readiness(None);
    std::env::remove_var("FNO_STATE_DIR");
    match before {
        Some(v) => std::env::set_var("FNO_AGENT_BIN", v),
        None => std::env::remove_var("FNO_AGENT_BIN"),
    }
    let _ = std::fs::remove_dir_all(&tmp);
    let revisions = payload
        .get("revisions")
        .expect("the named revisions block rides every payload");
    for key in [
        "observed",
        "installed_rev",
        "rust_subtree_rev",
        "source_rev",
        "mixed",
        "mixed_detail",
        "summary",
    ] {
        assert!(revisions.get(key).is_some(), "{key} is named");
    }
    // A dark verdict never reads as a clean bill: `mixed` is null when the
    // component verdict could not answer at all, a bool otherwise.
    let mixed = revisions.get("mixed").unwrap();
    assert!(mixed.is_boolean() || mixed.is_null(), "{mixed}");
}

#[test]
fn stale_sessions_fold_flags_only_live_stale_rows() {
    let rows: Vec<Value> = serde_json::from_str::<Vec<Value>>(
        r#"[
            {"session": "old", "state": "live", "stale": true},
            {"session": "cur", "state": "live", "stale": false},
            {"session": "pre", "state": "live", "stale": true, "wire_version": null},
            {"session": "dead", "state": "stale", "stale": true}
        ]"#,
    )
    .unwrap();
    // Only LIVE + stale rows; a current-wire live server and a dead socket
    // are excluded (the ported test_mux_staleness contract).
    assert_eq!(stale_sessions_from_rows(&rows), vec!["old", "pre"]);
    assert!(stale_sessions_from_rows(&[]).is_empty());
}

#[test]
fn run_refuses_during_an_in_progress_target() {
    let _lock = crate::model_catalog::state_env_lock();
    let tmp = std::env::temp_dir().join(format!("fno-du-run-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join(".fno")).unwrap();
    std::fs::write(
        tmp.join(".fno").join("target-state.md"),
        "---\nstatus: IN_PROGRESS\n---\nbody\n",
    )
    .unwrap();
    std::env::set_var("FNO_REPO_ROOT", &tmp);
    // The guard fires before any source-pin subprocess: no --force, exit 1.
    let code = run(&os(&["--no-rust"]));
    std::env::remove_var("FNO_REPO_ROOT");
    let _ = std::fs::remove_dir_all(&tmp);
    assert_eq!(code, 1);
}

fn git_ok(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn source_sync_fast_forwards_or_refuses_naming_the_gap() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("r.git");
    let (canonical, peer) = (tmp.path().join("c"), tmp.path().join("p"));
    let path = |p: &PathBuf| p.to_string_lossy().into_owned();
    git_ok(
        tmp.path(),
        &["init", "-q", "--bare", "-b", "trunk", &path(&remote)],
    );
    git_ok(tmp.path(), &["clone", "-q", &path(&remote), &path(&peer)]);
    git_ok(&peer, &["commit", "-q", "--allow-empty", "-m", "base"]);
    git_ok(&peer, &["push", "-q", "origin", "HEAD:trunk"]);
    git_ok(
        tmp.path(),
        &["clone", "-q", &path(&remote), &path(&canonical)],
    );
    for n in 0..3 {
        git_ok(
            &peer,
            &["commit", "-q", "--allow-empty", "-m", &format!("ahead {n}")],
        );
    }
    git_ok(&peer, &["push", "-q", "origin", "HEAD:trunk"]);

    sync_source_checkout(&canonical, false).expect("a clean behind checkout fast-forwards");
    assert_eq!(
        git_ok(&canonical, &["rev-parse", "HEAD"]),
        git_ok(&peer, &["rev-parse", "HEAD"])
    );

    git_ok(
        &canonical,
        &["commit", "-q", "--allow-empty", "-m", "local"],
    );
    git_ok(
        &peer,
        &["commit", "-q", "--allow-empty", "-m", "ahead again"],
    );
    git_ok(&peer, &["push", "-q", "origin", "HEAD:trunk"]);
    let refusal =
        sync_source_checkout(&canonical, false).expect_err("diverged cannot fast-forward");
    assert!(
        refusal.contains("is 1 commit(s) behind origin/trunk"),
        "{refusal}"
    );
}

#[test]
fn a_second_update_joins_only_an_update_holder() {
    assert_eq!(update_holder_pid("fno-update-pid4242"), Some(4242));
    assert_eq!(update_holder_pid("target-session:abc"), None);
    assert_eq!(update_holder_pid("fno-update-pidX"), None);
    // The claim lives exactly as long as the update process: its own pid,
    // stamped holder-process, never the session that launched it.
    let args = update_claim_acquire_args(4242);
    let flag = |name: &str| {
        let i = args.iter().position(|a| a == name).expect(name);
        args[i + 1].clone()
    };
    assert_eq!(update_holder_pid(&flag("--holder")), Some(4242));
    assert_eq!(flag("--pid"), "4242");
    assert_eq!(flag("--pid-provenance"), "holder-process");
}
#[test]
fn published_is_older_answers_by_ancestry_and_refuses_the_unknown() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("r");
    let path = repo.to_string_lossy().into_owned();
    git_ok(tmp.path(), &["init", "-q", "-b", "main", &path]);
    git_ok(&repo, &["commit", "-q", "--allow-empty", "-m", "old"]);
    let older = git_ok(&repo, &["rev-parse", "HEAD"]);
    git_ok(&repo, &["commit", "-q", "--allow-empty", "-m", "new"]);
    let newer = git_ok(&repo, &["rev-parse", "HEAD"]);
    // Installing `older` over `newer` moves the bins backwards; installing
    // `newer` over `older` moves them forward; a rev git cannot resolve (a
    // foreign or garbage sha) refuses to answer, so the caller refuses to
    // guess.
    assert_eq!(published_is_older(&repo, &older, &newer), Some(true));
    assert_eq!(published_is_older(&repo, &newer, &older), Some(false));
    assert_eq!(published_is_older(&repo, "deadbeef", &newer), None);
}
#[test]
fn missing_inventory_bins_names_absent_files() {
    let tmp = tempfile::tempdir().unwrap();
    let names = vec![
        "fno-agent".to_string(),
        "fno-gh-proxy".to_string(),
        "fno-gh-coverage".to_string(),
    ];
    std::fs::write(tmp.path().join("fno-agent"), b"b").unwrap();
    std::fs::write(tmp.path().join("fno-gh-proxy"), b"b").unwrap();
    assert_eq!(
        missing_inventory_bins(&names, tmp.path()),
        vec!["fno-gh-coverage".to_string()]
    );
}
#[test]
fn the_check_readback_skips_a_corrupt_row_after_the_install() {
    let _g = crate::model_catalog::state_env_lock();
    let tmp = std::env::temp_dir().join(format!("fno-du-corrupt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let prior = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", &tmp);
    let installed = serde_json::json!({
        "ts": chrono::Utc::now().to_rfc3339(),
        "type": "fno_update_installed",
        "source": "python",
        "data": {"version": "0.4.0", "new_rev": "0123456789ab"},
    });
    // A legacy journal imports the install row, then a corrupt line and a
    // typeless row land after it. The rejected and empty-type rows those
    // become must stay out of the strict typed window: the newest stray row
    // must never read as the update outcome.
    let legacy = format!(
        "{}\nnot json at all\n{{\"note\":\"no type or kind\"}}\n",
        installed
    );
    std::fs::write(tmp.join("events.jsonl"), legacy).unwrap();
    crate::event_store::import_all(&tmp.join("events.jsonl")).expect("legacy import");
    let found = last_update_event().expect("the install row answers past the strays");
    assert_eq!(found["type"], "fno_update_installed");
    assert_eq!(found["data"]["version"], "0.4.0");
    match prior {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn the_plugin_stages_from_the_build_of_the_binary_left_installed() {
    let _g = crate::model_catalog::state_env_lock();
    let tmp = tempfile::tempdir().unwrap();
    let prior = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", tmp.path().join("state"));
    let repo = tmp.path().join("r");
    let source = repo.join("cli");
    git_ok(
        tmp.path(),
        &["init", "-q", "-b", "main", &repo.to_string_lossy()],
    );
    std::fs::create_dir_all(repo.join("crates")).unwrap();
    std::fs::create_dir_all(&source).unwrap();
    let commit = |file: &str, text: &str| {
        std::fs::write(repo.join(file), text).unwrap();
        git_ok(&repo, &["add", "-A"]);
        git_ok(&repo, &["commit", "-q", "-m", text]);
        git_ok(&repo, &["rev-parse", "HEAD"])
    };
    let older_build = commit("crates/a", "older build");
    let skill_after_it = commit("cli/skill", "for the older build");
    let newer_build = commit("crates/a", "newer build");
    let tip = commit("cli/skill", "for the newer build");
    let trailing = plugin_source(&source, false, &older_build);
    let level = plugin_source(&source, false, &newer_build);
    let built_here = plugin_source(&source, true, &older_build);
    let foreign = plugin_source(&source, false, "0123456789abcdef");
    match prior {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }

    // The fallback installed the older build. The skill-only commit after it
    // runs on the same bins, so the stage takes that commit, not the tip.
    let trailing = trailing.unwrap();
    assert_eq!(git_ok(&trailing, &["rev-parse", "HEAD"]), skill_after_it);
    assert_eq!(
        std::fs::read_to_string(trailing.join("skill")).unwrap(),
        "for the older build"
    );
    // The developer's checkout never moves.
    assert_eq!(git_ok(&repo, &["rev-parse", "HEAD"]), tip);
    // A binary with the source's crates/ rev, or one built from the source,
    // takes the source itself.
    assert_eq!(level.unwrap(), source);
    assert_eq!(built_here.unwrap(), source);
    // A commit this checkout does not hold has no plugin source.
    assert!(foreign.is_err());
}

#[test]
fn sync_member_refreshes_differing_real_files_only() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("bin"), b"fresh").unwrap();

    // A differing real file syncs.
    let dir = tmp.path().join("host");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("bin"), b"stale").unwrap();
    assert!(sync_member(&src.join("bin"), &dir.join("bin"), true));
    // An identical real file does not.
    std::fs::write(dir.join("same"), b"fresh").unwrap();
    assert!(!sync_member(&src.join("bin"), &dir.join("same"), true));
    // A symlink member never syncs: its target dir owns the real bytes.
    std::fs::write(tmp.path().join("real"), b"stale").unwrap();
    std::os::unix::fs::symlink(tmp.path().join("real"), dir.join("link")).unwrap();
    assert!(!sync_member(&src.join("bin"), &dir.join("link"), true));
    // A pair member the hosting dir lacks is filled; a front door the dir
    // never had is never seeded.
    assert!(sync_member(&src.join("bin"), &dir.join("absent"), true));
    assert!(!sync_member(&src.join("bin"), &dir.join("absent"), false));
}

#[test]
fn budget_overrun_warns_with_a_slowest_first_breakdown() {
    // 2026-11-12 user order: an overrun is a WARN with its phase times,
    // never a failed step. The breakdown names the slowest phase first and
    // folds the unnamed time into `other`.
    let phases = vec![
        PhaseTime {
            name: "rust bins",
            took: Duration::from_millis(4_200),
        },
        PhaseTime {
            name: "plugin restage",
            took: Duration::from_millis(71_300),
        },
        PhaseTime {
            name: "pr watch refresh",
            took: Duration::from_millis(900),
        },
    ];
    let total = Duration::from_secs(119);
    let line = phase_breakdown(&phases, total);
    assert!(line.starts_with("plugin restage 71.3s"), "{line}");
    assert!(line.contains("rust bins 4.2s"), "{line}");
    assert!(line.contains("other 42.6s"), "{line}");
    let quiet = phase_breakdown(&[], Duration::from_millis(2_000));
    assert_eq!(quiet, "other 2.0s");
}

#[test]
fn publish_eta_line_flips_at_the_window() {
    // Under the window: minutes left plus the commit age. At or past it:
    // overdue, point at the run.
    let under = publish_eta_line(18);
    assert!(under.contains("should publish in ~12m"), "{under}");
    assert!(under.contains("commit 18m old"), "{under}");
    let at = publish_eta_line(30);
    assert!(at.contains("past its ~30m build window"), "{at}");
    let over = publish_eta_line(47);
    assert!(over.contains("17m past its ~30m build window"), "{over}");
}
#[test]
fn binary_homes_record_names_the_census_sites_and_the_data_home() {
    // The record is the pure serialization the source-pin companion gains
    // at record time: one site per census row plus the data class home.
    let sites = vec![
        InstallSite {
            path: std::path::PathBuf::from("/Users/t/.cargo/bin"),
            mode: "cargo",
            hosts: vec!["fno".to_string(), "fno-agent".to_string()],
            symlink: None,
            identity: Some("fno 0.1.0".to_string()),
            path_winner: true,
        },
        InstallSite {
            path: std::path::PathBuf::from("/Users/t/.local/bin"),
            mode: "stray",
            hosts: vec!["fno".to_string()],
            symlink: None,
            identity: None,
            path_winner: false,
        },
    ];
    std::env::set_var("FNO_DATA_HOME", "/tmp/fno-pin-data-home");
    let record = binary_homes_record(&sites);
    std::env::remove_var("FNO_DATA_HOME");
    assert_eq!(
        record["data_home"].as_str(),
        Some("/tmp/fno-pin-data-home"),
        "{record}"
    );
    let listed = record["sites"].as_array().expect("sites list");
    assert_eq!(listed.len(), 2, "{record}");
    assert_eq!(listed[0]["mode"].as_str(), Some("cargo"));
    assert_eq!(listed[0]["path_winner"].as_bool(), Some(true));
    assert_eq!(listed[1]["mode"].as_str(), Some("stray"));
    // The wire form carries the same shape the front injects at record
    // time: the companion grows a binary_homes object, nothing else moves.
    assert!(record.get("sites").is_some());
}

#[test]
fn install_claim_refuses_when_a_machine_visible_binary_carries_an_older_rev() {
    // The claim gate is the probe core with an injected rev reader: a
    // binary that answers an older rev is a refusal naming both revs and
    // the path, an unreadable answer refuses fail-closed, and a matching
    // answer passes.
    let probes = vec![
        PathBuf::from("/bins/fno-agent"),
        PathBuf::from("/cargo/fno-agent"),
    ];
    let expected = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let older = |bin: &std::path::Path| {
        if bin == std::path::Path::new("/bins/fno-agent") {
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()
        } else {
            expected.to_string()
        }
    };
    let refusals = claim_refusals_with(&probes, expected, &older);
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    let first = refusals.first().map(String::as_str).unwrap_or_default();
    assert!(first.contains("/bins/fno-agent"), "{refusals:?}");
    assert!(first.contains("aaaaaaaaaaaa"), "{refusals:?}");
    assert!(first.contains("bbbbbbbbbbbb"), "{refusals:?}");
    assert!(
        first.contains("did not reach the machine's bin set"),
        "{refusals:?}"
    );

    let unreadable = |_bin: &std::path::Path| "unknown".to_string();
    let refusals = claim_refusals_with(&probes, expected, &unreadable);
    assert_eq!(refusals.len(), 2, "{refusals:?}");
    let first = refusals.first().map(String::as_str).unwrap_or_default();
    assert!(first.contains("did not answer a rev probe"), "{refusals:?}");

    let current = |_bin: &std::path::Path| expected.to_string();
    let refusals = claim_refusals_with(&probes, expected, &current);
    assert!(refusals.is_empty(), "{refusals:?}");
}

#[test]
fn path_winner_outside_the_deploy_reach_refuses_and_reached_admits() {
    let winner = std::path::Path::new("/real/bin/fno-agent");
    let install = std::path::Path::new("/scoped/.cargo/bin");
    let refusal = unreached_path_winner(winner, install, &[PathBuf::from("/scoped/.cargo/bin")]);
    let text = refusal.unwrap_or_default();
    assert!(text.contains("/real/bin/fno-agent"), "{text}");
    assert!(text.contains("refusing before deploying"), "{text}");
    let reached = [
        PathBuf::from("/scoped/.cargo/bin"),
        PathBuf::from("/real/bin"),
    ];
    assert!(unreached_path_winner(winner, install, &reached).is_none());
}

#[test]
fn a_restart_that_never_finishes_fails_the_closing_verdict_of_a_fresh_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let verdict_after = |restart: &str, limit: Duration| {
        let script = format!(
            "#!/bin/sh\ncase \"$1\" in\nrestart) {restart} ;;\nversion) echo '{{\"git_rev\":\"abc123\"}}' ;;\nstatus) echo '{{\"daemon\":{{\"pid\":7}},\"drift\":\"fresh\"}}' ;;\nesac\n"
        );
        let bin = crate::write_exec_stub(dir.path(), "fno-agent", &script);
        let args = ["restart".to_string(), "--if-drifted".to_string()];
        daemon_verdict(&bin, restart_failure(&bin, &args, limit).as_ref())
    };
    let ample = Duration::from_secs(60);

    let line = verdict_after("exec sleep 30", Duration::from_millis(300)).unwrap_err();
    assert!(line.contains("timed out"), "{line}");
    assert!(line.contains("run `fno restart`"), "{line}");

    let line = verdict_after("echo 'a keeper is busy' >&2; exit 1", ample).unwrap();
    assert!(line.contains("exited 1: a keeper is busy"), "{line}");

    let line = verdict_after("exit 0", ample).unwrap();
    assert_eq!(line, "daemon pid 7 runs the build on disk (abc123)");

    // The adopt door's closing line: quiet on success, else the one command.
    assert_eq!(adopt_restart_note(None, None, Ok(line)), "");
    let held = adopt_restart_note(Some("incident"), None, Ok(String::new()));
    assert!(held.contains("held (incident)"), "{held}");
    assert!(held.contains("`fno restart --release`"), "{held}");
    let old = adopt_restart_note(
        None,
        None,
        Err("daemon pid 7 still runs an older build".into()),
    );
    assert!(old.contains("Run `fno restart`."), "{old}");
    assert!(old.contains("agents keep running"), "{old}");
}

/// The update's own cleanup call: the argv the full cleanup limits, and the
/// one line about a cut that waits reaches the person who updates.
#[test]
fn the_update_cleanup_shows_only_what_waits_for_a_person() {
    let _lock = crate::model_catalog::state_env_lock();
    let dir = tempfile::tempdir().unwrap();
    let waits = format!(
        "{}25.0 GB of cargo build folders",
        fno_agent::reclaim::WAITS
    );
    let stub = crate::write_exec_stub(
        dir.path(),
        "fno-agent",
        &format!("#!/bin/sh\necho \"$*\" > \"$0.argv\"\necho '  0.0 GB  a lane'\necho '{waits}'\n"),
    );
    let before = std::env::var_os("FNO_AGENT_BIN");
    std::env::set_var("FNO_AGENT_BIN", &stub);
    let lines = run_janitor();
    match before {
        Some(v) => std::env::set_var("FNO_AGENT_BIN", v),
        None => std::env::remove_var("FNO_AGENT_BIN"),
    }
    assert_eq!(lines, [waits]);
    let argv = std::fs::read_to_string(dir.path().join("fno-agent.argv")).unwrap();
    let want = format!("reclaim {}", fno_agent::reclaim::AFTER_INSTALL.join(" "));
    assert_eq!(argv.trim(), want);
}

#[test]
fn a_hold_stops_every_run_but_a_persons() {
    let gate = |state: &str, person| {
        let answer = HoldAnswer {
            state: state.to_string(),
            line: "install hold D1".to_string(),
        };
        hold_gate(&answer, person)
    };
    assert_eq!(gate("clear", false), HoldGate::Run);
    for state in ["held", "unreadable", "a word from a newer build"] {
        assert!(matches!(gate(state, false), HoldGate::Refuse(l) if l.contains("D1")));
        assert!(matches!(gate(state, true), HoldGate::Warn(l) if l.contains("D1")));
    }
}
