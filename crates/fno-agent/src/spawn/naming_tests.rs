use super::*;

#[test]
fn mint_dispatch_form_and_shaving() {
    let n = dispatch_agent_name(
        Some("ab"),
        "bp",
        "x-aaaa",
        Some("Ab Names"),
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(n, "ab-bp-aaaa-ab-names");
    let manual = dispatch_agent_name(None, "t", "x-aaaa", None, None, None, None).unwrap();
    assert_eq!(manual, "t-aaaa");
}

#[test]
fn model_segment_appends_and_refuses_unknown_only_when_blank_squeezes() {
    // Known model: longest-key-first substring match on the lowered model.
    let n = dispatch_agent_name(
        Some("ab"),
        "bp",
        "x-bbbb",
        Some("250ms Read Floor"),
        None,
        None,
        Some("glm-5.3-flash[1m]"),
    )
    .unwrap();
    assert_eq!(n, "ab-bp-bbbb-250ms-read-glm");
    // Unknown model squeezes to 8 alphanumeric characters.
    let n = dispatch_agent_name(
        Some("ab"),
        "t",
        "x-1",
        None,
        None,
        None,
        Some("Kimi K2 Thinking"),
    )
    .unwrap();
    assert_eq!(n, "ab-t-1-kimik2th");
    // Blank model is absent, never a segment of empty text.
    let n = dispatch_agent_name(Some("ab"), "t", "x-1", None, None, None, Some("  ")).unwrap();
    assert_eq!(n, "ab-t-1");
}

/// A node of another project than the cwd still names its worker: the
/// slug reads from the shared store the cwd resolves.
#[test]
fn node_worker_name_reads_the_slug_from_the_store() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::TempDir::new().unwrap();
    let saved = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", tmp.path());
    let graph = crate::state_layout::graph_anchor(tmp.path());
    crate::graph_store::seed_rows(
        &graph,
        &[serde_json::json!({
            "id": "fb-bd7a",
            "slug": "books-index-sweep-run",
            "title": "Books index sweep",
            "status": "idea",
            "project": "fno-books"
        })],
    )
    .unwrap();
    let sid = "cccccccc-ab12-0000-0000-000000000003";
    let named = node_worker_name("fb-bd7a", tmp.path(), sid);
    let missing = node_worker_name("fb-0000", tmp.path(), sid);
    // A project's agents.naming.worker renders every token it names.
    let project = tmp.path().join("proj");
    std::fs::create_dir_all(project.join(".fno")).unwrap();
    std::fs::write(
        project.join(".fno/config.toml"),
        "[agents.naming]\nworker = \"{node}-{slug}-{random}\"\n",
    )
    .unwrap();
    let templated = node_worker_name("fb-bd7a", &project, sid);
    match saved {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    assert_eq!(named.as_deref(), Some("t-books-index-sweep"));
    assert_eq!(missing, None);
    assert_eq!(templated.as_deref(), Some("fb-bd7a-books-index-sweep-ab12"));
}

/// The default template: `t-` and the first slug words, two when three
/// run long, and no model token. `{random}` is stable per session and is
/// never the session's own short id. Only a target seed binds a node.
#[test]
fn worker_template_renders_its_tokens() {
    let slug = |s: &str| {
        render_worker_name(
            DEFAULT_WORKER_TEMPLATE,
            &WorkerFacts {
                slug: Some(s),
                ..Default::default()
            },
        )
    };
    assert_eq!(
        slug("visual-approval-gate-two-paint").as_deref(),
        Some("t-visual-approval-gate")
    );
    assert_eq!(
        slug("spawned-workers-name-them-t-short").as_deref(),
        Some("t-spawned-workers-name")
    );
    assert_eq!(
        slug("observability-instrumentation-dashboards").as_deref(),
        Some("t-observability")
    );
    assert_eq!(slug("fix").as_deref(), Some("t-fix"));
    assert_eq!(slug("--"), None);
    let facts = WorkerFacts {
        node: Some("X-AAAA"),
        session: Some("cccccccc-AB12-0000-0000-000000000003"),
        ..Default::default()
    };
    let random = render_worker_name("w-{node}-{random}", &facts);
    assert_eq!(random.as_deref(), Some("w-x-aaaa-ab12"));
    // No skill fact, an unknown token, an open brace, a leading digit.
    for bad in ["{skill}-{node}", "{bogus}", "t-{node", "7-{node}"] {
        assert_eq!(render_worker_name(bad, &facts), None, "{bad}");
    }
    assert_eq!(seed_skill("/fno:blueprint x").as_deref(), Some("blueprint"));
    assert_eq!(
        target_seed_node("/fno:target x-aaaa").as_deref(),
        Some("x-aaaa")
    );
    assert_eq!(
        target_seed_node("$fno:target L x-aaaa").as_deref(),
        Some("x-aaaa")
    );
    assert_eq!(target_seed_node("/fno:blueprint x-aaaa"), None);
    assert_eq!(target_seed_node("go"), None);
}

#[test]
fn a_bare_node_seed_binds_its_slug() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::TempDir::new().unwrap();
    let saved = std::env::var_os("FNO_STATE_DIR");
    std::env::set_var("FNO_STATE_DIR", tmp.path());
    let graph = crate::state_layout::graph_anchor(tmp.path());
    crate::graph_store::seed_rows(
        &graph,
        &[serde_json::json!({
            "id": "fb-2604",
            "slug": "spawn-flags-ride-verbatim",
            "title": "Spawn flags ride verbatim",
            "status": "idea",
            "project": "fno"
        })],
    )
    .unwrap();
    let (_, name) = worker_mint(None, Some("fb-2604"), None, tmp.path());
    match saved {
        Some(v) => std::env::set_var("FNO_STATE_DIR", v),
        None => std::env::remove_var("FNO_STATE_DIR"),
    }
    assert_eq!(name.as_deref(), Some("t-spawn-flags-ride"));
}

#[test]
fn a_prompt_seed_names_the_worker_from_its_words() {
    let (_, name) = worker_mint(
        None,
        Some("fix the login bug today"),
        None,
        std::path::Path::new("."),
    );
    // The {slug} token keeps three words, the naming convention's own cut.
    assert_eq!(name.as_deref(), Some("t-fix-the-login"));
    // Four words fit the cap; a long word run cuts at a boundary.
    let (_, long) = worker_mint(
        None,
        Some("refactor the entire ingestion pipeline end to end"),
        None,
        std::path::Path::new("."),
    );
    let named = long.expect("a prompt names the worker");
    let words = named.trim_start_matches("t-").split('-').count();
    assert!((2..=4).contains(&words), "{named}");
}

#[test]
fn parse_positional_grammar() {
    let p = parse_dispatch_agent_name(Some("ab-bp-x-aaaa-slug")).unwrap();
    assert_eq!(p.source.as_deref(), Some("ab"));
    assert_eq!(p.command, "bp");
    assert_eq!(p.node.as_deref(), Some("x-aaaa"));
    assert_eq!(p.tail, "slug");
    // Bare-hex node: parsed as the node, hex kept bare.
    let p = parse_dispatch_agent_name(Some("ab-bp-84b2-slug")).unwrap();
    assert_eq!(p.node.as_deref(), Some("84b2"));
    assert_eq!(p.tail, "slug");
    // A node prefix colliding with a code never misreads as a source.
    let p = parse_dispatch_agent_name(Some("t-x-aaaa")).unwrap();
    assert!(p.source.is_none());
    assert_eq!(p.command, "t");
    assert_eq!(p.node.as_deref(), Some("x-aaaa"));
    // Typed identities stay opaque.
    let p = parse_dispatch_agent_name(Some("ro-t-session-abcd1234")).unwrap();
    assert!(p.node.is_none());
    assert_eq!(p.tail, "session-abcd1234");
    // Pre-cutover names resolve through the legacy read window.
    let legacy = parse_dispatch_agent_name(Some("target-x-aaaa-1")).unwrap();
    assert_eq!(legacy.source.as_deref(), None);
    assert_eq!(
        (
            legacy.command.as_str(),
            legacy.node.as_deref(),
            legacy.tail.as_str()
        ),
        ("t", Some("x-aaaa"), "1")
    );
    let legacy = parse_dispatch_agent_name(Some("think-x-aaaa-retro")).unwrap();
    assert_eq!(
        (legacy.command.as_str(), legacy.node.as_deref()),
        ("th", Some("x-aaaa"))
    );
    assert!(parse_dispatch_agent_name(Some("j-x-cccc-2")).is_none());
}

#[test]
fn bridge_forms() {
    let n = bridge_name(
        None,
        "x-aaaa",
        Some("Ab Names"),
        None,
        None,
        Some("ab"),
        Some("bp"),
        None,
    )
    .unwrap();
    assert_eq!(n, "ab-bp-aaaa-ab-names");
    assert_eq!(
        bridge_name(
            Some("legacy"),
            "x-1",
            None,
            None,
            None,
            Some("ab"),
            Some("t"),
            None,
        )
        .unwrap_err()
        .exit,
        2
    );
    assert_eq!(
        bridge_name(None, "x-1", None, None, None, Some("ab"), None, None)
            .unwrap_err()
            .exit,
        2
    );
    assert_eq!(
        bridge_name(None, "x-1", None, None, None, None, None, None)
            .unwrap_err()
            .exit,
        2
    );
    let n = bridge_name(Some("target"), "x-cccc", None, None, None, None, None, None).unwrap();
    assert_eq!(n, "target-cccc");
    // One positional (empty prefix) with a command is the node.
    let n = bridge_name(
        None,
        "x-aaaa",
        None,
        None,
        None,
        Some("kl"),
        Some("th"),
        None,
    )
    .unwrap();
    assert_eq!(n, "kl-th-aaaa");
}

#[test]
fn name_codes_check_refuses_an_unknown_source() {
    // A doctored row list exercises the audit's negative path without
    // breaking the real inventory: an unknown source names the site.
    let rows = vec![("x-site".to_string(), "zz".to_string(), "t".to_string())];
    let problems = provenance_problems(&rows, dispatch_sources(), dispatch_commands());
    assert!(
        problems
            .iter()
            .any(|p| p.contains("x-site: unknown source \"zz\"")),
        "expected the unknown-source problem, got {problems:?}"
    );
}
