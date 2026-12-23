use super::*;
use serde_json::json;
use std::path::PathBuf;

/// Two epics under one mission, a blocker with dependents under both, a
/// superseded row that still holds a dependent, a related peer with a child of
/// its own, and one row no case touches.
pub(crate) struct World {
    dir: tempfile::TempDir,
}

impl World {
    pub(crate) fn new() -> Self {
        let world = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        for status in ["idea", "design", "ready"] {
            for owner in ["bound", "free", "far"] {
                world.write_plan(owner, status, status);
            }
        }
        world
    }

    pub(crate) fn plan(&self, owner: &str, status: &str) -> String {
        let name = format!("{owner}-{status}.md");
        self.dir.path().join(name).display().to_string()
    }

    fn write_plan(&self, owner: &str, name: &str, status: &str) {
        let body = format!("---\nstatus: {status}\n---\n\n# plan\n");
        std::fs::write(self.plan(owner, name), body).unwrap();
    }

    fn rows(&self) -> Vec<Value> {
        let row = |id: &str, parent: Option<&str>, extra: Value| {
            let mut row = json!({
                "id": id, "slug": format!("slug-{id}"), "title": id, "type": "feature",
                "status": "idea", "priority": "p2", "domain": "code", "project": "fno",
                "audience": "internal", "why": "w", "done_means": "d", "parent": parent,
                "created_at": "2026-01-01T00:00:00+00:00",
            });
            let extra = extra.as_object().unwrap().clone();
            row.as_object_mut().unwrap().extend(extra);
            row
        };
        vec![
            row("x-0001", None, json!({"type": "epic"})),
            row("x-0002", Some("x-0001"), json!({"type": "epic"})),
            row("x-0003", None, json!({"type": "epic"})),
            row(
                "x-000a",
                Some("x-0002"),
                json!({"plan_path": self.plan("bound", "ready")}),
            ),
            row("x-000b", Some("x-0002"), json!({"blocked_by": ["x-000a"]})),
            row("x-000c", Some("x-0003"), json!({})),
            row("x-000d", Some("x-0003"), json!({"blocked_by": ["x-000a"]})),
            row("x-000e", None, json!({"superseded_by": "x-000a"})),
            row("x-000f", None, json!({"blocked_by": ["x-000e"]})),
            row("x-0010", None, json!({"related": ["x-000b"]})),
            row("x-0011", Some("x-0010"), json!({})),
            row(
                "x-0012",
                None,
                json!({"plan_path": self.plan("far", "design")}),
            ),
        ]
    }

    /// A store seeded with the world, its derived fields already settled.
    pub(crate) fn graph(&self, name: &str) -> PathBuf {
        let home = self.dir.path().join(name);
        std::fs::create_dir_all(&home).unwrap();
        let graph = home.join("graph.json");
        graph_store::seed_rows(&graph, &self.rows()).unwrap();
        for _ in 0..2 {
            let (base_version, snapshot) = graph_store::read_snapshot(&graph).unwrap();
            let input = MutateInput {
                plan_rungs: Some(graph_store::plan_rungs(&snapshot.rows, None, None)),
                entries: snapshot.rows,
                canonical_path: None,
                base_version,
            };
            graph_store::locked_mutate(&graph, input, Duration::from_secs(5)).unwrap();
        }
        graph
    }
}

/// Every stored row, without the two fields that hold the write's own clock.
pub(crate) fn stored(graph: &Path) -> Vec<Value> {
    let mut rows = crate::backlog::read_entries_stored(graph).unwrap();
    for row in &mut rows {
        let object = row.as_object_mut().unwrap();
        object.remove("touched_at");
        object.remove("parented_at");
    }
    rows
}

fn status_of(graph: &Path, id: &str) -> String {
    let row = graph_store::read_one(graph, id).unwrap().unwrap();
    let status = RowFacts::of(&row).unwrap().status().as_str();
    status.unwrap().to_string()
}

fn title_of(graph: &Path, id: &str) -> String {
    let row = graph_store::read_one(graph, id).unwrap().unwrap();
    let title = RowFacts::of(&row).unwrap().title().as_str();
    title.unwrap().to_string()
}

fn retitle(rows: &mut [Value], id: &str, title: &str) {
    let row = rows
        .iter_mut()
        .find(|row| RowFacts::id_of(row) == Some(id))
        .unwrap();
    let object = row.as_object_mut().unwrap();
    object.insert("title".into(), title.into());
}

/// Plan a title change over the scoped rows and hold it unpublished.
fn held_write(graph: &Path, node: &str) -> (MutateInput, MutateSnapshot) {
    let ask = ScopeAsk {
        node,
        ..Default::default()
    };
    let (base_version, snapshot) = read_scoped(graph, &ask).unwrap().unwrap();
    let mut entries = snapshot.rows.clone();
    retitle(&mut entries, node, "renamed");
    let derive = snapshot.scope.as_ref().map(|scope| &scope.derive);
    let input = MutateInput {
        plan_rungs: Some(graph_store::plan_rungs(&entries, derive, Some(node))),
        entries,
        canonical_path: None,
        base_version,
    };
    (input, snapshot)
}

#[test]
fn a_scoped_write_refuses_when_any_row_it_read_moved_and_ignores_the_rest() {
    let world = World::new();
    let edit = |graph: &Path, apply: &dyn Fn(&mut Vec<Value>)| {
        graph_store::mutate_rows(graph, Duration::from_secs(5), None, None, |rows| {
            apply(rows);
            Ok(true)
        })
        .unwrap();
    };
    let publish = |graph: &Path, (input, snapshot): (MutateInput, MutateSnapshot)| {
        graph_store::locked_mutate_snapshot(graph, input, snapshot, Duration::from_secs(5))
    };

    let graph = world.graph("sibling");
    let write = held_write(&graph, "x-000b");
    edit(&graph, &|rows| retitle(rows, "x-000a", "moved"));
    assert!(matches!(publish(&graph, write), Err(StoreError::Conflict)));

    let graph = world.graph("new-child");
    let write = held_write(&graph, "x-000b");
    edit(&graph, &|rows| {
        rows.push(json!({"id": "x-0099", "title": "new", "parent": "x-0002"}));
    });
    assert!(matches!(publish(&graph, write), Err(StoreError::Conflict)));

    let graph = world.graph("unrelated");
    let write = held_write(&graph, "x-000b");
    edit(&graph, &|rows| retitle(rows, "x-0012", "moved"));
    publish(&graph, write).expect("a row this write never read does not refuse it");
    assert_eq!(title_of(&graph, "x-000b"), "renamed");
    assert_eq!(title_of(&graph, "x-0012"), "moved");
}

#[test]
fn a_scoped_write_leaves_an_unrelated_plan_to_the_refresh() {
    let world = World::new();
    let graph = world.graph("drift");
    assert_eq!(status_of(&graph, "x-0012"), "design");
    world.write_plan("far", "design", "ready");
    let (input, snapshot) = held_write(&graph, "x-000b");
    graph_store::locked_mutate_snapshot(&graph, input, snapshot, Duration::from_secs(5)).unwrap();
    assert_eq!(
        status_of(&graph, "x-0012"),
        "design",
        "its plan was not read"
    );

    refresh_plans(&graph, &[world.plan("far", "design")]);
    assert_eq!(status_of(&graph, "x-0012"), "ready");
    assert!(
        !refresh_status(&graph, "x-0012").unwrap(),
        "nothing left to store"
    );
}
