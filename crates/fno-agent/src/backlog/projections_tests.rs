use super::*;

#[test]
fn id_display_number_shows_the_number_first_with_the_hex_beside_it() {
    let held = std::collections::HashMap::from([
        ("go-1a2b".to_string(), "go-1".to_string()),
        ("no-number-x".to_string(), "x-7".to_string()),
    ]);
    assert_eq!(display_id("go-1a2b", &held), "go-1 (go-1a2b)");
    assert_eq!(
        display_id("plain", &std::collections::HashMap::new()),
        "plain"
    );
}

#[test]
fn graph_md_cards_carry_lane_blockers_and_done_links() {
    let entries = vec![
        json!({"id": "x-1", "title": "Blocked thing", "status": "ready", "priority": "p2",
                   "project": "fno", "blocked_by": ["x-2"], "plan_path": "internal/p.md"}),
        json!({"id": "x-2", "title": "The blocker", "status": "ready", "priority": "p1",
                   "type": "feature"}),
        json!({"id": "x-3", "title": "Shipped", "status": "done", "project": "fno",
                   "completed_at": "2026-01-02T00:00:00Z", "pr_url": "https://github.com/o/r/pull/9",
                   "additional_prs": [{"number": 10, "note": "follow-up"}],
                   "artifact_url": "javascript:alert(1)"}),
    ];
    let md = render_graph_md(&entries, true);
    assert!(md.starts_with("---\nkanban-plugin: board\n---\n\n## In Progress\n\n\n## Now\n"));
    assert!(md.contains(
            "- [ ] **Blocked thing** `x-1` · fno · p2 · audience?\n  internal/p.md\n  blocked by: x-2 (The blocker)"
        ));
    assert!(md.contains("- [ ] **The blocker** `x-2` · (unscoped) · p1 · audience? · [orphan]"));
    assert!(md.contains(
            "- [x] **Shipped** `x-3` · fno · p2 · audience?\n  https://github.com/o/r/pull/9\n  #10 - follow-up\n  artifact: `javascript:alert(1)`"
        ));
    assert!(md.ends_with("%% kanban:settings\n```\n{\"kanban-plugin\":\"board\"}\n```\n%%\n"));
    let plain = render_graph_md(&entries, false);
    assert!(plain.starts_with("## In Progress\n"));
    assert!(!plain.contains("kanban:settings"));
}

#[test]
fn bases_refuse_a_hand_authored_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("epics.base");
    let content = &bases()[0].1;
    assert_eq!(write_base(&path, content), "written");
    assert_eq!(write_base(&path, content), "unchanged");
    std::fs::write(&path, "hand made\n").unwrap();
    assert_eq!(write_base(&path, content), "refused");
    assert!(content.starts_with(GENERATED_MARKER));
}

#[test]
fn render_targets_refuse_unknown_keys_and_relative_paths() {
    assert!(parse_target(&json!({"path": "/tmp/b.html", "scpoe": "x"}))
        .unwrap_err()
        .contains("unknown key(s) 'scpoe'"));
    assert!(parse_target(&json!({"path": "rel/b.html"}))
        .unwrap_err()
        .contains("must be absolute"));
    let target = parse_target(&json!({"path": "/tmp/b.html", "project": "fno"})).unwrap();
    assert_eq!(target.scope, "fno");
    assert_eq!(target.projection, "local");
    // An empty scope would widen to every project; it refuses instead.
    assert!(parse_target(&json!({"path": "/tmp/b.html", "scope": " "}))
        .unwrap_err()
        .contains("scope must not be empty"));
    let star = parse_target(&json!({"path": "/tmp/b.html", "scope": "*"})).unwrap();
    assert_eq!(star.scope, "all");
}

#[test]
fn render_path_expands_one_target_per_workspace_project() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("work.toml");
    let body = format!(
            "[[work.workspaces.main.projects]]\nname = \"alpha\"\npath = \"{p}\"\n[[work.workspaces.main.projects]]\nname = \"beta\"\npath = \"{p}\"\n",
            p = dir.path().display()
        );
    std::fs::write(&cfg, body).unwrap();
    let _a = crate::claims::EnvVarGuard::set("FNO_CONFIG", cfg.to_str().unwrap());
    let _b = crate::claims::EnvVarGuard::set("FNO_GLOBAL_SETTINGS_PATH", cfg.to_str().unwrap());
    let template = format!("{}/{{project}}/b.html", dir.path().display());
    let global = json!({"backlog": {"render_path": template}});
    let targets = targets_from_global(&global, &[], None);
    let get = |s: &str| {
        targets
            .iter()
            .find(|t| t.scope == s)
            .map(|t| t.path.clone())
    };
    assert_eq!(
        get("alpha"),
        Some(format!("{}/alpha/b.html", dir.path().display()))
    );
    assert_eq!(
        get("beta"),
        Some(format!("{}/beta/b.html", dir.path().display()))
    );
}

#[test]
fn render_targets_row_overrides_the_template_row_for_its_project() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("work.toml");
    let body = format!(
            "[[work.workspaces.main.projects]]\nname = \"alpha\"\npath = \"{p}\"\n[[work.workspaces.main.projects]]\nname = \"beta\"\npath = \"{p}\"\n",
            p = dir.path().display()
        );
    std::fs::write(&cfg, body).unwrap();
    let _a = crate::claims::EnvVarGuard::set("FNO_CONFIG", cfg.to_str().unwrap());
    let _b = crate::claims::EnvVarGuard::set("FNO_GLOBAL_SETTINGS_PATH", cfg.to_str().unwrap());
    let template = format!("{}/{{project}}/b.html", dir.path().display());
    let explicit = format!("{}/beta.html", dir.path().display());
    let global = json!({
        "backlog": {
            "render_path": template,
            "render_targets": [{"path": explicit, "scope": "beta"}],
        }
    });
    let targets = targets_from_global(&global, &[], None);
    let get = |s: &str| {
        targets
            .iter()
            .find(|t| t.scope == s)
            .map(|t| t.path.clone())
    };
    assert_eq!(get("beta"), Some(explicit), "explicit row wins for beta");
    assert_eq!(
        get("alpha"),
        Some(format!("{}/alpha/b.html", dir.path().display()))
    );
}

#[test]
fn render_path_without_the_placeholder_contributes_no_rows() {
    let global = json!({"backlog": {"render_path": "/tmp/fixed.html"}});
    let targets = targets_from_global(&global, &[], None);
    assert!(
        targets.iter().all(|t| t.scope == "all"),
        "no per-project rows: {targets:?}"
    );
}

/// A `render_path` template row for a workspace project with no live
/// rows skips quietly: the engine reads an empty named scope as the
/// typo'd-project signature and an enumerated scope cannot be a typo.
/// An explicit row for the same project still materializes (typed
/// scope, empty means suspect), and `None` (store unreadable) keeps
/// every template row so the engine reports the store.
#[test]
fn render_path_skips_template_rows_for_projects_with_no_live_rows() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("work.toml");
    let body = format!(
            "[[work.workspaces.main.projects]]\nname = \"alpha\"\npath = \"{p}\"\n[[work.workspaces.main.projects]]\nname = \"beta\"\npath = \"{p}\"\n",
            p = dir.path().display()
        );
    std::fs::write(&cfg, body).unwrap();
    let _a = crate::claims::EnvVarGuard::set("FNO_CONFIG", cfg.to_str().unwrap());
    let _b = crate::claims::EnvVarGuard::set("FNO_GLOBAL_SETTINGS_PATH", cfg.to_str().unwrap());
    let template = format!("{}/{{project}}/b.html", dir.path().display());
    let global = json!({"backlog": {"render_path": template}});
    let populated: BTreeSet<String> = ["alpha".to_string()].into_iter().collect();
    assert_eq!(
        populated_projects(&[
            json!({"project": "alpha"}),
            json!({"project": ""}),
            json!({"id": "x-1"}),
        ]),
        populated,
        "only non-empty project names join the set"
    );
    let targets = targets_from_global(&global, &[], Some(&populated));
    assert!(
        targets.iter().any(|t| t.scope == "alpha"),
        "the populated project's row stays: {targets:?}"
    );
    assert!(
        !targets.iter().any(|t| t.scope == "beta"),
        "the empty project's row skips: {targets:?}"
    );
    let explicit = format!("{}/beta.html", dir.path().display());
    let global = json!({
        "backlog": {
            "render_path": template,
            "render_targets": [{"path": explicit, "scope": "beta"}],
        }
    });
    let targets = targets_from_global(&global, &[], Some(&populated));
    assert!(
        targets
            .iter()
            .any(|t| t.scope == "beta" && t.path == explicit),
        "the explicit typed row still dispatches: {targets:?}"
    );
    let global = json!({"backlog": {"render_path": template}});
    let targets = targets_from_global(&global, &[], None);
    assert!(
        targets.iter().any(|t| t.scope == "beta"),
        "no store answer keeps the row a store answer would skip: {targets:?}"
    );
}

#[test]
fn project_local_backlog_value_reads_only_project_layers() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let cfg_dir = root.join(".fno");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("config.toml"),
        "backlog.render_targets = []\nbacklog.render_path = \"/tmp/p/{project}.html\"\n",
    )
    .unwrap();
    let _n = crate::claims::EnvVarGuard::set("FNO_NO_CANONICAL_CONFIG", "1");
    let value = crate::backlog::advance_settings::project_local_backlog_value_at(
        Some(&root),
        "render_path",
    );
    assert_eq!(
        value,
        Some(json!("/tmp/p/{project}.html")),
        "the project file's value is the answer"
    );
    let bare = dir.path().join("bare");
    let none = crate::backlog::advance_settings::project_local_backlog_value_at(
        Some(&bare),
        "render_targets",
    );
    assert_eq!(none, None, "no project file, no value");
}

#[test]
fn public_roadmap_html_carries_titles_and_no_id_slug_or_pr_number() {
    let entries = vec![
        json!({"id": "x-1a2b", "slug": "ship-the-thing", "title": "Ship <the> thing", "status": "ready",
               "priority": "p1", "project": "fno", "pr_number": 77,
               "pr_url": "https://github.com/o/r/pull/77"}),
        json!({"id": "x-3c4d", "slug": "ref-leak", "title": "Fix x-9f3e after #12", "status": "ready",
               "project": "fno"}),
        json!({"id": "x-5e6f", "slug": "quiet", "title": "Private", "status": "ready",
               "project": "fno", "public": false}),
    ];
    let html = render_public_roadmap_html(&entries, "fno");
    assert!(
        html.contains("<li>Ship &lt;the&gt; thing <small>p1</small></li>"),
        "{html}"
    );
    for leaked in [
        "x-1a2b",
        "ship-the-thing",
        "77",
        "pull",
        "href",
        "x-9f3e",
        "#12",
        "Private",
    ] {
        assert!(!html.contains(leaked), "{leaked} leaked: {html}");
    }
}
