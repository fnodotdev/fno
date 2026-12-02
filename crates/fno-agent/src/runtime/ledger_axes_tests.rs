use super::*;
use tempfile::TempDir;

const REGISTRY_WITH_U1: &str = r#"{"schema_version":20,"agents":[{"name":"w","harness":"claude","harness_session_id":"u1","cwd":"/tmp/x","created_at":"2026-09-01T00:00:00Z","status":"live","provider":"anthropic","model":"glm-5.3-flash","effort":"high"}]}"#;
const RECEIPT_FOR_U1: &str = r#"{"row_name":"w","short_id":"w-id","harness":"claude","harness_session_id":"u1","cwd":"/tmp/x","created_at":"2026-09-01T00:00:00Z","reaped_at":"2026-09-02T00:00:00Z","removed_by":"gc-sweep","removal_trigger":"unattended","resume":"claude --resume u1","model_provenance":{"model":"glm-5.3-flash","provider":"zai","effort":"flash"}}"#;

struct World {
    dir: TempDir,
}

impl World {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        World { dir }
    }
    fn ledger_path(&self) -> std::path::PathBuf {
        self.dir.path().join("ledger.json")
    }
    fn registry_path(&self) -> std::path::PathBuf {
        self.dir.path().join("agents").join("registry.json")
    }
    fn write_registry(&self, body: &str) {
        std::fs::create_dir_all(self.registry_path().parent().unwrap()).unwrap();
        crate::registry_store::seed_raw(&self.registry_path(), body);
    }
    fn write_receipt(&self) {
        // Production layout: the receipts live beside the registry, under
        // the agents home (`<registry parent>/reap-receipts/`), and the
        // reader derives the dir from the registry path.
        let dir = self.registry_path().parent().unwrap().join("reap-receipts");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("claude-u1.json"), RECEIPT_FOR_U1).unwrap();
    }
    fn write_ledger(&self, entries: Value) {
        std::fs::write(
            self.ledger_path(),
            serde_json::to_string_pretty(&json!({"entries": entries})).unwrap() + "\n",
        )
        .unwrap();
    }
    fn read_entries(&self) -> Vec<Value> {
        serde_json::from_str::<Value>(&std::fs::read_to_string(self.ledger_path()).unwrap())
            .unwrap()["entries"]
            .as_array()
            .unwrap()
            .clone()
    }
    fn graph_u1(&self, phase: &str, harness: &str, model: Option<&str>) -> Value {
        let mut s = json!({"phase": phase, "harness": harness, "session_id": "u1",
                "started_at": "2026-09-01T10:00:00Z", "ended_at": "2026-09-01T11:00:00Z"});
        if let Some(m) = model {
            s["observed_model"] = json!({"kind": "observed", "model": m, "samples": 3});
        }
        json!({"id": "x-1", "sessions": [s]})
    }
    fn run(&self, graph: &[Value], params: Value) -> Value {
        let mut p = json!({
            "ledger_path": self.ledger_path().display().to_string(),
            "registry_path": self.registry_path().display().to_string(),
        });
        let obj = p.as_object_mut().unwrap();
        for (k, v) in params.as_object().unwrap() {
            obj.insert(k.clone(), v.clone());
        }
        ledger_backstop_core(graph, &p).expect("core run")
    }
}

#[test]
fn upsert_created_row_carries_the_axes_the_fill_resolves() {
    let w = World::new();
    w.write_registry(REGISTRY_WITH_U1);
    w.write_ledger(json!([]));
    let graph = [w.graph_u1("ship", "claude", Some("ignored-graph-model"))];
    let reply = w.run(
        &graph,
        json!({"node_id": "x-1", "pr_number": 101, "pr_url": "http://pr/101",
                "project": "fno", "merged_at": "2026-07-18T00:00:00Z",
                "plan_path": "plans/x-1.md", "node_sessions": ["u1"]}),
    );
    assert_eq!(reply["outcome"], "created", "{reply}");
    let rows = w.read_entries();
    assert_eq!(rows.len(), 1);
    let r = &rows[0];
    // The created row opens with the Python writer's dict order; the
    // fill appends the four axes after it in the same write.
    let keys: Vec<&str> = r.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        &keys[..12],
        [
            "type",
            "status",
            "graph_node_id",
            "pr_number",
            "pr_url",
            "project",
            "plan_path",
            "completed",
            "backstop",
            "termination_reason",
            "session_id",
            "sessions"
        ]
    );
    assert_eq!(&keys[12..], ["harness", "provider", "model", "effort"]);
    assert_eq!(r["completed"], "2026-07-18T00:00:00+00:00");
    assert_eq!(r["backstop"], true);
    assert_eq!(r["sessions"], json!(["u1"]));
    // The fill resolved the axes from the registry row (u1): the graph
    // answer loses the model race, and the graph never answers provider.
    assert_eq!(r["harness"], "claude");
    assert_eq!(r["provider"], "anthropic");
    assert_eq!(r["model"], "glm-5.3-flash");
    assert_eq!(r["effort"], "high");
    assert!(r.get("provider_id").is_none());
    assert_eq!(reply["fill"]["changed"], 1, "{reply}");
}

#[test]
fn upsert_stamps_a_null_pr_row_and_never_a_failed_attempt() {
    let w = World::new();
    w.write_ledger(json!([
        {"type": "execution", "status": "done", "graph_node_id": "x-2",
         "pr_number": null, "cost_usd": 1.23, "phases_completed": ["do", "ship"],
         "completed": "2026-07-18T01:00:00Z", "fno_id": "sess-b"},
        {"type": "execution", "graph_node_id": "x-3", "pr_number": null,
         "termination_reason": "Budget", "cost_usd": 5.0}
    ]));
    let reply = w.run(
        &[],
        json!({"node_id": "x-2", "pr_number": 202, "pr_url": "http://pr/202",
                "project": "fno", "merged_at": "2026-07-18T09:00:00Z"}),
    );
    assert_eq!(reply["outcome"], "stamped", "{reply}");
    let rows = w.read_entries();
    assert_eq!(rows.len(), 2, "stamped in place, no new row");
    assert_eq!(rows[0]["pr_number"], 202);
    assert_eq!(rows[0]["cost_usd"], 1.23, "full-fidelity fields preserved");
    assert_eq!(
        rows[0]["completed"], "2026-07-18T01:00:00Z",
        "stamp never clobbers"
    );

    let reply = w.run(
        &[],
        json!({"node_id": "x-3", "pr_number": 707, "pr_url": "http://pr/707",
                "project": "fno", "merged_at": "2026-07-18T00:00:00Z"}),
    );
    assert_eq!(reply["outcome"], "created", "{reply}");
    let rows = w.read_entries();
    assert_eq!(
        rows.len(),
        3,
        "failed attempt preserved, delivery backstop added"
    );
    assert_eq!(rows[1]["pr_number"], Value::Null, "NOT stamped");
    assert_eq!(rows[2]["pr_number"], 707);
}

#[test]
fn fill_sources_run_registry_then_receipt_then_graph() {
    let w = World::new();
    // Registry answers harness + provider only.
    w.write_registry(
            r#"{"schema_version":20,"agents":[{"name":"w","harness":"claude","harness_session_id":"u1","cwd":"/tmp/x","created_at":"2026-09-01T00:00:00Z","status":"live","provider":"anthropic"}]}"#,
        );
    // The receipt answers model + effort.
    w.write_receipt();
    w.write_ledger(json!([
        {"type": "execution", "completed": "2026-09-01T12:00:00Z",
         "sessions": ["u1"]}
    ]));
    // The graph row would answer harness codex and model a-graph-model;
    // both lose to their earlier sources.
    let graph = [w.graph_u1("ship", "codex", Some("a-graph-model"))];
    let reply = w.run(&graph, json!({}));
    let fill = &reply["fill"];
    assert_eq!(fill["scanned"], 1, "{reply}");
    assert_eq!(fill["harness"], 1);
    assert_eq!(fill["provider"], 1);
    assert_eq!(fill["model"], 1);
    assert_eq!(fill["effort"], 1);
    assert_eq!(fill["unresolved"], 0);
    let r = &w.read_entries()[0];
    assert_eq!(r["harness"], "claude");
    assert_eq!(r["provider"], "anthropic");
    assert_eq!(r["model"], "glm-5.3-flash");
    assert_eq!(r["effort"], "flash");
    assert!(r.get("provider_id").is_none(), "never write provider_id");
}

#[test]
fn utc_iso_and_session_list_shapes_match_the_python_writer() {
    let w = World::new();
    w.write_ledger(json!([]));
    w.run(
        &[],
        json!({"node_id": "x-9", "pr_number": 1, "project": "p",
                "merged_at": "junk-stamp", "node_sessions": ["u2", "u2", "", "u3"]}),
    );
    let r = &w.read_entries()[0];
    assert_eq!(r["completed"], "junk-stamp", "junk in, junk out");
    assert_eq!(
        r["sessions"],
        json!(["u2", "u3"]),
        "distinct, ordered, no blanks"
    );

    w.run(
        &[],
        json!({"node_id": "x-10", "pr_number": 2, "project": "p",
                "merged_at": "2026-07-18"}),
    );
    let r = &w.read_entries()[1];
    assert_eq!(
        r["completed"], "2026-07-18T00:00:00+00:00",
        "a date reads as UTC midnight"
    );

    w.run(
        &[],
        json!({"node_id": "x-11", "pr_number": 3, "project": "p"}),
    );
    let r = &w.read_entries()[2];
    assert_eq!(r["sessions"], json!(["unresolved:no-harness-session"]));
    assert_eq!(r["completed"], Value::Null);

    // A MISSING ledger shapes: the reason embeds the path, so the corpus
    // masks the case dir; here the full path is asserted directly.
    let (out, reason) = pr_sessions(Some(&w.dir.path().join("absent.json")), 7, Some("o/r"));
    assert_eq!(out, Vec::<String>::new());
    assert_eq!(
        reason,
        Some(format!(
            "no ledger at {}",
            w.dir.path().join("absent.json").display()
        ))
    );

    // A bare list ledger parses (entries = the list itself).
    std::fs::write(
        w.dir.path().join("bare.json"),
        json!([{"pr_url": "https://github.com/o/r/pull/9", "sessions": ["z1"]}]).to_string(),
    )
    .unwrap();
    let (out, reason) = pr_sessions(Some(&w.dir.path().join("bare.json")), 9, Some("o/r"));
    assert_eq!(out, vec!["z1"]);
    assert_eq!(reason, None);

    // A dict without an entries list is malformed.
    std::fs::write(w.dir.path().join("bad.json"), "{}").unwrap();
    let (out, reason) = pr_sessions(Some(&w.dir.path().join("bad.json")), 9, Some("o/r"));
    assert_eq!(out, Vec::<String>::new());
    assert_eq!(
        reason,
        Some("ledger malformed: no entries list".to_string())
    );
    assert!(reason_is_infra_failure(reason.as_deref()));

    // A corrupt ledger reads as unreadable, classified infra.
    std::fs::write(w.dir.path().join("junk.json"), "not json").unwrap();
    let (out, reason) = pr_sessions(Some(&w.dir.path().join("junk.json")), 9, Some("o/r"));
    assert_eq!(out, Vec::<String>::new());
    assert!(reason
        .as_deref()
        .is_some_and(|r| r.starts_with("ledger unreadable: ")));
    assert!(reason_is_infra_failure(reason.as_deref()));
}
