use super::*;
use serde_json::json;

fn page(org: Value, entries: Vec<Value>) -> String {
    render(
        &org,
        &entries,
        "2026-09-12T00:00:00Z",
        60,
        &Ok(crate::team_split::TeamSplits::default()),
        None,
        &Ok(Default::default()),
    )
}

fn base_team() -> Value {
    json!({
        "holder": "lead", "level": 2, "scope": "e-1", "grantor": "human",
        "status": "live", "agree": true, "reason": null, "team_source": "both",
        "scope_nodes": {"status": "ok", "counts": {"in_progress": 1, "done": 2},
            "owned_counts": {"in_progress": 1},
            "total": 3, "omitted": 1,
            "nodes": [{"id": "x-1", "status": "in_progress", "worker": "w1",
                       "pr_number": 7, "sessions": ["s1"]}]}
    })
}

fn base_org(teams: Value) -> Value {
    json!({"teams": teams, "conflicts": [], "registry_readable": true,
               "graph_readable": true,
               "summary": {"total": 1, "manifest_only": 0, "sweep_ran": true,
                           "disagreements": 0, "unknowns": 0, "splits": 0}})
}

#[test]
fn hostile_fields_are_escaped() {
    let mut team = base_team();
    team["holder"] = json!("<script>x</script>");
    team["scope_nodes"]["nodes"] = json!([{"id": "x-1", "status": "in_progress",
            "worker": "<img>", "pr_number": 7}]);
    let page = page(base_org(json!([team])), vec![]);
    // The page carries its own inline age script, so the hostile payload
    // is what must stay raw-HTML-free, not the script tag itself.
    assert!(!page.contains("<script>x</script>"));
    assert!(page.contains("&lt;script&gt;"));
    assert!(!page.contains("<img"));
}

#[test]
#[cfg(unix)]
fn publishes_lead_html_at_mode_0600() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("rundown-mode-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("FNO_AGENT_HOME", &dir);
    let org_path = dir.join("org.json");
    let graph_path = dir.join("graph.json");
    let out_path = dir.join("rundown.html");
    std::fs::write(&org_path, base_org(json!([base_team()])).to_string()).unwrap();
    crate::graph_store::seed_rows(&graph_path, &[]).unwrap();
    let args: Vec<String> = [
        "--org-json",
        org_path.to_str().unwrap(),
        "--graph",
        graph_path.to_str().unwrap(),
        "--generated",
        "2026-09-12T00:00:00Z",
        "--out",
        out_path.to_str().unwrap(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    assert_eq!(run_lead_ledger(&args), 0);
    let mode = std::fs::metadata(&out_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "rundown.html must match graph.html's 600 mode");
    std::env::remove_var("FNO_AGENT_HOME");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn double_rule_flips_the_verdict_and_marks_the_tile_bad() {
    let splits = Ok(crate::team_split::TeamSplits {
        double_ruled: vec![crate::team_split::ScopeSplit {
            scope: "shared".into(),
            holders: vec!["lead-a".into(), "lead-b".into()],
        }],
        stale: Vec::new(),
    });
    let page = render(
        &base_org(json!([base_team()])),
        &[],
        "2026-09-12T00:00:00Z",
        60,
        &splits,
        None,
        &Ok(Default::default()),
    );
    assert!(page.contains("The org disagrees with itself."));
    assert!(page.contains(
            "<div class=\"fact bad\"><span class=\"fv\">1</span><span class=\"fl\">double ruled</span></div>"
        ));
}

#[test]
fn an_unread_registry_renders_dashes_with_the_reason_never_zero() {
    let page = render(
        &base_org(json!([base_team()])),
        &[],
        "2026-09-12T00:00:00Z",
        60,
        &Err("team split read failed: boom".to_string()),
        None,
        &Ok(Default::default()),
    );
    assert!(page.contains(
            "<div class=\"fact\"><span class=\"fv\">-</span><span class=\"fl\">double ruled</span></div>"
        ));
    assert!(page.contains(
            "<div class=\"fact\"><span class=\"fv\">-</span><span class=\"fl\">stale teams</span></div>"
        ));
    assert!(page.contains("team split read failed: boom"));
}

#[test]
fn pr_links_only_https_urls() {
    let mut team = base_team();
    team["scope_nodes"]["nodes"] = json!([
        {"id": "x-1", "status": "in_progress", "pr_number": 7, "sessions": []},
        {"id": "x-2", "status": "ready", "pr_number": 8, "sessions": []},
        {"id": "x-3", "status": "blocked", "sessions": []}
    ]);
    let entries = vec![
        json!({"id": "x-1", "pr_url": "javascript:alert(1)"}),
        json!({"id": "x-2", "pr_url": "https://github.com/o/r/pull/8"}),
    ];
    let page = page(base_org(json!([team])), entries);
    assert!(page.contains("<td class=\"num\">#7</td>"));
    assert!(!page.contains("javascript:alert"));
    assert!(page.contains("<a class=\"pr\" href=\"https://github.com/o/r/pull/8\">#8</a>"));
    assert!(page.contains("<span class=\"pr none\">-</span>"));
}

#[test]
fn page_carries_one_reload_script_before_body_close() {
    let page = page(base_org(json!([base_team()])), vec![]);
    let tag = "<script data-fno-reload=\"60\">";
    assert_eq!(page.matches(tag).count(), 1, "exactly one reload tag");
    let tail = format!("{tag}{PAGE_RELOAD_JS}</script></body></html>");
    assert!(
        page.ends_with(&tail),
        "the reload script is the last thing before the page close"
    );
}

#[test]
fn reload_interval_reads_60_unless_a_whole_non_negative_number() {
    assert_eq!(reload_secs(None), 60);
    assert_eq!(reload_secs(Some(toml::Value::Integer(-1))), 60);
    assert_eq!(reload_secs(Some(toml::Value::Float(90.5))), 60);
    assert_eq!(reload_secs(Some(toml::Value::String("90".into()))), 60);
    assert_eq!(reload_secs(Some(toml::Value::Integer(0))), 0);
    assert_eq!(reload_secs(Some(toml::Value::Integer(120))), 120);
}

fn home() -> crate::paths::AgentsHome {
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("team-ledger-test-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    crate::paths::AgentsHome::at(dir.join("home"))
}

#[test]
#[cfg(unix)]
fn team_ledger_success_writes_one_acted_row_through_the_rust_front() {
    // The real runner, not a synthetic Ok: FNO_BIN pins a stub naming a
    // real page.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior_bin = std::env::var_os("FNO_BIN");
    let dir = tempfile::tempdir().unwrap();
    let page = dir.path().join("rundown.html");
    std::fs::write(&page, b"<html></html>").unwrap();
    let stub = crate::write_exec_stub(
        dir.path(),
        "fno",
        &format!("#!/bin/sh\necho \"lead ledger: {}\"\n", page.display()),
    );
    std::env::set_var("FNO_BIN", &stub);
    let h = home();
    let (o, named) = emit_one(&h, || run_ledger(5));
    assert_eq!(o.acted, 1);
    assert_eq!(o.skip_reason, None);
    assert_eq!(o.detail, format!("{} rendered", page.display()));
    assert_eq!(named, Some(page.display().to_string()));
    // The wrong-page defense: exit 0 naming an absent page is an error
    // row, so a rename can never again read as rendered.
    let ghost = crate::write_exec_stub(
        dir.path(),
        "fno",
        "#!/bin/sh\necho \"lead ledger: /nonexistent/ghost.html\"\n",
    );
    std::env::set_var("FNO_BIN", &ghost);
    let (o, ghost_named) = emit_one(&h, || run_ledger(5));
    match prior_bin {
        Some(v) => std::env::set_var("FNO_BIN", v),
        None => std::env::remove_var("FNO_BIN"),
    }
    assert_eq!(ghost_named, None, "a failed run names no page");
    assert_eq!(o.acted, 0);
    assert_eq!(o.skip_reason.as_deref(), Some("error"));
    assert!(o.detail.contains("named path missing"), "{}", o.detail);
    let log = crate::events::committed_journal_text(&h.events_jsonl());
    assert_eq!(
        log.matches("\"arm\":\"team_ledger\"").count(),
        2,
        "log: {log}"
    );
    assert_eq!(log.matches("\"acted\":1").count(), 1, "log: {log}");
    assert!(log.contains("\"interval_s\":300"), "log: {log}");
}

#[test]
#[cfg(unix)]
fn team_ledger_spawns_exactly_the_door_argv_table_row() {
    // Law D3141, leg one: the arm spawns the door_argv table row
    // verbatim, so the fno side's resolution leg (which classifies the
    // same rows against the live menu) holds the argv that actually
    // runs. The stub names a real page on stdout (run_ledger's parse
    // contract) and drops its own argv beside it for the assertion.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior_bin = std::env::var_os("FNO_BIN");
    let dir = tempfile::tempdir().unwrap();
    let page = dir.path().join("rundown.html");
    std::fs::write(&page, b"<html></html>").unwrap();
    let argv_path = dir.path().join("argv.txt");
    let stub = crate::write_exec_stub(
        dir.path(),
        "fno",
        &format!(
            "#!/bin/sh\necho \"lead ledger: {}\"\nprintf '%s\\n' \"$@\" > {}\n",
            page.display(),
            argv_path.display()
        ),
    );
    std::env::set_var("FNO_BIN", &stub);
    let run = run_ledger(5);
    match prior_bin {
        Some(v) => std::env::set_var("FNO_BIN", v),
        None => std::env::remove_var("FNO_BIN"),
    }
    let named = run.unwrap_or_else(|e| panic!("run_ledger failed: {e}"));
    assert_eq!(named, page.display().to_string());
    let argv: Vec<String> = std::fs::read_to_string(&argv_path)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        argv,
        crate::door_argv::TEAM_LEDGER,
        "the arm's spawned argv must equal the door_argv table row"
    );
}

#[test]
#[cfg(unix)]
fn a_render_that_outlives_its_budget_is_killed_and_reads_as_an_error() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior_bin = std::env::var_os("FNO_BIN");
    let dir = tempfile::tempdir().unwrap();
    let stub = crate::write_exec_stub(dir.path(), "fno", "#!/bin/sh\nsleep 30\n");
    std::env::set_var("FNO_BIN", &stub);
    let started = std::time::Instant::now();
    let run = run_ledger(1);
    match prior_bin {
        Some(v) => std::env::set_var("FNO_BIN", v),
        None => std::env::remove_var("FNO_BIN"),
    }
    assert!(started.elapsed().as_secs() < 20, "the stall was not cut");
    assert!(run.unwrap_err().contains("killed after 1s"));
}

#[test]
fn ledger_render_budget_covers_the_measured_loaded_cost_under_the_beat() {
    // The 2026-11-28 band: the loaded render measured 51 s wall at load
    // 48, one beat was killed at an 80 s scaled budget, and 38 more at
    // the old 60 s floor. The floor must stay above that measured cost,
    // or the stall guard kills real renders again; the cap must stay
    // under the 300 s beat, or a stuck child holds the one-in-flight
    // gate past the arm's own next tick.
    assert!(
        LEDGER_BUDGET_FLOOR_S >= 90,
        "floor {LEDGER_BUDGET_FLOOR_S}s is back inside the measured 51-80s+ loaded render cost"
    );
    assert!(
        LEDGER_BUDGET_CAP_S < TEAM_LEDGER_INTERVAL_S,
        "cap {LEDGER_BUDGET_CAP_S}s must stay under the {TEAM_LEDGER_INTERVAL_S}s beat"
    );
    assert!(
        LEDGER_BUDGET_FLOOR_S <= LEDGER_BUDGET_CAP_S,
        "floor {LEDGER_BUDGET_FLOOR_S}s above cap {LEDGER_BUDGET_CAP_S}s"
    );
}

#[test]
#[cfg(unix)]
fn a_default_lead_html_named_as_rendered_is_an_error_row() {
    // The unfaithful-root defense: a state root the door cannot resolve
    // faithfully forwards bare `lead ledger`, whose default names
    // lead.html, a page the /team route never reads. Exit 0 naming it
    // stays an error row, so a fallback render never reads as rendered.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior_bin = std::env::var_os("FNO_BIN");
    let dir = tempfile::tempdir().unwrap();
    let lead = dir.path().join("lead.html");
    std::fs::write(&lead, b"<html></html>").unwrap();
    let stub = crate::write_exec_stub(
        dir.path(),
        "fno",
        &format!("#!/bin/sh\necho \"lead ledger: {}\"\n", lead.display()),
    );
    std::env::set_var("FNO_BIN", &stub);
    let run = run_ledger(5);
    match prior_bin {
        Some(v) => std::env::set_var("FNO_BIN", v),
        None => std::env::remove_var("FNO_BIN"),
    }
    let err = run.unwrap_err();
    assert!(err.contains("not the rundown page"), "{err}");
}

#[test]
fn a_page_served_since_its_render_ungates_the_next_tick() {
    // Option A's mtime verdict: no marker reads never-served; a fresh
    // marker ungates; a fresh render (the page newer than the marker)
    // re-gates. The skip row keeps the beat visible while standing
    // down, so a standing-down arm is never told from a dead one.
    let dir = tempfile::tempdir().unwrap();
    let page = dir.path().join("rundown.html");
    std::fs::write(&page, b"<html></html>").unwrap();
    // Mtimes are SET, not slept on: equal timestamps on a coarse
    // filesystem cannot flake the strict comparison.
    let set_mtime = |path: &std::path::Path, secs: u64| {
        std::fs::File::options()
            .append(true)
            .open(path)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .unwrap();
    };
    let marker = std::path::PathBuf::from(format!("{}.served", page.display()));
    std::fs::write(&marker, b"").unwrap();
    set_mtime(&marker, 500);
    set_mtime(&page, 1_000);
    assert!(!served_since_render(&page), "no fresh marker: not served");
    set_mtime(&marker, 2_000);
    assert!(served_since_render(&page), "a fresh marker ungates");
    set_mtime(&page, 3_000);
    assert!(
        !served_since_render(&page),
        "a fresh render re-gates the arm"
    );
    let h = home();
    emit_skip_row(&h);
    let log = crate::events::committed_journal_text(&h.events_jsonl());
    assert!(log.contains("\"skip_reason\":\"not served\""), "log: {log}");
}
