use super::*;
use serde_json::json;

const PLAN_BODY: &str = "---\nclaims: t-0001\nstatus: ready\nkind: quick-plan\npriority: p1\n---\n\n# A plan\n\nBody.\n";

struct Fixture {
    _dir: tempfile::TempDir,
    graph: std::path::PathBuf,
    plan: std::path::PathBuf,
}

fn fixture(extra: Value) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let plan = dir.path().join("plan.md");
    std::fs::write(&plan, PLAN_BODY).unwrap();
    let mut entry = json!({
        "id": "t-0001",
        "slug": "a-plan",
        "plan_path": plan.display().to_string(),
        "cwd": dir.path().display().to_string(),
    });
    if let Some(obj) = extra.as_object() {
        for (k, v) in obj {
            entry[k.as_str()] = v.clone();
        }
    }
    let graph = dir.path().join("graph.json");
    crate::graph_store::seed_rows(&graph, &[entry]).unwrap();
    Fixture {
        _dir: dir,
        graph,
        plan,
    }
}

fn set_payload(graph_path: String) -> Value {
    json!({
        "op": "hold-set",
        "node": "t-0001",
        "reason": "condition R",
        "release_when": "when W",
        "set_by": "team",
        "graph": graph_path,
    })
}

fn release_payload(graph_path: String, evidence: &str) -> Value {
    json!({
        "op": "hold-release",
        "node": "t-0001",
        "evidence": evidence,
        "graph": graph_path,
    })
}

fn hold_entry(f: &Fixture) -> Value {
    crate::graph_store::read_rows(&f.graph).unwrap()[0].clone()
}

#[test]
fn set_refusals_write_nothing() {
    let fx = fixture(json!({}));
    let g = fx.graph.display().to_string();
    let payloads = [
        json!({"op": "hold-set", "node": "t-nope", "reason": "r", "release_when": "w", "set_by": "s", "graph": g}),
        json!({"op": "hold-set", "node": "t-0001", "reason": "  ", "release_when": "w", "set_by": "s", "graph": g}),
        json!({"op": "hold-set", "node": "t-0001", "reason": "r", "release_when": "w", "set_by": "s", "review_on": "2026-13-99", "graph": g}),
        json!({"op": "hold-set", "node": "t-0001", "graph": g}),
    ];
    for payload in payloads {
        let out = run("hold-set", &payload);
        let r: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(r["exit_code"], 2, "{out}");
    }
    let out = run("hold-set", &json!({"op": "hold-set"}));
    assert!(out.contains("node"), "{out}");
    assert_eq!(std::fs::read_to_string(&fx.plan).unwrap(), PLAN_BODY);
}

#[test]
fn a_failed_readback_restores_the_original_bytes() {
    let fx = fixture(json!({}));
    let original = std::fs::read_to_string(&fx.plan).unwrap();
    let entry = hold_entry(&fx);
    let err = write_proven(
        &fx.plan,
        &entry,
        &format!("{original}dispatch_hold: 42\n"),
        &original,
        HoldState::Held,
    );
    let err = err.unwrap();
    assert_eq!(err["exit_code"], 1);
    let detail = err["detail"].as_str().unwrap();
    assert!(detail.contains("readback answered"), "{detail}");
    assert!(detail.contains("restored"), "{detail}");
    assert_eq!(std::fs::read_to_string(&fx.plan).unwrap(), original);
}

// --- the release guard: user-set and question-naming holds ----

fn seed_decision(path: &std::path::Path, id: &str, subject: &str, authority: &str) {
    seed_attested(path, id, subject, authority, "question-board");
}

fn seed_attested(path: &std::path::Path, id: &str, subject: &str, authority: &str, by: &str) {
    let line = json!({
        "type": "operator_decision",
        "ts": "2026-10-01T00:00:00Z",
        "data": {
            "decision_id": id,
            "subject": subject,
            "decision": "Ruling.",
            "text": "Ruling.",
            "authority_source": authority,
            "attested_by": by,
        },
    });
    let mut text = std::fs::read_to_string(path).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&line.to_string());
    text.push('\n');
    std::fs::write(path, text).unwrap();
}

fn release_with_decisions(
    graph: &std::path::Path,
    evidence: &str,
    decisions: &std::path::Path,
) -> Value {
    let rows = crate::graph_store::read_rows(graph).unwrap();
    let out = release_hold(
        &rows[0],
        "t-0001",
        &release_payload(graph.display().to_string(), evidence),
        &rows,
        graph,
        decisions,
    );
    serde_json::from_str(&out).unwrap()
}

#[test]
fn the_ruling_must_govern_the_hold_foreign_subjects_and_lanes_refuse() {
    let fx = fixture(json!({}));
    let decisions = fx._dir.path().join("decisions.jsonl");
    let mut set = set_payload(fx.graph.display().to_string());
    set["set_by"] = json!("user");
    run("hold-set", &set);

    // A live operator row at a DIFFERENT subject governs nothing here;
    // the 2026-10-09 live case read one as a full release.
    seed_decision(&decisions, "d-foreign", "t-other", "operator");
    let r = release_with_decisions(&fx.graph, "d-foreign", &decisions);
    assert_eq!(r["outcome"], "refused", "{r}");
    assert!(r["detail"].as_str().unwrap().contains("governs nothing"));
    assert!(matches!(dispatch_hold(&hold_entry(&fx)), HoldState::Held));

    // A coordination-lane row at the right subject is still not law.
    seed_decision(&decisions, "d-coord", "t-0001", "team");
    let r = release_with_decisions(&fx.graph, "d-coord", &decisions);
    assert_eq!(r["outcome"], "refused", "{r}");
    assert!(r["detail"].as_str().unwrap().contains("not superuser lane"));

    // A store that cannot be read never answers "no rulings exist". The
    // seeded fixture graph anchors a real decisions db at the anchor
    // walk's own path, so clobber THAT file (not the naive sibling) after
    // the row read: the db leg errors and, with no JSONL beside it, the
    // store read refuses.
    let rows = crate::graph_store::read_rows(&fx.graph).unwrap();
    std::fs::write(crate::backlog::database_path(&fx.graph), b"not a database").unwrap();
    let out = release_hold(
        &rows[0],
        "t-0001",
        &release_payload(fx.graph.display().to_string(), "d-anything"),
        &rows,
        &fx.graph,
        &fx._dir.path().join("absent.jsonl"),
    );
    let r: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(r["outcome"], "refused", "{r}");
    assert_eq!(r["exit_code"], 5, "{r}");

    // A hold only the node row carries, behind a plan with no block,
    // releases through the node arm, never the plan-edit arm.
    let hold = json!({
        "reason": "condition R",
        "release_when": "when W",
        "review_on": "2026-12-01",
        "set_by": "team",
    });
    let fx = fixture(json!({"dispatch_hold": hold}));
    let r = release_with_decisions(&fx.graph, "d-any", &decisions);
    assert_eq!(r.pointer("/outcome"), Some(&json!("released")), "{r}");
    assert_eq!(r.pointer("/plan"), Some(&Value::Null), "{r}");
    assert_eq!(hold_entry(&fx).pointer("/dispatch_hold"), None);
    assert_eq!(std::fs::read_to_string(&fx.plan).unwrap(), PLAN_BODY);

    // An unreadable plan keeps the error: its INVALID hold read parks
    // the node either way, so a "released" receipt would lie.
    let broken = fixture(json!({"dispatch_hold": hold}));
    std::fs::write(&broken.plan, "---\nclaims: t-0001\nno closing fence\n").unwrap();
    let r = release_with_decisions(&broken.graph, "d-any", &decisions);
    assert_eq!(r.pointer("/outcome"), Some(&json!("error")), "{r}");
    assert_eq!(r.pointer("/exit_code"), Some(&json!(3)), "{r}");
}

/// The merge gate reads the hold, so a phone that may only answer cannot
/// lift one. The same ruling from the board does.
#[test]
fn a_paired_device_ruling_lifts_no_hold() {
    let fx = fixture(json!({}));
    let decisions = fx._dir.path().join("decisions.jsonl");
    let mut set = set_payload(fx.graph.display().to_string());
    set["set_by"] = json!("user");
    run("hold-set", &set);

    seed_attested(&decisions, "d-phone", "t-0001", "operator", "device:phone");
    let r = release_with_decisions(&fx.graph, "d-phone", &decisions);
    assert_eq!(r.pointer("/outcome"), Some(&json!("refused")), "{r}");
    assert!(r.to_string().contains("answer on the board"), "{r}");
    assert!(matches!(dispatch_hold(&hold_entry(&fx)), HoldState::Held));

    seed_decision(&decisions, "d-board", "t-0001", "operator");
    let r = release_with_decisions(&fx.graph, "d-board", &decisions);
    assert_eq!(r.pointer("/outcome"), Some(&json!("released")), "{r}");
}

// --- the per-child exemption ---

#[test]
fn an_exemption_frees_the_named_child_and_only_that_child() {
    let dir = tempfile::tempdir().unwrap();
    let plan = dir.path().join("plan.md");
    std::fs::write(&plan, PLAN_BODY).unwrap();
    let parent = json!({
        "id": "t-parent",
        "slug": "parent",
        "plan_path": plan.display().to_string(),
        "cwd": dir.path().display().to_string(),
    });
    let child = json!({
        "id": "t-child",
        "slug": "child",
        "contained_in": "t-parent",
        "cwd": dir.path().display().to_string(),
    });
    let graph = dir.path().join("graph.json");
    crate::graph_store::seed_rows(&graph, &[parent, child]).unwrap();

    let payload = json!({
        "op": "hold-set",
        "node": "t-parent",
        "reason": "condition R",
        "release_when": "when W",
        "set_by": "team",
        "exempt": ["t-child"],
        "graph": graph.display().to_string(),
    });
    let out = run("hold-set", &payload);
    let set: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(set["outcome"], "held", "{out}");
    assert_eq!(set["hold"]["exempt"], json!(["t-child"]), "{out}");

    // The named child reads unheld: its ancestry hold skips it.
    let out = run(
        "hold-verdict",
        &json!({
            "op": "hold-verdict", "node": "t-child",
            "graph": graph.display().to_string(),
        }),
    );
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["outcome"],
        "absent",
        "{out}"
    );

    // The parent still reads held, and the receipt carries the list.
    let out = run(
        "hold-verdict",
        &json!({
            "op": "hold-verdict", "node": "t-parent",
            "graph": graph.display().to_string(),
        }),
    );
    let receipt: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(receipt["outcome"], "held", "{out}");
    assert_eq!(receipt["owner"], "t-parent", "{out}");
    assert_eq!(receipt["exempt"], "t-child", "{out}");

    // A non-list exempt refuses the set and writes nothing.
    let fx = fixture(json!({}));
    let mut payload = set_payload(fx.graph.display().to_string());
    payload["exempt"] = json!("t-af4e");
    let out = run("hold-set", &payload);
    let r: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(r["exit_code"], 2, "{out}");
    assert!(out.contains("exempt must be a list of node ids"), "{out}");
    assert_eq!(std::fs::read_to_string(&fx.plan).unwrap(), PLAN_BODY);

    // A self-id refuses: a hold cannot exempt its own node.
    let fx = fixture(json!({}));
    let mut payload = set_payload(fx.graph.display().to_string());
    payload["exempt"] = json!(["t-0001"]);
    let out = run("hold-set", &payload);
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["exit_code"],
        2,
        "{out}"
    );
    assert_eq!(std::fs::read_to_string(&fx.plan).unwrap(), PLAN_BODY);
}

#[test]
fn release_with_both_homes_set_lifts_the_plan_block_and_the_node_field() {
    let fx = fixture(json!({}));
    let set: Value = serde_json::from_str(&run(
        "hold-set",
        &set_payload(fx.graph.display().to_string()),
    ))
    .unwrap();
    assert_eq!(set.pointer("/outcome"), Some(&json!("held")), "{set}");
    let node_hold = json!({
        "reason": "condition R",
        "release_when": "when W",
        "review_on": "2026-12-01",
        "set_by": "team",
    });
    mutate_node_hold(&fx.graph, "t-0001", Some(node_hold)).unwrap();

    let decisions = fx._dir.path().join("decisions.jsonl");
    let r = release_with_decisions(&fx.graph, "d-any", &decisions);
    assert_eq!(r.pointer("/outcome"), Some(&json!("released")), "{r}");
    assert_eq!(r.pointer("/hold/still_held_by"), Some(&Value::Null), "{r}");
    let entry = hold_entry(&fx);
    assert_eq!(entry.pointer("/dispatch_hold"), None);
    assert!(matches!(dispatch_hold(&entry), HoldState::Absent));
}

#[test]
fn hold_set_reports_merge_visibility() {
    let fx = fixture(json!({"pr_number": 9, "pr_url": "https://github.com/o/r/pull/9"}));
    let out = run("hold-set", &set_payload(fx.graph.display().to_string()));
    let receipt: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(receipt["outcome"], "held", "{out}");
    assert_eq!(
        receipt.pointer("/merge_visible"),
        Some(&json!(true)),
        "{out}"
    );
    assert_eq!(receipt.pointer("/warning"), None, "{out}");

    let again = run("hold-set", &set_payload(fx.graph.display().to_string()));
    let refusal: Value = serde_json::from_str(&again).unwrap();
    assert_eq!(
        refusal.pointer("/already_held"),
        Some(&json!(true)),
        "{again}"
    );
    assert_eq!(
        refusal.pointer("/merge_visible"),
        Some(&json!(true)),
        "{again}"
    );

    let blocker = fx.plan.with_file_name("not-a-dir");
    std::fs::write(&blocker, "").unwrap();
    let gone = blocker.join("graph.json");
    let failed = with_merge_visibility_on_receipt(out.clone(), "t-0001", &gone);
    let failed: Value = serde_json::from_str(&failed).unwrap();
    assert_eq!(
        failed.pointer("/merge_visible"),
        Some(&Value::Null),
        "{failed}"
    );
    assert!(failed.pointer("/warning").is_some(), "{failed}");

    let no_cwd = json!({"id": "t-0002", "pr_number": 9, "pr_url": "https://github.com/o/r/pull/9"});
    let (visible, warning) = merge_visibility(&no_cwd, &[]).unwrap();
    assert_eq!(visible, None);
    assert!(warning.unwrap().contains("cwd"));

    let hold =
        json!({"reason": "r", "release_when": "w", "set_by": "s", "review_on": "2026-10-06"});
    let rows = [
        json!({"id": "t-0000", "project": "fno", "cwd": "/repo"}),
        json!({"id": "t-0009", "project": "books", "cwd": "/repo", "pr_number": 9, "dispatch_hold": hold}),
    ];
    let (visible, warning) = merge_visibility(&rows[1], &rows).unwrap();
    assert_eq!(visible, None);
    assert!(warning.unwrap().contains("set pr_url"));
}
