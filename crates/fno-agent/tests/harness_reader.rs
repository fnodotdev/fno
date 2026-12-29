//! The capability reader's contract tests: the control refusal, the
//! blind-pattern conviction, the shipped-table assertion, the journey
//! declarations, the watch-lease journey cell, the isolation nonce pair, and
//! the live spawn's substrate and provider route.

use fno_agent::harness_capabilities::{HarnessContract, ProbeDecl};
use fno_agent::harness_reader::{
    isolated_provider_config, isolation_line, probe_route_args, probe_substrate, retry_marker,
    rubric_failure, wait_for_ci_cell, LineVerdict,
};
use fno_agent::harness_runs::{budget_stop, check_home, target_load, Reason, TaskFacts};
use fno_agent::harness_runs_lead::compaction_step;
use std::time::Duration;

fn decl(kind: &str, authority: &str, pattern: &str, control: &str) -> ProbeDecl {
    ProbeDecl {
        kind: kind.to_string(),
        authority: authority.to_string(),
        pattern: pattern.to_string(),
        control: control.to_string(),
        marker: String::new(),
        reason: String::new(),
    }
}

/// The eight historical help-word patterns, each given a control denying the
/// capability in ordinary words. Every one matches its own denial: this is
/// the conviction the load-time refusal rests on, and the test holds it so a
/// later edit cannot quietly re-declare a blind reader.
const CONVICTED_PATTERNS: [(&str, &str, &str); 8] = [
    (
        "features.rpc",
        "(?i)\\b(app-server|rpc|daemon)\\b",
        "this build has no app-server, rpc, or daemon support",
    ),
    (
        "features.server",
        "(?i)\\b(serve|server|listen)\\b",
        "no serve mode: this binary neither serves nor listens",
    ),
    (
        "features.plugins",
        "(?i)\\bplugins?\\b",
        "plugins are not supported in this build",
    ),
    (
        "features.hooks",
        "(?i)\\bhooks?\\b",
        "no hook support in this build",
    ),
    (
        "features.skills_dir",
        "(?i)\\bskills?\\b",
        "no skills directory in this build",
    ),
    (
        "features.subagent_dispatch",
        "(?i)\\bsubagents?\\b",
        "this build cannot dispatch subagents",
    ),
    (
        "features.mcp",
        "(?i)\\bmcp\\b",
        "MCP support is absent from this build",
    ),
    ("features.acp", "(?i)\\bacp\\b", "this build speaks no ACP"),
];

#[test]
fn a_declared_instrument_carries_the_text_it_rejects() {
    // The shipped table's one declared instrument carries a control, and the
    // struct round-trips it: available to the reader with its control
    // attached.
    let contract = HarnessContract::packaged().expect("the shipped table parses");
    let declared: Vec<(&String, &ProbeDecl)> = contract
        .probe
        .iter()
        .filter(|(_, decl)| decl.kind == "declared")
        .collect();
    assert!(
        !declared.is_empty(),
        "the shipped table still declares at least one authority instrument"
    );
    for (field, decl) in declared {
        assert!(
            !decl.control.is_empty(),
            "declared instrument {field:?} must carry the text it rejects"
        );
    }
}

#[test]
fn the_shipped_table_carries_no_blind_declared_pattern() {
    // The load-time refusal is the guard; parsing the shipped table runs it
    // over every declared instrument, so a clean parse IS the assertion.
    let contract = HarnessContract::packaged().expect("the shipped table parses");
    for (field, decl) in &contract.probe {
        if decl.kind == "declared" {
            let regex = regex::Regex::new(&decl.pattern).expect("validated at load");
            assert!(
                !regex.is_match(&decl.control),
                "declared instrument {field:?} matches its own control; \
                 a reader that cannot reject its control cannot report absence"
            );
        }
    }
}

#[test]
fn every_convicted_pattern_matches_its_denial() {
    for (field, pattern, control) in CONVICTED_PATTERNS {
        let regex = regex::Regex::new(pattern).expect("historical pattern compiles");
        assert!(
            regex.is_match(control),
            "the {field:?} pattern must match its denial control (it was convicted on this)"
        );
    }
}

#[test]
fn restart_viewport_is_unprobeable_on_this_nodes_own_constraint() {
    let contract = HarnessContract::packaged().expect("the shipped table parses");
    let decl = contract.journeys.get("restart-viewport").expect("declared");
    assert_eq!(decl.kind, "unprobeable");
    assert!(
        decl.reason.contains("no live fleet restart"),
        "the reason is this node's own constraint, got: {}",
        decl.reason
    );
}

#[test]
fn fresh_install_journey_names_the_filtered_catalog_reader() {
    let contract = HarnessContract::packaged().expect("the shipped table parses");
    let decl = contract.journeys.get("fresh-install").expect("declared");
    assert_eq!(decl.kind, "unprobeable");
    assert!(
        decl.reason.contains("filtered catalog reader"),
        "the journey names the reader it consumes: {}",
        decl.reason
    );
    assert!(
        decl.reason.contains("refused as blind"),
        "the journey records why the unfiltered read is refused: {}",
        decl.reason
    );
}

/// The unfiltered catalog read, offered as the fresh-install journey's
/// reader: its pattern matches a catalog holding another plugin's mirrored
/// `fno:` names with no footnote install - the exact false positive the
/// audit measured. Offered as a declared instrument beside that control, it
/// is refused.
#[test]
fn the_unfiltered_catalog_read_is_refused_as_blind() {
    let decl = decl(
        "declared",
        "{bin} debug config --pure",
        r"(?i)\bfno:(target|review|archer)\b",
        "commands: fno:target, fno:review, fno:archer (registered by the mirroring plugin, no footnote install)",
    );
    let regex = regex::Regex::new(&decl.pattern).expect("compiles");
    assert!(
        regex.is_match(&decl.control),
        "the unfiltered read matches the mirroring plugin's fno: names with no footnote install"
    );
    assert!(
        decl.control.contains("no footnote install"),
        "the control is the measured false positive: {}",
        decl.control
    );
}

#[test]
fn isolation_reads_its_nonce_back_and_reports_the_real_root_pair() {
    let root = fno_agent::harness_reader::IsolatedRoot::establish("claude")
        .expect("an isolated root establishes in the test env");
    assert!(
        root.positive_read(),
        "the positive read: the nonce is read back from inside the isolated root"
    );
    assert_eq!(
        root.real_root_absent(),
        Some(true),
        "the paired negative read: the nonce is absent from the real state root"
    );
    // A child runs inside the root, never in the caller's checkout, so no
    // project `.fno/config.toml` reaches the probe.
    let mut cmd = std::process::Command::new("true");
    root.child_env(&mut cmd);
    let cwd = cmd.get_current_dir().expect("child_env pins the cwd");
    let fno_home = cmd
        .get_envs()
        .find(|(k, _)| *k == "FNO_HOME")
        .and_then(|(_, v)| v)
        .expect("child_env pins FNO_HOME");
    assert_eq!(std::path::Path::new(fno_home), cwd.join("fno"));
}

#[test]
fn a_verdict_without_a_marker_is_refused_at_construction() {
    let result =
        std::panic::catch_unwind(|| LineVerdict::new("SPAWN", "pass", "  ", 1, String::new()));
    assert!(
        result.is_err(),
        "a pass without a positive marker is a construction error"
    );
}

#[test]
fn retry_reads_a_marker_three_times_before_calling_it_absent() {
    let mut reads = 0;
    let verdict = retry_marker(
        "CLAIM",
        "live claim holder",
        || {
            reads += 1;
            if reads < 3 {
                String::new()
            } else {
                "holder-7".to_string()
            }
        },
        Duration::ZERO,
    );
    assert_eq!(verdict.status, "pass");
    assert_eq!(
        verdict.attempts, 3,
        "the marker was read three times before it landed"
    );
}

#[test]
fn the_watch_lease_answers_the_wait_for_ci_journey() {
    // Interactive harnesses with a daemon-routed wake read native.
    for harness in ["claude", "codex", "opencode", "agy", "pi", "gemini"] {
        assert_eq!(
            wait_for_ci_cell(harness),
            ("native", String::new()),
            "{harness}"
        );
    }
    // Unsupported harnesses read absent with the refusal quoted.
    for harness in ["grok"] {
        let (state, refusal) = wait_for_ci_cell(harness);
        assert_eq!(state, "absent", "{harness}");
        assert!(
            refusal.contains("cannot idle"),
            "{harness}: the refusal is quoted, got: {refusal}"
        );
    }
}

#[test]
fn the_live_spawn_takes_the_declared_headless_form_for_a_paneless_harness() {
    let contract = HarnessContract::packaged().expect("the shipped table parses");
    // zcode declares interactive_create unsupported and headless_create
    // supported, so a pane spawn refuses it at birth.
    assert_eq!(probe_substrate(&contract, "zcode"), Some("headless"));
    // A harness with an interactive create form keeps the spawn default.
    assert_eq!(probe_substrate(&contract, "claude"), None);
    // The probe routes through the one surviving spelling, `--route
    // provider,model`, never doubling a prefix; a lone half has no spelling.
    let args = |p, m| probe_route_args(p, m).join(" ");
    assert_eq!(args(Some("zai"), Some("glm-x")), "--route zai,glm-x");
    assert_eq!(args(Some("zai"), Some("zai/glm-x")), "--route zai,glm-x");
    assert_eq!(args(None, Some("glm-x")), "");
    assert_eq!(args(Some("zai"), None), "");
}

#[test]
fn the_isolated_config_carries_one_provider_with_its_key_file_pinned_to_the_real_home() {
    let mut record = toml::Table::new();
    record.insert("base_url".into(), "https://example.test/v1".into());
    record.insert("api_key_env".into(), "EXAMPLE_KEY".into());
    record.insert("api_key_file".into(), "~/.fno/.env".into());
    let text = isolated_provider_config("example", &record, std::path::Path::new("/real/home"));
    let parsed: toml::Table = toml::from_str(&text).expect("the record is valid TOML");
    assert_eq!(parsed.len(), 1, "no other config section crosses");
    let providers = parsed["model_routing"]["providers"]
        .as_table()
        .expect("model_routing.providers is a table");
    assert_eq!(providers.len(), 1, "only the named provider crosses");
    let copied = &providers["example"];
    // The child's `~` is the isolated home, so the key file is pinned.
    assert_eq!(
        copied["api_key_file"].as_str(),
        Some("/real/home/.fno/.env")
    );
    assert_eq!(copied["base_url"].as_str(), Some("https://example.test/v1"));
}

#[test]
fn a_refused_leaked_or_all_skip_live_run_fails_and_a_dry_run_does_not() {
    let report =
        |live: bool, lines: Vec<LineVerdict>| serde_json::json!({ "live": live, "lines": lines });
    let skip = LineVerdict::new("VIEW", "skip", "screen", 1, "none".to_string());
    let refused = serde_json::json!({ "live": true, "refused": "no root", "lines": [] });
    assert!(rubric_failure(&refused).unwrap().contains("no root"));
    let leaked = report(true, vec![isolation_line(true, Some(false))]);
    assert!(rubric_failure(&leaked).unwrap().contains("leaked"));
    assert!(rubric_failure(&report(true, vec![skip.clone()]))
        .unwrap()
        .contains("skipped"));
    assert_eq!(rubric_failure(&report(false, vec![skip])), None);
    let clean = report(true, vec![isolation_line(true, Some(true))]);
    assert_eq!(rubric_failure(&clean), None);
}

#[test]
fn a_run_refuses_the_callers_home_and_an_unprepared_folder() {
    let own = tempfile::tempdir().unwrap();
    let why = check_home(own.path(), own.path()).unwrap_err().to_string();
    assert!(why.contains("your own home"), "{why}");
    let bare = tempfile::tempdir().unwrap();
    let why = check_home(bare.path(), own.path()).unwrap_err().to_string();
    assert!(why.contains("marker"), "{why}");
    assert!(std::fs::read_dir(bare.path()).unwrap().next().is_none());
}

#[test]
fn a_home_without_plugin_files_fails_target_at_its_start() {
    assert_eq!(target_load(false, false, false), Some(Reason::TargetStart));
    assert_eq!(target_load(true, true, true), None);
}

#[test]
fn a_worker_with_no_pull_request_fails_target_ship_and_worker() {
    let facts = TaskFacts::default();
    assert!(facts.target().is_some());
    assert!(facts.ship().is_some());
    assert!(facts.worker().is_some());
}

#[test]
fn only_a_real_compaction_passes_the_compaction_step() {
    let role = "You still hold the role; compaction dropped the rules.";
    let resumed = format!("{{\"type\":\"user\"}}\n{role}\n");
    assert!(!compaction_step(&resumed, 1, 2));
    let compacted = format!("{{\"subtype\":\"compact_boundary\"}}\n{role}\n");
    assert!(compaction_step(&compacted, 1, 2));
    assert!(!compaction_step(&compacted, 1, 1), "no second check-in");
}

#[test]
fn a_spent_or_unreadable_budget_stops_the_next_cell() {
    let (now, limit) = (Duration::from_secs(1), Duration::from_secs(60));
    assert_eq!(
        budget_stop(Some(3.0), false, 3.0, now, limit),
        Some(Reason::SpendLimit)
    );
    assert_eq!(budget_stop(None, false, 3.0, now, limit), None);
    assert_eq!(
        budget_stop(None, true, 3.0, now, limit),
        Some(Reason::SpendUnreadable)
    );
}
