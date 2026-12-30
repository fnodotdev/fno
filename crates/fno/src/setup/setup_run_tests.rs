//! Contracts for `fno config setup run`, replacing the deleted Python
//! wizard tests (cli/tests/unit/test_setup_wizard.py): the argv claim, the
//! no-prompt decision, the step table's askability, the report shape, the
//! markers, and the recommendation shaping. One table-driven fn per
//! contract family, so the suite stays under the test-delta cap.

use super::*;

fn oss(pieces: &[&str]) -> Vec<OsString> {
    pieces.iter().map(OsString::from).collect()
}

#[test]
fn the_argv_surface_parses_and_refuses() {
    // The lexical claim: run is ours; the siblings stay with their owners.
    assert!(classify(&oss(&["config", "setup", "run", "--yes"])).is_some());
    assert!(classify(&oss(&["config", "setup", "run"])).is_some());
    for sibling in [
        vec!["config", "setup", "auto-wire"],
        vec!["config", "setup", "plan"],
        vec!["config", "setup", "wizard"],
        vec!["config", "setup"],
    ] {
        assert!(classify(&oss(&sibling)).is_none());
    }
    // Defaults: the whole run, both layers, no flags, no preview.
    let o = parse_opts(&oss(&[])).unwrap();
    assert!(
        !o.yes
            && !o.once
            && !o.list
            && !o.json
            && !o.dry_run
            && !o.scan
            && o.scan_dirs.is_empty()
            && o.only.is_empty()
            && !o.export
            && o.out.is_none()
            && o.join.is_none()
            && !o.check
            && !o.help
    );
    // Help reads in both spellings, so a stranger's `--help` exits 0.
    assert!(parse_opts(&oss(&["--help"])).unwrap().help);
    assert!(parse_opts(&oss(&["-h"])).unwrap().help);
    // The prerequisite git floor: Apple's suffix parses, an old minor fails.
    assert!(git_version_at_least(
        "git version 2.39.5 (Apple Git-154)\n",
        (2, 31)
    ));
    assert!(!git_version_at_least("git version 2.30.1", (2, 31)));
    assert!(!git_version_at_least("garbage", (2, 31)));
    assert_eq!(o.scope, Scope::Both);
    // Every flag reads.
    let o = parse_opts(&oss(&[
        "--yes",
        "--once",
        "--scope",
        "global",
        "--only",
        "gh-auth,backlog-prefix",
        "--list",
        "--json",
        "--dry-run",
        "--check",
        "--scan-repos",
        "--scan-dirs",
        "code,src",
        "--export",
        "--out",
        "profile.toml",
        "--join",
        "-",
    ]))
    .unwrap();
    assert!(o.yes && o.once && o.list && o.json && o.dry_run && o.scan && o.check);
    assert!(o.export);
    assert_eq!(o.out.as_deref(), Some("profile.toml"));
    assert_eq!(o.join.as_deref(), Some("-"));
    assert_eq!(o.scan_dirs, vec!["code".to_string(), "src".to_string()]);
    assert_eq!(o.scope, Scope::Global);
    assert_eq!(o.only, vec!["gh-auth", "backlog-prefix"]);
    // Refusals: unknown flag, unknown scope, missing values.
    assert!(parse_opts(&oss(&["--bogus"])).is_err());
    assert!(parse_opts(&oss(&["--scope", "side"])).is_err());
    assert!(parse_opts(&oss(&["--scope"])).is_err());
    assert!(parse_opts(&oss(&["--only"])).is_err());
    assert!(parse_opts(&oss(&["--join"])).is_err());
    assert!(parse_opts(&oss(&["--out"])).is_err());
}
#[test]
fn claude_auto_mode_setup_requires_explicit_approval() {
    let step = STEPS
        .iter()
        .find(|step| step.id == "claude-auto-mode")
        .expect("Claude Auto Mode setup step");
    assert_eq!(step.layer, Layer::Global);
    assert_eq!(step.kind, Kind::Approve);
    assert!(step.question.to_lowercase().contains("auto mode"));

    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.json");
    let mut skips = Vec::new();
    let proposed = compute_proposals(&[step], Path::new("."), &settings, &mut skips);
    assert_eq!(proposed.len(), 1);
    assert_eq!(proposed[0].id, "claude-auto-mode");
    assert!(proposed[0].key.is_empty());
    assert!(proposed[0].reason.contains("--only claude-auto-mode"));
    assert!(
        !settings.exists(),
        "a dry-run proposal must not write settings"
    );

    assert!(crate::cli_hooks::install_claude_auto_mode_allow(&settings).changed);
    let proposed = compute_proposals(&[step], Path::new("."), &settings, &mut skips);
    assert!(proposed.is_empty(), "installed rules need no new proposal");
}

#[test]
fn backlog_prefix_proposes_the_global_default_and_never_overrides() {
    // A machine default: global layer, the built-in `x` (never `fn`, the
    // footnote harness's prefix). Writing into the repo around the cwd once
    // overrode a user's prefix and landed in ~/.claude, which is a git repo.
    let step = STEPS.iter().find(|s| s.id == "backlog-prefix").unwrap();
    assert_eq!(step.layer, Layer::Global);
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("global.toml");
    let project = dir.path().join("project.toml");
    let mut skips = Vec::new();
    let p = propose_backlog_prefix(&global, &project, &mut skips).unwrap();
    assert_eq!((p.value.as_str(), p.scope), ("x", "global"));
    // A prefix in either file is the user's choice: no proposal.
    for (path, other) in [(&global, &project), (&project, &global)] {
        std::fs::write(path, "[backlog]\nid_prefix = \"x-\"\n").unwrap();
        let _ = std::fs::remove_file(other);
        assert!(propose_backlog_prefix(&global, &project, &mut skips).is_none());
    }
    assert!(skips.iter().all(|s| s.contains("never overwrites")));
}

#[test]
fn step_selection_offers_both_layers_and_filters() {
    // The table is askable: unique ids, real question text, both layers
    // always offered (the plan forbids a choose-one).
    let mut ids: Vec<&str> = STEPS.iter().map(|s| s.id).collect();
    let n = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), n, "duplicate step id");
    for s in STEPS {
        assert!(!s.question.is_empty());
        assert!(!s.effect.is_empty());
    }
    assert!(STEPS.iter().any(|s| s.layer == Layer::Global));
    assert!(STEPS.iter().any(|s| s.layer == Layer::Project));
    // The service and report rows: the approve gate owns the first six's
    // proposals, the last one only ever reports.
    for id in [
        "pr-watcher",
        "auto-heal",
        "groom-agent",
        "projects",
        "review-merge",
        "permission-rules",
    ] {
        assert!(STEPS
            .iter()
            .any(|s| s.id == id && s.kind == Kind::Approve && s.layer == Layer::Global));
    }
    for id in ["machine-tools"] {
        assert!(STEPS
            .iter()
            .any(|s| s.id == id && s.kind == Kind::Report && s.layer == Layer::Global));
    }
    // --only selects known ids and refuses unknown ones.
    let mut opts = Opts::default();
    opts.only = vec!["gh-auth".into(), "backlog-prefix".into()];
    assert_eq!(select_steps(&opts, Path::new(".")).unwrap().len(), 2);
    let mut bad = Opts::default();
    bad.only = vec!["no-such-step".into()];
    assert!(select_steps(&bad, Path::new("."))
        .unwrap_err()
        .contains("no-such-step"));
    // The join lane: out of the default pool, so a plain run never sees
    // it; an explicit `--only join` without --join refuses, naming the
    // flag; with the file, the lane selects alone, as an approve-kind
    // global.
    let mut join_opts = Opts::default();
    join_opts.only = vec!["join".into()];
    assert!(select_steps(&join_opts, Path::new("."))
        .unwrap_err()
        .contains("--join"));
    join_opts.join = Some("-".into());
    let selected = select_steps(&join_opts, Path::new(".")).unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].id, "join");
    assert_eq!(selected[0].kind, Kind::Approve);
    assert_eq!(selected[0].layer, Layer::Global);
    // A global scope never carries project or contributor rows.
    let mut global = Opts::default();
    global.scope = Scope::Global;
    assert!(select_steps(&global, Path::new("."))
        .unwrap()
        .iter()
        .all(|s| s.layer == Layer::Global));
    // Every kind renders its stable name, approve included.
    assert_eq!(kind_name(Kind::Act), "act");
    assert_eq!(kind_name(Kind::Approve), "approve");
    assert_eq!(kind_name(Kind::Report), "report");
    assert_eq!(kind_name(Kind::Human), "human");
}

#[test]
fn the_report_shape_and_wire_fold_hold() {
    // The JSON report carries exactly the fourteen fields an agent parses.
    let mut rep = Report::default();
    rep.done
        .push("harness-wiring: Claude Code: installed".into());
    rep.skipped
        .push("accounts: review with `fno config accounts`".into());
    rep.needs_human.push("gh-auth: run `gh auth login`".into());
    rep.paths.push("/Users/x/.fno/config.toml".into());
    rep.restart_needed = true;
    let v = rep.to_json();
    let keys: Vec<&str> = v.as_object().unwrap().keys().map(|k| k.as_str()).collect();
    assert_eq!(keys.len(), 14);
    for k in [
        "schema",
        "run_id",
        "host",
        "status",
        "done",
        "skipped",
        "needs_human",
        "paths",
        "restart_needed",
        "undo",
        "proposed",
        "verified",
        "rows",
        "next_action",
    ] {
        assert!(keys.contains(&k), "missing {k}");
    }
    assert_eq!(v["schema"], json!(1));
    assert_eq!(v["host"], "agent");
    assert_eq!(v["status"], "finished");
    assert_eq!(v["restart_needed"], true);
    // Wire lines fold by their status words: an install is done plus a
    // restart ask, already-installed is done without one, and a manual
    // finish or failure blocks on a human.
    let mut rep = Report::default();
    fold_wire_line("found: Claude Code, Codex CLI, pi, agy", &mut rep);
    fold_wire_line("  Claude Code: wiring...", &mut rep);
    fold_wire_line("  full failure output: /x/auto-wire-failures.log", &mut rep);
    fold_wire_line("  Claude Code: installed", &mut rep);
    fold_wire_line("  Codex CLI: already installed", &mut rep);
    let approved = crate::setup_autowire::Outcome::Already(String::new());
    let approved = crate::setup_autowire::codex_hooks_line(&approved).unwrap();
    fold_wire_line(&approved, &mut rep);
    fold_wire_line(
        "  pi: needs a manual finish - locate the extension",
        &mut rep,
    );
    fold_wire_line("  agy: FAILED (no hooks file)", &mut rep);
    fold_wire_line(
        "  no agent CLIs detected on PATH - nothing to wire.",
        &mut rep,
    );
    assert_eq!(rep.done.len(), 3);
    assert_eq!(rep.needs_human.len(), 2);
    assert_eq!(rep.skipped.len(), 1);
    assert!(rep.restart_needed, "a fresh install must ask for a restart");
    // Every blocking wire line carries a stable code, its fix, and the
    // needs_human list, in line order.
    let codes: Vec<&str> = rep.rows.iter().map(|r| r.code).collect();
    assert_eq!(codes, vec!["wiring_manual", "wiring_failed"]);
    assert!(rep.rows.iter().all(|r| !r.fix.is_empty()));
    assert!(rep.rows.iter().all(|r| r.list == "needs_human"));
    let mut rep = Report::default();
    fold_wire_line("  Codex CLI: already installed", &mut rep);
    assert!(
        !rep.restart_needed,
        "an already-installed line changed nothing"
    );
    // The app lists what setup changed, so the same line is no row there.
    assert_eq!(wire_landed("  Codex CLI: already installed"), None);
    let fresh = Landed::Done("Claude Code: installed".into());
    assert_eq!(wire_landed("  Claude Code: installed"), Some(fresh));
    // The dry-run envelope: seven keys, the first red row's fix as the
    // next action, the fallback when nothing blocks, and `services`
    // lifted out of detection (absent here, so null).
    assert!(!run_id().is_empty());
    assert!(CODES.iter().any(|(c, _)| *c == "gh_not_signed_in"));
    let rows = vec![row("needs_human", "gh_not_signed_in", "sign in".into())];
    assert_eq!(next_action(&rows, "fallback"), "gh auth login");
    assert_eq!(next_action(&[], "fallback"), "fallback");
    let proposed = vec![Proposal {
        id: "concurrency-band",
        key: "agents.max_live".into(),
        value: "4".into(),
        scope: "global",
        reason: "the measured band".into(),
        source: "sample",
    }];
    let body = dry_run_json(json!({}), &proposed, &rows, &["sign in".into()], "fallback");
    let keys: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(|k| k.as_str())
        .collect();
    assert_eq!(keys.len(), 8);
    for k in [
        "detected",
        "proposed",
        "services",
        "needs_human",
        "key_gap",
        "rows",
        "verified",
        "next_action",
    ] {
        assert!(keys.contains(&k), "missing {k}");
    }
    assert_eq!(body["key_gap"], json!(1));
    assert_eq!(body["next_action"], "gh auth login");
    assert!(body["services"].is_null());
    let body = dry_run_json(json!({}), &[], &[], &[], "fallback");
    assert_eq!(body["next_action"], "fallback");
    assert_eq!(body["key_gap"], json!(0));
    // The three join codes are reportable, and `undo` rides the report:
    // null until a join sets it, then the restore hint round-trips.
    for code in ["join_backup_failed", "join_restored", "join_pending"] {
        assert!(CODES.iter().any(|(c, _)| *c == code), "missing {code}");
        assert_eq!(row("needs_human", code, "fix".into()).code, code);
    }
    assert!(Report::default().to_json()["undo"].is_null());
    let mut rep = Report::default();
    rep.undo = Some("undo: cp /b/config.toml.x /g/config.toml".into());
    assert_eq!(
        rep.to_json()["undo"],
        "undo: cp /b/config.toml.x /g/config.toml"
    );
}

#[test]
fn markers_name_owned_dirs_and_stamp_iso() {
    // The global marker rides the already-inventoried sidecar/ subfolder:
    // the state root itself grows no new row (the freeze gate).
    assert_eq!(global_marker().file_name().unwrap(), "setup-done");
    assert_eq!(
        global_marker().parent().unwrap().file_name().unwrap(),
        "sidecar"
    );
    // The project marker sits beside the repo's config, not in the state root.
    assert_eq!(
        project_marker(Path::new("/tmp/some-repo")),
        Path::new("/tmp/some-repo/.fno/setup.done")
    );
    // The marker line carries the version and an ISO UTC stamp.
    let line = marker_line();
    assert!(line.starts_with("fno "));
    assert!(line.contains(env!("CARGO_PKG_VERSION")));
    assert!(line.ends_with('Z'));
    let stamp = utc_now();
    assert_eq!(stamp.len(), 20);
    let b = stamp.as_bytes();
    assert_eq!(b[4], b'-');
    assert_eq!(b[7], b'-');
    assert_eq!(b[10], b'T');
    assert_eq!(b[13], b':');
    assert_eq!(b[16], b':');
    assert_eq!(b[19], b'Z');
}
/// The check-side helpers hold without a platform: the step outcome reads
/// from the slices this pass appended to, a proposal token parses bare or
/// quoted, the drift word spells strings bare, and the workspace-list
/// reader passes a missing key and a real array through while refusing
/// every hand-set non-array.
#[test]
fn the_check_side_helpers_parse_and_refuse() {
    // An explicit skip beats done: the step's own words carry the reason.
    let declined = ["join: declined".to_string()];
    let (kind, reason) = step_outcome("join", &["join: restored".to_string()], &declined);
    assert_eq!(kind, "skipped");
    assert_eq!(reason, Some("declined"));
    // Done without a skip is a done step; nothing at all is blocked.
    let (kind, reason) = step_outcome("gh-auth", &["gh-auth: signed in".into()], &[]);
    assert_eq!(kind, "done");
    assert_eq!(reason, None);
    let (kind, reason) = step_outcome("gh-auth", &[], &[]);
    assert_eq!(kind, "blocked");
    assert_eq!(reason, None);
    // A skip line that never carried the prefix stays whole.
    let no_prefix = ["no prefix".to_string()];
    let (kind, reason) = step_outcome("x", &[], &no_prefix);
    assert_eq!(kind, "skipped");
    assert_eq!(reason, Some("no prefix"));
    // Numbers read bare; bare words read after the Rust quote fallback; a
    // token neither form reads (a control char breaks bare text and the
    // \u{7} debug spelling TOML never accepts alike) answers None.
    assert_eq!(proposal_token("3"), Some(toml::Value::Integer(3)));
    assert_eq!(
        proposal_token("standard"),
        Some(toml::Value::String("standard".into()))
    );
    assert_eq!(proposal_token("a\u{7}b"), None);
    // The board is rewritten on every backlog change, so setup proposes the
    // state root, never the synced vault.
    assert_eq!(
        render_path_proposal().value,
        "~/.fno/render/{project}/backlog.html"
    );
    // The workspace-list reader passes a missing key and a real array
    // through and refuses every other hand-set shape, so setup never
    // overwrites a hand-set value with its own array.
    assert!(projects_rows(None).unwrap().is_empty());
    let array = toml::Value::Array(vec![toml::Value::String("stale".into())]);
    assert_eq!(projects_rows(Some(&array)).unwrap().len(), 1);
    for bad in [
        toml::Value::String("my-dir".into()),
        toml::Value::Integer(3),
        toml::Value::Table(toml::map::Map::new()),
    ] {
        assert!(projects_rows(Some(&bad)).is_err());
    }
    // The drift word spells strings bare and keeps TOML's other forms.
    assert_eq!(value_word(&toml::Value::String("fn".into())), "fn");
    assert_eq!(value_word(&toml::Value::Boolean(true)), "true");
    // A red verify names its reason: the cap, the problem line, or the re-run.
    assert_eq!(
        verify_reason("fno doctor --blockers", "/x/fno: timed out after 10s"),
        "timed out after 10s"
    );
    assert_eq!(
        verify_reason(
            "fno config doctor",
            "`fno config doctor` exited 1: [doctor] schema_version: 1\n[doctor] 1 state-root write issue(s):\n  - claims not writable\nlater"
        ),
        "[doctor] 1 state-root write issue(s): - claims not writable"
    );
    assert_eq!(
        verify_reason("fno config doctor", "`fno config doctor` exited 1: quiet"),
        "run `fno config doctor` to read why"
    );
    assert_eq!(
        verify_reason("fno-agent daemon serving", "daemon is not serving"),
        "daemon is not serving"
    );
}
/// The prereqs checks hold both arms without a machine: the cargo PATH scan
/// passes a real bin dir and refuses a PATH without one, a probe folds pass
/// to a skipped line and fail to a coded needs_human row whose fix and
/// next_action name the one command, the step table carries prereqs as a
/// Global report with the contributor-only cargo leg gone, and the three
/// codes read back from CODES (row refuses an unregistered code).
#[test]
fn the_prereqs_checks_report_pass_and_fail() {
    // cargo-bin-on-path: a PATH carrying cargo's bin dir passes; one
    // without it, and an empty PATH, fail.
    assert!(cargo_bin_on_path(std::ffi::OsStr::new(
        "/usr/local/bin:/Users/me/.cargo/bin"
    )));
    assert!(!cargo_bin_on_path(std::ffi::OsStr::new(
        "/usr/local/bin:/usr/bin"
    )));
    assert!(!cargo_bin_on_path(std::ffi::OsStr::new("")));
    // The step table row: a Global report, and the contributor-only cargo
    // leg moved into it (one home).
    let step = STEPS
        .iter()
        .find(|s| s.id == "prereqs")
        .expect("prereqs step");
    assert_eq!(step.layer, Layer::Global);
    assert_eq!(step.kind, Kind::Report);
    assert!(
        !STEPS.iter().any(|s| s.id == "cargo-bin-on-path"),
        "the contributor-only cargo leg must not survive beside prereqs"
    );
    // The three codes are reportable; row refuses an unregistered code, so
    // the failing fold below doubles as their admit arm. Each code's fix
    // names its own one command, so the report's fix line stays per-check.
    for (code, needle) in [
        ("cargo_bin_off_path", ".cargo/bin"),
        ("uv_missing", "astral.sh"),
        ("skills_channel_missing", "npx skills add"),
    ] {
        let fix = CODES
            .iter()
            .find(|(c, _)| *c == code)
            .expect("code in CODES")
            .1;
        assert!(
            fix.contains(needle),
            "{code}'s fix must name {needle}: {fix}"
        );
    }
    // A passing probe rides skipped and lands no row or needs_human line.
    let mut rep = Report::default();
    fold_prereq(
        &mut rep,
        "uv",
        PrereqProbe::Pass("uv 0.9.5".into()),
        "uv_missing",
        "curl -LsSf https://astral.sh/uv/install.sh | sh",
    );
    assert_eq!(rep.skipped, vec!["uv: uv 0.9.5".to_string()]);
    assert!(rep.rows.is_empty() && rep.needs_human.is_empty());
    // A failing probe lands a coded needs_human row carrying the fix, the
    // needs_human line, and next_action naming the one command.
    fold_prereq(
        &mut rep,
        "uv",
        PrereqProbe::Fail("uv: command not found".into()),
        "uv_missing",
        "curl -LsSf https://astral.sh/uv/install.sh | sh",
    );
    assert_eq!(rep.skipped.len(), 1, "a fail changed no pass line");
    let fail_row = rep.rows.first().expect("the failing probe lands one row");
    assert_eq!(fail_row.code, "uv_missing");
    assert_eq!(fail_row.list, "needs_human");
    assert!(
        fail_row.fix.contains("astral.sh"),
        "the row's fix names the uv installer: {}",
        fail_row.fix
    );
    assert_eq!(rep.needs_human.len(), 1);
    assert_eq!(
        next_action(&rep.rows, "fallback"),
        "curl -LsSf https://astral.sh/uv/install.sh | sh"
    );
}

#[test]
fn the_wiring_timeout_row_builds_with_its_rerun_fix() {
    // The stopped-child row resolves like its wiring_failed sibling: read
    // what folded in, then rerun once the wedged call is gone. This pins
    // the code in CODES; row() panics on a code the table does not carry.
    let r = row(
        "needs_human",
        "wiring_timeout",
        "harness-wiring: auto-wire ran past 40m and was stopped".into(),
    );
    assert_eq!(r.list, "needs_human");
    assert_eq!(r.code, "wiring_timeout");
    assert!(
        r.fix.contains("rerun `fno config setup run`"),
        "the wiring_timeout fix names the rerun: {}",
        r.fix
    );
}

#[test]
fn the_permission_rules_step_reports_each_outcome_and_only_writes_what_it_is_given() {
    use crate::must_enable::{shipped, Harness};
    let list = shipped();
    let dir = tempfile::tempdir().unwrap();
    let claude = dir.path().join("settings.json");
    let codex = dir.path().join("rules/fno.rules");
    let targets = vec![
        (Harness::Claude, claude.clone()),
        (Harness::Codex, codex.clone()),
    ];

    // First run writes both and asks for the codex restart.
    let mut rep = Report::default();
    apply_permission_rules(&mut rep, &list, &targets);
    assert_eq!(rep.paths.len(), 2);
    assert!(rep.restart_needed);
    assert!(rep.done.iter().any(|d| d.contains("restart codex")));
    assert!(rep.needs_human.is_empty());

    // A second run changes no byte and reports both present.
    let before = (
        std::fs::read(&claude).unwrap(),
        std::fs::read(&codex).unwrap(),
    );
    let mut rep = Report::default();
    apply_permission_rules(&mut rep, &list, &targets);
    assert_eq!(rep.skipped.len(), 2);
    assert!(rep.skipped.iter().all(|s| s.contains("already present")));
    assert!(!rep.restart_needed && rep.paths.is_empty());
    assert_eq!(
        before,
        (
            std::fs::read(&claude).unwrap(),
            std::fs::read(&codex).unwrap()
        )
    );

    // An edited rule file stays; a malformed Claude file is a needs_human row.
    std::fs::write(&codex, "# mine\n").unwrap();
    std::fs::write(&claude, r#"{"permissions":1}"#).unwrap();
    let mut rep = Report::default();
    apply_permission_rules(&mut rep, &list, &targets);
    assert!(rep.skipped.iter().any(|s| s.contains("your edit stays")));
    assert_eq!(rep.needs_human.len(), 1);
    assert!(rep.rows.iter().all(|r| r.code == "config_set_refused"));
    assert_eq!(std::fs::read_to_string(&codex).unwrap(), "# mine\n");

    // No harness home found: nothing written, one skip line.
    let mut rep = Report::default();
    apply_permission_rules(&mut rep, &list, &[]);
    assert!(rep
        .skipped
        .iter()
        .any(|s| s.contains("no Claude Code, codex or opencode config home")));
}

/// x-216a bug 4: every code the run step emits must sit in [`CODES`]. On
/// main the usage-report row code was missing and the wizard's apply path
/// panicked with exit 101 in the person's terminal. The scan reads the
/// literal `row(` sites out of the source and holds the table as its own
/// denominator; the five variable-code sites (`fold_wire_line`'s two
/// branches and `fold_prereq`'s three callers) are pinned by hand, because
/// a source scan cannot see through their parameters.
#[test]
fn every_emitted_row_code_is_in_codes() {
    // The scan can match its own target: the anchor code is in the table,
    // and the scan below must find the literal site that emits it.
    assert!(CODES.iter().any(|(c, _)| *c == "config_set_refused"));
    assert!(
        CODES.iter().any(|(c, _)| *c == "usage_report_consent"),
        "the usage-report row code joins the table (x-216a bug 4)"
    );
    for (code, fix) in CODES {
        assert!(!fix.trim().is_empty(), "code {code} carries no fix");
    }

    let src = include_str!("setup_run.rs");
    let bytes = src.as_bytes();
    let mut seen: Vec<&str> = Vec::new();
    let mut at = 0usize;
    while let Some(found) = src[at..].find("row(") {
        let mut cursor = at + found + 4;
        at = cursor;
        // Skip whitespace (multi-line calls), then require a quote: the
        // `fn row(` definition and the variable-text call sites open with
        // something else and are skipped; the variable-code sites (a
        // literal text, then an identifier) stop at the guard below.
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] != b'"' {
            continue;
        }
        let mut parts: Vec<&str> = Vec::new();
        while parts.len() < 2 {
            // A variable-code site (`row("needs_human", code, ...)`) breaks
            // here: the next byte is an identifier, and searching on would
            // steal a quote from a later line and pin a code the call
            // never emits. Those codes are pinned explicitly below.
            if cursor >= bytes.len() || bytes[cursor] != b'"' {
                break;
            }
            let Some(open) = src[cursor..].find('"') else {
                break;
            };
            let open = cursor + open + 1;
            let Some(close) = src[open..].find('"') else {
                break;
            };
            parts.push(&src[open..open + close]);
            cursor = open + close + 1;
            while cursor < bytes.len()
                && (bytes[cursor].is_ascii_whitespace() || bytes[cursor] == b',')
            {
                cursor += 1;
            }
        }
        if parts.len() == 2 {
            seen.push(parts[1]);
        }
    }
    assert!(
        seen.iter().any(|c| *c == "config_set_refused"),
        "the scan must find the anchor's literal site"
    );
    assert!(
        seen.iter().any(|c| *c == "usage_report_consent"),
        "the scan must find the site that panicked on main (x-216a bug 4)"
    );
    for code in &seen {
        assert!(
            CODES.iter().any(|(c, _)| c == code),
            "row code {code:?} is emitted but has no CODES entry; the apply path would panic"
        );
    }

    for code in [
        "wiring_failed",
        "wiring_manual",
        "cargo_bin_off_path",
        "uv_missing",
        "skills_channel_missing",
    ] {
        assert!(
            CODES.iter().any(|(c, _)| *c == code),
            "variable-code site emits {code} with no CODES entry"
        );
    }

    // Both arms of the row() guard: a known code carries its table fix; an
    // unknown code builds a row whose fix names the miss, never a panic.
    let known = row("needs_human", "usage_report_consent", "m".into());
    assert!(known.fix.contains("fno doctor telemetry on"));
    let unknown = row("needs_human", "not_a_real_code", "m".into());
    assert!(
        unknown.fix.contains("no fix entry"),
        "an unknown code must fall back, not panic"
    );
}
