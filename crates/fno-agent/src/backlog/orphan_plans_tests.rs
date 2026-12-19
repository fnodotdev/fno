use super::*;

fn node(id: &str, extra: Value) -> Value {
    let mut base = serde_json::json!({
        "id": id, "slug": format!("slug-{id}"), "title": id,
        "status": "idea", "priority": "p2", "type": "feature",
        "created_at": "2026-09-01T00:00:00+00:00",
    });
    if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
        for (k, v) in extra {
            base.insert(k.clone(), v.clone());
        }
    }
    base
}

fn plan_file(dir: &Path, name: &str, claims: &str, status: &str, created: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(
        &path,
        format!("---\nclaims: {claims}\ncreated: {created}\nstatus: {status}\n---\n\n# plan\n"),
    )
    .unwrap();
    path
}

struct Fixture {
    _dir: tempfile::TempDir,
    /// Every fixture resolves claims against its own root, never $HOME:
    /// a shared root would make the planning guard read a live store.
    claims: tempfile::TempDir,
    graph: PathBuf,
    plans: PathBuf,
}

fn fixture(nodes: &[Value]) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    crate::graph_store::seed_rows(&graph, nodes).unwrap();
    let plans = dir.path().join("plans");
    std::fs::create_dir(&plans).unwrap();
    let claims = tempfile::tempdir().unwrap();
    Fixture {
        _dir: dir,
        claims,
        graph,
        plans,
    }
}

fn age_file(path: &Path, secs: u64) {
    let aged = std::time::SystemTime::now() - Duration::from_secs(secs);
    std::fs::File::options()
        .append(true)
        .open(path)
        .unwrap()
        .set_modified(aged)
        .unwrap();
}

#[test]
fn adoptable_binds_on_apply_and_reads_back_ready() {
    // One day between a plan's `created` and its node's `created_at` is
    // UTC skew and still binds. Two or more is a reused node id.
    let minted = "2026-09-02T03:11:00+00:00";
    let fx = fixture(&[
        node("x-aaaa", json!({})),
        node("x-same", json!({ "created_at": minted })),
        node("x-reuse", json!({ "created_at": minted })),
    ]);
    let plan = plan_file(&fx.plans, "p1.md", "x-aaaa", "ready", "2026-09-02");
    let evening = plan_file(&fx.plans, "evening.md", "x-same", "ready", "2026-09-01");
    let reused = plan_file(&fx.plans, "reused.md", "x-reuse", "ready", "2026-08-30");
    for file in [&plan, &evening, &reused] {
        age_file(file, 3600);
    }
    let cfg = Config {
        plans_dir: fx.plans.clone(),
        graph: fx.graph.clone(),
        graph_overridden: true,
        apply: true,
        as_json: false,
        claims_root: Some(fx.claims.path().to_path_buf()),
    };
    assert_eq!(run(&cfg), 0);
    let rows = graph_store::read_rows(&fx.graph).unwrap();
    let bound = rows
        .iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some("x-aaaa"))
        .unwrap();
    assert_eq!(bound.get("status").and_then(Value::as_str), Some("ready"));
    let plan_path = |id: &str| {
        rows.iter()
            .find(|r| r["id"].as_str() == Some(id))
            .and_then(|r| r["plan_path"].as_str())
            .map(str::to_string)
    };
    assert_eq!(
        plan_path("x-aaaa"),
        Some(plan.to_string_lossy().to_string())
    );
    assert_eq!(
        plan_path("x-same"),
        Some(evening.to_string_lossy().to_string())
    );
    assert!(
        plan_path("x-reuse").is_none(),
        "a plan two days before its node never binds"
    );
}

#[test]
fn two_files_one_node_is_ambiguous_and_binds_none() {
    let fx = fixture(&[node("x-amb", json!({}))]);
    let a = plan_file(&fx.plans, "a.md", "x-amb", "ready", "2026-09-02");
    let b = plan_file(&fx.plans, "b.md", "x-amb", "ready", "2026-09-02");
    age_file(&a, 3600);
    age_file(&b, 3600);
    let cfg = Config {
        plans_dir: fx.plans.clone(),
        graph: fx.graph.clone(),
        graph_overridden: true,
        apply: true,
        as_json: false,
        claims_root: Some(fx.claims.path().to_path_buf()),
    };
    assert_eq!(run(&cfg), 0);
    let rows = graph_store::read_rows(&fx.graph).unwrap();
    assert!(
        rows[0]
            .get("plan_path")
            .map(|v| v.is_null())
            .unwrap_or(true),
        "an ambiguous claim never binds"
    );
}

#[test]
fn apply_with_graph_refuses_by_name() {
    let args: Vec<String> = ["--plans-dir", "/tmp/x", "--graph", "/tmp/g.json", "--apply"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(run_orphan_plans(&args), 2);
}
