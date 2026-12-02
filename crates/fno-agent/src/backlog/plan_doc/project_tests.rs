use super::codec::Fields;
use super::*;

const PLAN: &str = "---\nnode: x-child\nstatus: ready\npriority: p2\nsize: M\ntype: feature\nkill_criteria:\n  - name: iteration_ceiling\n    predicate: iteration > 15\n    reason: too many\n---\n\n# child plan\n";

const EPIC_PLAN: &str = "---\nnode: x-epic\nstatus: ready\ntype: epic\n---\n\n# epic plan\n";

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fno-plan-doc-project-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_plan(dir: &PathBuf, name: &str, text: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p
}

fn fields_of(path: &PathBuf) -> Fields {
    codec::read_plan_file(path).unwrap().1
}

fn s<'a>(f: &'a Fields, key: &str) -> &'a str {
    match f.get(key) {
        Some(Fv::Scalar(s)) => s,
        other => panic!("expected scalar {key}, got {other:?}"),
    }
}

fn list<'a>(f: &'a Fields, key: &str) -> &'a [String] {
    match f.get(key) {
        Some(Fv::List(items)) | Some(Fv::BlockList(items)) => items,
        other => panic!("expected list {key}, got {other:?}"),
    }
}

fn project(entries: Vec<Value>, ids: &[&str], root: &PathBuf) -> usize {
    let id_strings: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
    let (rewritten, warnings) = project_graph_nodes(
        &entries,
        &id_strings,
        Some(root.to_str().unwrap()),
        None,
        None,
        None,
    );
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    rewritten
}

fn child_doc(nid: &str) -> String {
    format!("---\nnode: {nid}\nstatus: ready\ntype: feature\n---\n\n# {nid}\n")
}

#[test]
fn slug_rows() {
    let dir = tmp_dir("slug");
    let plan = write_plan(&dir, "child.md", PLAN);
    let entries = vec![
        json!({"id": "x-epic", "slug": "the-epic", "plan_path": null}),
        json!({"id": "x-child", "slug": "the-child", "plan_path": plan.to_string_lossy(), "priority": "p0", "parent": "x-epic", "size": "M", "status": "ready"}),
    ];
    assert_eq!(project(entries, &["x-child"], &dir), 1);
    let f = fields_of(&plan);
    assert_eq!(s(&f, "priority"), "p0");
    assert_eq!(s(&f, "parent"), "x-epic");
    assert_eq!(s(&f, "parent_slug"), "the-epic");
    assert_eq!(s(&f, "size"), "M");

    let dir = tmp_dir("links");
    write_plan(
        &dir,
        "20260801-epic-parent.md",
        &EPIC_PLAN.replace("x-epic", "x-parent"),
    );
    let related_a = write_plan(&dir, "20260802-related-a.md", &child_doc("x-a"));
    let related_b = write_plan(&dir, "20260803-related-b.md", &child_doc("x-b"));
    let child = write_plan(
            &dir,
            "child.md",
            "---\nnode: x-child\nstatus: ready\ntype: feature\nrelated: [manual, note]\n---\n\n# child\n",
        );
    let entries = vec![
        json!({"id": "x-parent", "slug": "parent-slug", "plan_path": "20260801-epic-parent.md", "type": "epic", "status": "ready"}),
        json!({"id": "x-a", "slug": "related-a", "plan_path": related_a.to_string_lossy(), "type": "feature", "status": "ready"}),
        json!({"id": "x-b", "slug": "related-b", "plan_path": related_b.to_string_lossy(), "type": "feature", "status": "ready"}),
        json!({"id": "x-missing", "slug": "missing", "plan_path": null}),
        json!({"id": "x-child", "slug": "child", "plan_path": child.to_string_lossy(), "parent": "x-parent", "related": ["x-a", "x-missing", "x-b", "x-a"], "status": "ready", "priority": "p2", "type": "feature"}),
    ];

    assert!(project(entries, &["x-child"], &dir) > 0);
    let f = fields_of(&child);
    assert_eq!(s(&f, "parent"), "x-parent");
    assert_eq!(s(&f, "parent_slug"), "parent-slug");
    assert_eq!(s(&f, "parent_link"), "[[20260801-epic-parent|x-parent]]");
    assert_eq!(
        list(&f, "related_links"),
        &[
            "[[20260802-related-a|x-a]]".to_string(),
            "[[20260803-related-b|x-b]]".to_string(),
        ]
    );
    assert_eq!(
        list(&f, "related"),
        &["manual".to_string(), "note".to_string()]
    );

    let dir = tmp_dir("group-fragment-links");
    write_plan(&dir, "parent.md", &child_doc("x-parent"));
    let child = write_plan(&dir, "child.md", &child_doc("x-child"));
    let entries = vec![
        json!({"id": "x-parent", "slug": "parent", "plan_path": "parent.md#group-parent", "status": "ready", "type": "feature"}),
        json!({"id": "x-child", "slug": "child", "plan_path": "child.md#group-child", "parent": "x-parent", "status": "ready", "type": "feature"}),
    ];

    assert_eq!(project(entries, &["x-child"], &dir), 1);
    assert_eq!(s(&fields_of(&child), "parent_link"), "[[parent|x-parent]]");

    let dir = tmp_dir("dangling");
    let plan = write_plan(&dir, "child.md", PLAN);
    let entries = vec![
        json!({"id": "x-child", "slug": "the-child", "plan_path": plan.to_string_lossy(), "priority": "p1", "parent": "x-gone"}),
    ];
    assert_eq!(project(entries, &["x-child"], &dir), 1);
    let f = fields_of(&plan);
    assert_eq!(s(&f, "parent"), "x-gone");
    assert!(!f.contains_key("parent_slug"));

    let dir = tmp_dir("noplan");
    let entries = vec![json!({"id": "x-a", "slug": "a", "plan_path": null, "priority": "p0"})];
    assert_eq!(project(entries, &["x-a"], &dir), 0);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

    let dir = tmp_dir("rel");
    write_plan(&dir, "rel.md", PLAN);
    let entries = vec![json!({"id": "x-r", "slug": "r", "plan_path": "rel.md", "priority": "p0"})];
    assert_eq!(project(entries, &["x-r"], &dir), 1);
}

#[test]
fn rollup_rows() {
    let dir = tmp_dir("rollup");
    let epic_plan = write_plan(&dir, "epic.md", EPIC_PLAN);
    let entries = vec![
        json!({"id": "x-epic", "slug": "epic", "type": "epic", "plan_path": epic_plan.to_string_lossy(), "status": "ready"}),
        json!({"id": "c1", "parent": "x-epic", "status": "done"}),
        json!({"id": "c2", "parent": "x-epic", "status": "ready"}),
    ];
    assert_eq!(project(entries.clone(), &["x-epic"], &dir), 1);
    let f = fields_of(&epic_plan);
    assert_eq!(s(&f, "children_total"), "2");
    assert_eq!(s(&f, "children_done"), "1");
    assert_eq!(s(&f, "progress"), "1/2");
    assert_eq!(project(entries, &["x-epic"], &dir), 0);

    let dir = tmp_dir("repaint");
    let epic_plan = write_plan(&dir, "epic.md", EPIC_PLAN);
    let child_plan = write_plan(&dir, "child.md", PLAN);
    let entries = vec![
        json!({"id": "x-epic", "slug": "epic", "type": "epic", "plan_path": epic_plan.to_string_lossy(), "status": "ready"}),
        json!({"id": "x-child", "slug": "child", "parent": "x-epic", "plan_path": child_plan.to_string_lossy(), "status": "done"}),
    ];
    assert_eq!(project(entries, &["x-child"], &dir), 2);
    let f = fields_of(&epic_plan);
    assert_eq!(s(&f, "children_done"), "1");
    assert_eq!(s(&f, "progress"), "1/1");

    let dir = tmp_dir("leaf");
    let plan = write_plan(&dir, "child.md", PLAN);
    let entries = vec![
        json!({"id": "x-c", "slug": "c", "type": "feature", "plan_path": plan.to_string_lossy(), "priority": "p0", "status": "ready"}),
    ];
    assert_eq!(project(entries, &["x-c"], &dir), 1);
    let f = fields_of(&plan);
    assert_eq!(s(&f, "priority"), "p0");
    assert!(!f.contains_key("children_total"));
    assert!(!f.contains_key("progress"));

    let dir = tmp_dir("waves");
    let epic_doc = write_plan(&dir, "epic.md", EPIC_PLAN);
    let a = write_plan(&dir, "a.md", &child_doc("a"));
    let b = write_plan(&dir, "b.md", &child_doc("b"));
    let d = write_plan(&dir, "d.md", &child_doc("d"));
    let epic = |p: &PathBuf| json!({"id": "x-epic", "slug": "epic", "type": "epic", "plan_path": p.to_string_lossy(), "status": "ready"});
    let entries = vec![
        epic(&epic_doc),
        json!({"id": "x-a", "slug": "a", "type": "feature", "parent": "x-epic", "plan_path": a.to_string_lossy(), "blocked_by": []}),
        json!({"id": "x-b", "slug": "b", "type": "feature", "parent": "x-epic", "plan_path": b.to_string_lossy(), "blocked_by": ["x-a"]}),
        json!({"id": "x-d", "slug": "d", "type": "feature", "parent": "x-epic", "plan_path": d.to_string_lossy(), "blocked_by": ["x-b"]}),
    ];
    project(entries, &["x-b"], &dir);
    assert_eq!(s(&fields_of(&a), "wave"), "0");
    assert_eq!(s(&fields_of(&b), "wave"), "1");
    assert_eq!(s(&fields_of(&d), "wave"), "2");
    assert_eq!(s(&fields_of(&epic_doc), "waves_total"), "3");

    let dir = tmp_dir("restrat");
    let epic_doc = write_plan(&dir, "epic.md", EPIC_PLAN);
    let a = write_plan(&dir, "a.md", &child_doc("a"));
    let d = write_plan(&dir, "d.md", &child_doc("d"));
    let entries = vec![
        json!({"id": "x-epic", "slug": "epic", "type": "epic", "plan_path": epic_doc.to_string_lossy(), "status": "ready"}),
        json!({"id": "x-a", "slug": "a", "type": "feature", "parent": "x-epic", "plan_path": a.to_string_lossy(), "blocked_by": []}),
        json!({"id": "x-d", "slug": "d", "type": "feature", "parent": "x-epic", "plan_path": d.to_string_lossy(), "blocked_by": ["x-a"]}),
    ];
    project(entries.clone(), &["x-d"], &dir);
    assert_eq!(s(&fields_of(&d), "wave"), "1");
    let entries = vec![
        entries[0].clone(),
        entries[1].clone(),
        json!({"id": "x-d", "slug": "d", "type": "feature", "parent": "x-epic", "plan_path": d.to_string_lossy(), "blocked_by": []}),
    ];
    project(entries, &["x-d"], &dir);
    assert_eq!(s(&fields_of(&d), "wave"), "0");
    assert_eq!(s(&fields_of(&epic_doc), "waves_total"), "1");

    let dir = tmp_dir("orphan");
    let mut seeded = child_doc("c");
    seeded.push_str("wave: 2\n");
    let child_doc_path = write_plan(&dir, "child.md", &seeded);
    let epic_doc = write_plan(&dir, "epic.md", EPIC_PLAN);
    let entries = vec![
        json!({"id": "x-epic", "slug": "epic", "type": "epic", "plan_path": epic_doc.to_string_lossy(), "status": "ready"}),
        json!({"id": "x-c", "slug": "c", "type": "feature", "parent": "x-epic", "plan_path": child_doc_path.to_string_lossy(), "blocked_by": []}),
    ];
    project(entries.clone(), &["x-c"], &dir);
    assert_eq!(s(&fields_of(&child_doc_path), "wave"), "0");
    let entries = vec![
        entries[0].clone(),
        json!({"id": "x-c", "slug": "c", "type": "feature", "parent": Value::Null, "plan_path": child_doc_path.to_string_lossy(), "blocked_by": []}),
    ];
    project(entries, &["x-c"], &dir);
    assert!(!fields_of(&child_doc_path).contains_key("wave"));

    let dir = tmp_dir("demote");
    let epic_doc = write_plan(&dir, "epic.md", EPIC_PLAN);
    let entries = vec![
        json!({"id": "x-epic", "slug": "epic", "type": "epic", "plan_path": epic_doc.to_string_lossy(), "status": "ready"}),
        json!({"id": "x-c", "slug": "c", "type": "feature", "parent": "x-epic", "plan_path": null, "blocked_by": []}),
    ];
    project(entries.clone(), &["x-epic"], &dir);
    let f = fields_of(&epic_doc);
    assert_eq!(s(&f, "waves_total"), "1");
    assert_eq!(s(&f, "children_total"), "1");
    let entries = vec![
        json!({"id": "x-epic", "slug": "epic", "type": "feature", "plan_path": epic_doc.to_string_lossy(), "status": "ready"}),
        json!({"id": "x-c", "slug": "c", "type": "feature", "parent": "x-epic", "plan_path": null, "blocked_by": []}),
    ];
    project(entries, &["x-epic"], &dir);
    let f = fields_of(&epic_doc);
    assert!(!f.contains_key("waves_total"));
    assert!(!f.contains_key("children_total"));
    assert!(!f.contains_key("progress"));
}

#[test]
fn mirror_rows() {
    let dir = tmp_dir("scope");
    let me = write_plan(
        &dir,
        "me.md",
        &child_doc("me").replace("type: feature", "type: bug"),
    );
    let sib = write_plan(
        &dir,
        "sib.md",
        &child_doc("sib").replace("type: feature", "type: bug"),
    );
    let entries = vec![
        json!({"id": "x-epic", "slug": "epic", "type": "epic", "plan_path": null, "status": "ready"}),
        json!({"id": "x-me", "slug": "me", "type": "epic", "parent": "x-epic", "plan_path": me.to_string_lossy(), "blocked_by": [], "status": "ready"}),
        json!({"id": "x-sib", "slug": "sib", "type": "feature", "parent": "x-epic", "plan_path": sib.to_string_lossy(), "blocked_by": [], "status": "ready"}),
    ];
    let (rewritten, _w) = project_graph_nodes(
        &entries,
        &["x-me".to_string()],
        Some(dir.to_str().unwrap()),
        Some(("x-me".to_string(), vec!["type".to_string()])),
        None,
        None,
    );
    // The named node AND its sibling repaint (sibling fan-out mirrors the
    // parent_slug), but only the named node takes the `type` opt-in.
    assert_eq!(rewritten, 2);
    assert_eq!(s(&fields_of(&me), "type"), "epic");
    assert_eq!(s(&fields_of(&sib), "type"), "bug");

    let dir = tmp_dir("mirror");
    let plan = write_plan(&dir, "plan.md", PLAN);
    let node = json!({"priority": "p1", "type": "feature", "blocked_by": ["x-1", "x-2"], "project": "fno"});
    assert!(direct(&plan, node.clone()));
    let f = fields_of(&plan);
    assert_eq!(s(&f, "priority"), "p1");
    assert_eq!(list(&f, "blocked_by"), ["x-1", "x-2"]);
    assert!(!direct(&plan, node));

    let dir = tmp_dir("noneskip");
    let plan = write_plan(&dir, "plan.md", PLAN);
    let node = json!({"priority": null, "blocked_by": ["x-9"], "project": null});
    assert!(direct(&plan, node));
    let f = fields_of(&plan);
    assert_eq!(s(&f, "priority"), "p2"); // None never overwrites the doc value
    assert!(!f.contains_key("project"));
    assert_eq!(list(&f, "blocked_by"), ["x-9"]);

    let dir = tmp_dir("clearlist");
    let plan = write_plan(
        &dir,
        "plan.md",
        &PLAN.replace("size: M", "size: M\nblocked_by: [x-old]"),
    );
    assert!(direct(&plan, one("blocked_by", json!([]))));
    assert_eq!(list(&fields_of(&plan), "blocked_by"), [] as [&str; 0]);

    let dir = tmp_dir("band");
    let plan = write_plan(
        &dir,
        "plan.md",
        &PLAN.replace("size: M", "size: M\ndifficulty: high"),
    );
    assert!(!direct(&plan, one("difficulty", Value::Null)));
    assert_eq!(s(&fields_of(&plan), "difficulty"), "high");

    let dir = tmp_dir("cleardiff");
    let plan = write_plan(
        &dir,
        "plan.md",
        &PLAN.replace("size: M", "size: M\ndifficulty: high"),
    );
    assert!(direct_full(&plan, json!({}), &[], false, &["difficulty"]));
    assert!(!fields_of(&plan).contains_key("difficulty"));

    let dir = tmp_dir("repaint");
    let plan = write_plan(
        &dir,
        "plan.md",
        &PLAN.replace("size: M", "size: M\ndifficulty: medium"),
    );
    assert!(direct(
        &plan,
        json!({"difficulty": "low", "priority": "p1"})
    ));
    let f = fields_of(&plan);
    assert_eq!(s(&f, "difficulty"), "medium");
    assert_eq!(s(&f, "priority"), "p1");

    let dir = tmp_dir("band");
    let me = write_plan(
        &dir,
        "me.md",
        &child_doc("me").replace("type: feature", "type: feature\ndifficulty: medium"),
    );
    let sib = write_plan(&dir, "sib.md", &child_doc("sib"));
    let entries = vec![
        json!({"id": "x-epic", "slug": "epic", "type": "epic", "plan_path": null, "status": "ready"}),
        json!({"id": "x-me", "slug": "me", "type": "feature", "parent": "x-epic", "plan_path": me.to_string_lossy(), "difficulty": "low", "blocked_by": [], "status": "ready"}),
        json!({"id": "x-sib", "slug": "sib", "type": "feature", "parent": "x-epic", "plan_path": sib.to_string_lossy(), "difficulty": "low", "blocked_by": [], "status": "ready"}),
    ];
    project(entries, &["x-sib"], &dir);
    assert_eq!(s(&fields_of(&me), "difficulty"), "medium");

    let dir = tmp_dir("missing");
    assert!(!direct(
        &dir.join("does-not-exist.md"),
        one("priority", "p0")
    ));

    let dir = tmp_dir("diffopt");
    let me = write_plan(
        &dir,
        "me.md",
        &child_doc("me").replace("type: feature", "type: feature\ndifficulty: high"),
    );
    let sib = write_plan(
        &dir,
        "sib.md",
        &child_doc("sib").replace("type: feature", "type: feature\ndifficulty: high"),
    );
    let entries = vec![
        json!({"id": "x-epic", "slug": "epic", "type": "epic", "plan_path": null, "status": "ready"}),
        json!({"id": "x-me", "slug": "me", "type": "feature", "parent": "x-epic", "plan_path": me.to_string_lossy(), "difficulty": "low", "blocked_by": [], "status": "ready"}),
        json!({"id": "x-sib", "slug": "sib", "type": "feature", "parent": "x-epic", "plan_path": sib.to_string_lossy(), "difficulty": "low", "blocked_by": [], "status": "ready"}),
    ];
    let (rewritten, _w) = project_graph_nodes(
        &entries,
        &["x-me".to_string()],
        Some(dir.to_str().unwrap()),
        Some(("x-me".to_string(), vec!["difficulty".to_string()])),
        None,
        None,
    );
    // The sibling repaints (parent_slug mirror); only the named node takes
    // the difficulty opt-in.
    assert_eq!(rewritten, 2);
    assert_eq!(s(&fields_of(&me), "difficulty"), "low");
    assert_eq!(s(&fields_of(&sib), "difficulty"), "high");
}

// ---- project_node direct cases (from test_project_mirror.py) ----

fn one(key: &str, v: impl serde::Serialize) -> Value {
    let mut m = serde_json::Map::new();
    m.insert(
        key.to_string(),
        serde_json::to_value(v).expect("serializable"),
    );
    Value::Object(m)
}

fn direct(plan: &PathBuf, node: Value) -> bool {
    let opts = ProjectOpts {
        mirror_keys: &Default::default(),
        force_status_off_terminal: false,
        clear_keys: &Default::default(),
    };
    let mut warnings = Vec::new();
    project_node(&node, plan, &opts, &mut warnings)
}

fn direct_full(plan: &PathBuf, node: Value, mirror: &[&str], force: bool, clear: &[&str]) -> bool {
    let opts = ProjectOpts {
        mirror_keys: &mirror.iter().map(|s| s.to_string()).collect(),
        force_status_off_terminal: force,
        clear_keys: &clear.iter().map(|s| s.to_string()).collect(),
    };
    let mut warnings = Vec::new();
    project_node(&node, plan, &opts, &mut warnings)
}

#[test]
fn status_rows() {
    let dir = tmp_dir("unowned");
    let plan = write_plan(&dir, "plan.md", PLAN);
    direct(&plan, one("priority", "p3"));
    let f = fields_of(&plan);
    assert_eq!(s(&f, "status"), "ready");
    assert_eq!(s(&f, "node"), "x-child");
    assert!(
        f.contains_key("kill_criteria")
            || std::fs::read_to_string(&plan)
                .unwrap()
                .contains("kill_criteria")
    );
    assert!(std::fs::read_to_string(&plan)
        .unwrap()
        .contains("kill_criteria"));

    for doc_status in ["ready", "design"] {
        for graph_status in ["claimed", "in_progress"] {
            let dir = tmp_dir("claim");
            let plan = write_plan(
                &dir,
                "plan.md",
                &PLAN.replace("status: ready", &format!("status: {doc_status}")),
            );
            assert!(!direct(&plan, one("status", graph_status)));
            assert_eq!(s(&fields_of(&plan), "status"), doc_status);
        }
    }

    let dir = tmp_dir("force");
    let plan = write_plan(
        &dir,
        "plan.md",
        &PLAN.replace(
            "status: ready",
            "status: done\ndone_at: 2026-09-01T00:00:00Z",
        ),
    );
    assert!(direct_full(
        &plan,
        one("status", "in_progress"),
        &[],
        true,
        &[]
    ));
    assert_eq!(s(&fields_of(&plan), "status"), "design");

    let dir = tmp_dir("doneat");
    let plan = write_plan(
        &dir,
        "plan.md",
        &PLAN.replace("status: ready", "status: shipped"),
    );
    assert!(direct(&plan, one("status", "done")));
    let first = s(&fields_of(&plan), "done_at").to_string();
    assert!(!first.is_empty());
    assert!(!direct(&plan, one("status", "done")));
    assert_eq!(s(&fields_of(&plan), "done_at"), first);

    let dir = tmp_dir("backward");
    let plan = write_plan(
        &dir,
        "plan.md",
        &PLAN.replace("status: ready", "status: shipped"),
    );
    assert!(!direct(&plan, one("status", "claimed")));
    assert_eq!(s(&fields_of(&plan), "status"), "shipped");

    let dir = tmp_dir("gated");
    let plan = write_plan(&dir, "plan.md", PLAN);
    for gated in ["blocked", "deferred"] {
        assert!(!direct(&plan, one("status", gated)));
    }
    assert_eq!(s(&fields_of(&plan), "status"), "ready");
    let dir = tmp_dir("waveshold");
    let plan = write_plan(
            &dir,
            "plan.md",
            &PLAN.replace(
                "---\n\n# child plan\n",
                &format!(
                    "---\n\n# child plan\n\n## Execution Strategy\n\n```yaml\nexecution_mode: sequential\nwaves:\n  - wave: 1\n    tasks: ['1.1']\n  - wave: 2\n    tasks: ['2.1']\n  - wave: 3\n    tasks: ['3.1']\ntasks:\n  - id: '1.1'\n    surface: ['a.rs']\n    verify: 'true'\n  - id: '2.1'\n    surface: ['b.rs']\n    verify: 'true'\n  - id: '3.1'\n    surface: ['c.rs']\n    verify: 'true'\n```\n"
                ),
            ),
        );
    // One merged wave is not a done plan: the projection holds.
    assert!(!direct(&plan, one("status", "done")));
    assert_eq!(s(&fields_of(&plan), "status"), "ready");
    // Every wave shipped: the projection lands done with a done_at.
    // The urls sit in the body form, the `## Gate records` fence.
    let (target, fields, rest) = codec::read_plan_file(&plan).unwrap();
    let urls = vec!["u1".to_string(), "u2".to_string(), "u3".to_string()];
    let block = super::super::records::list_block("urls", &urls);
    let rest = super::super::records::set_blocks(&rest, &[("urls", block)]).unwrap();
    codec::write_plan_file(&target, &fields, &rest).unwrap();
    assert!(direct(&plan, one("status", "done")));
    let f = fields_of(&plan);
    assert_eq!(s(&f, "status"), "done");
    assert!(f.get("done_at").is_some());
}
