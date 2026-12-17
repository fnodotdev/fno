// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

fn req(components: Vec<ComponentProbe>) -> VerdictRequest {
    VerdictRequest {
        expected_rev: "abc123".to_string(),
        crates_agents_dir: Some("/src/crates/fno-agent".to_string()),
        crates_mux_dir: Some("/src/crates/fno".to_string()),
        crates_app_dir: None,
        components,
    }
}

fn probe(component: &str, post_rev: Option<&str>) -> ComponentProbe {
    ComponentProbe {
        component: component.to_string(),
        expected_rev: None,
        executable: Some(format!("/bin/{component}")),
        pre_rev: None,
        post_rev: post_rev.map(|s| s.to_string()),
        instrument_error: None,
        contradicting_evidence: None,
        effect_attempted: false,
        effect_ok: None,
        observed_is_descendant: None,
        repair_evidence: None,
    }
}

#[test]
fn repair_paths_with_metacharacters_are_shell_quoted() {
    let mut r = req(vec![probe(AGENTS_CLIENT, Some("old"))]);
    r.crates_agents_dir = Some("/src/my crates/fno-agent".to_string());
    let v = verdict(&r).components.remove(0);
    assert_eq!(
        v.repair.as_deref(),
        Some("cargo install --path '/src/my crates/fno-agent' --bins")
    );
}

#[test]
fn ac1_hp_fresh_triad_failed_mux_never_converges() {
    // Fresh triad, stale mux front door whose repair attempt failed:
    // the mux verdict is Failed with an executable repair command, and
    // the fleet is not converged.
    let mut mux = probe(MUX_FRONT_DOOR, None);
    mux.executable = None;
    mux.effect_attempted = true;
    let r = verdict(&req(vec![
        probe(AGENTS_CLIENT, Some("abc123")),
        probe(AGENTS_DAEMON, Some("abc123")),
        probe(AGENTS_WORKER, Some("abc123")),
        mux,
    ]));
    let mux_v = r
        .components
        .iter()
        .find(|c| c.component == MUX_FRONT_DOOR)
        .unwrap();
    assert_eq!(mux_v.status, Status::Failed);
    assert!(mux_v
        .repair
        .as_deref()
        .unwrap()
        .contains("cargo install --path /src/crates/fno"));
    assert!(!r.converged);
}

#[test]
fn ac3_hp_instrument_failure_is_unknown_not_fresh_or_missing() {
    let mut p = probe(AGENTS_WORKER, Some("abc123"));
    p.instrument_error = Some("fno-agent-worker hung on version --json (>20s)".to_string());
    let v = verdict(&req(vec![p])).components.remove(0);
    assert_eq!(v.status, Status::Unknown);
    assert_eq!(v.repair, None);
    assert!(v.detail.as_deref().unwrap().contains("hung"));
}

#[test]
fn contradicting_evidence_beats_a_matching_revision() {
    // The marker reads fresh but the installed bytes differ: Stale wins
    // over the rev match, and the evidence is carried as the detail.
    let mut p = probe(AGENTS_CLIENT, Some("abc123"));
    p.expected_rev = Some("abc123".to_string());
    p.contradicting_evidence = Some("the installed bytes differ from the build".to_string());
    let v = verdict(&req(vec![p])).components.remove(0);
    assert_eq!(v.status, Status::Stale);
    assert!(v.detail.as_deref().unwrap().contains("differ"));
}

// ---- probe mode (POSIX: the fixtures are sh scripts) ----

use crate::write_exec_stub as write_script;

fn version_script(rev: &str, extra: &str) -> String {
    format!("#!/bin/sh\necho '{{\"crates_rev\": \"{rev}\", \"dirty\": false{extra}}}'\n")
}

#[test]
#[cfg(unix)]
fn probe_mode_unanswerable_binary_is_unknown_with_named_instrument() {
    let dir = std::env::temp_dir().join(format!("fno-cu-junk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    write_script(&dir, "fno-agent", "#!/bin/sh\necho not-json-at-all\n");
    write_script(&dir, "fno-agent-daemon", "#!/bin/sh\nexit 3\n");
    write_script(&dir, "fno-agent-worker", &version_script("aabbcc", ""));
    let p = parse_probe_args(&[
        "--bindir".to_string(),
        dir.to_string_lossy().into_owned(),
        "--expected".to_string(),
        "aabbcc".to_string(),
    ])
    .unwrap();
    let r = verdict_from_probe(&p);
    assert!(!r.converged);
    let client = &r.components[0];
    assert_eq!(client.status, Status::Unknown);
    assert!(client
        .detail
        .as_deref()
        .unwrap()
        .contains("unparseable `version --json`"));
    let daemon = &r.components[1];
    assert_eq!(daemon.status, Status::Unknown);
    assert!(daemon.detail.as_deref().unwrap().contains("exited 3"));
    assert_eq!(r.components[2].status, Status::Fresh);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[cfg(unix)]
fn app_row_only_on_request_and_a_pre_stamp_app_reads_stale() {
    let root = std::env::temp_dir().join(format!("fno-cu-app-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let args = |dir: &std::path::Path, app: bool| {
        let mut a = vec![
            "--bindir".to_string(),
            dir.to_string_lossy().into_owned(),
            "--expected".to_string(),
            "aabbcc".to_string(),
        ];
        if app {
            a.push("--include-app".to_string());
        }
        parse_probe_args(&a).unwrap()
    };
    for (name, app_script) in [
        // clap's refusal of the unknown `version` subcommand.
        (
            "old",
            "#!/bin/sh\necho 'error: unexpected argument' >&2\nexit 2\n".to_string(),
        ),
        ("new", version_script("aabbcc", "")),
    ] {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for bin in ["fno-agent", "fno-agent-daemon", "fno-agent-worker"] {
            write_script(&dir, bin, &version_script("aabbcc", ""));
        }
        write_script(&dir, "fno-app", &app_script);
    }

    let without = verdict_from_probe(&args(&root.join("old"), false));
    assert!(without.converged);
    assert!(without
        .components
        .iter()
        .all(|c| c.component != DESKTOP_APP));

    let old = verdict_from_probe(&args(&root.join("old"), true));
    let row = old.components.last().unwrap();
    assert_eq!(row.component, DESKTOP_APP);
    assert_eq!(row.status, Status::Stale);
    let line = row.line.as_deref().unwrap();
    assert!(line.contains("does not self-report a revision"), "{line}");
    assert!(line.contains("cargo install --path"), "{line}");

    let new = verdict_from_probe(&args(&root.join("new"), true));
    let row = new.components.last().unwrap();
    assert_eq!(row.component, DESKTOP_APP);
    assert_eq!(row.status, Status::Fresh);

    let _ = std::fs::remove_dir_all(&root);
}

/// Run git in `dir`, asserting success; stdout trimmed.
fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The descendant proof end-to-end through real git, in one temp repo:
/// the ancestry read answers both ways plus the unknown-rev None, the
/// probe pass stamps a NEWER observed rev and the fleet converges with
/// the ancestry named, and an OLDER observed rev stays Failed under
/// --attempted.
#[test]
#[cfg(unix)]
fn descendant_passes_through_real_git() {
    let dir = std::env::temp_dir().join(format!("fno-cu-git-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q"]);
    git(
        &dir,
        &[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "--allow-empty",
            "-m",
            "base",
        ],
    );
    let base = git(&dir, &["rev-parse", "HEAD"]);
    git(
        &dir,
        &[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "--allow-empty",
            "-m",
            "child",
        ],
    );
    let child = git(&dir, &["rev-parse", "HEAD"]);
    assert_eq!(rev_is_descendant(&base, &child, &dir), Some(true));
    assert_eq!(rev_is_descendant(&child, &base, &dir), Some(false));
    assert_eq!(rev_is_descendant("nonexistent", &child, &dir), None);
    write_script(&dir, "fno-agent", &version_script(&child, ""));
    write_script(&dir, "fno-agent-daemon", &version_script(&child, ""));
    write_script(&dir, "fno-agent-worker", &version_script(&child, ""));
    let newer = parse_probe_args(&[
        "--bindir".to_string(),
        dir.to_string_lossy().into_owned(),
        "--expected".to_string(),
        base.clone(),
        "--agents-dir".to_string(),
        dir.to_string_lossy().into_owned(),
    ])
    .unwrap();
    let r = verdict_from_probe(&newer);
    assert!(r.converged, "{:?}", r.components);
    assert!(
        r.components[0]
            .detail
            .as_deref()
            .unwrap()
            .contains("newer descendant"),
        "{:?}",
        r.components[0].detail
    );
    // An OLDER observed rev (base deployed, child expected) never passes:
    // the ancestry read goes the other way.
    write_script(&dir, "fno-agent", &version_script(&base, ""));
    write_script(&dir, "fno-agent-daemon", &version_script(&base, ""));
    write_script(&dir, "fno-agent-worker", &version_script(&base, ""));
    let older = parse_probe_args(&[
        "--bindir".to_string(),
        dir.to_string_lossy().into_owned(),
        "--expected".to_string(),
        child.clone(),
        "--agents-dir".to_string(),
        dir.to_string_lossy().into_owned(),
    ])
    .unwrap();
    let r = verdict_from_probe(&older);
    assert!(!r.converged, "{:?}", r.components);
    let _ = std::fs::remove_dir_all(&dir);
}
