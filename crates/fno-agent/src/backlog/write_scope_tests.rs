use super::*;
use serde_json::json;
use std::path::PathBuf;

/// Two epics under one mission, a blocker with dependents under both, a
/// superseded row that still holds a dependent, a related peer with a child of
/// its own, one row no case touches, and two parents with a planned child: one
/// parent has no plan, the other has its own.
pub(crate) struct World {
    dir: tempfile::TempDir,
}

impl World {
    pub(crate) fn new() -> Self {
        let world = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        for status in ["idea", "design", "ready"] {
            for owner in ["bound", "free", "far", "deep", "mid", "low"] {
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
            row("x-0013", Some("x-0003"), json!({})),
            row(
                "x-0014",
                Some("x-0013"),
                json!({"plan_path": self.plan("deep", "design")}),
            ),
            row(
                "x-0015",
                Some("x-0003"),
                json!({"plan_path": self.plan("mid", "design")}),
            ),
            row(
                "x-0016",
                Some("x-0015"),
                json!({"plan_path": self.plan("low", "design")}),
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
            whole_write(&graph, |_| {});
        }
        graph
    }
}

/// Edit and publish over every row and every plan, as each write once did.
fn whole_write(graph: &Path, edit: impl Fn(&mut [Value])) {
    let (base_version, snapshot) = graph_store::read_snapshot(graph).unwrap();
    let mut entries = snapshot.rows;
    edit(&mut entries);
    let input = MutateInput {
        plan_rungs: Some(graph_store::plan_rungs(&entries, None, None)),
        entries,
        canonical_path: None,
        base_version,
    };
    graph_store::locked_mutate(graph, input, Duration::from_secs(5)).unwrap();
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

/// A parent's status comes from its children, and its row does not move with
/// them. So a write over the whole graph looks at the siblings itself.
#[test]
fn a_whole_write_refuses_when_a_siblings_status_moved() {
    let world = World::new();
    let publish_after = |name: &str, apply: &dyn Fn(&mut Vec<Value>)| {
        let graph = world.graph(name);
        let (base_version, snapshot) = graph_store::read_snapshot(&graph).unwrap();
        let mut entries = snapshot.rows.clone();
        retitle(&mut entries, "x-000b", "renamed");
        let input = MutateInput {
            plan_rungs: Some(graph_store::plan_rungs(&entries, None, None)),
            entries,
            canonical_path: None,
            base_version,
        };
        graph_store::mutate_rows(&graph, Duration::from_secs(5), None, None, |rows| {
            apply(rows);
            Ok(true)
        })
        .unwrap();
        graph_store::locked_mutate_snapshot(&graph, input, snapshot, Duration::from_secs(5))
    };
    let deferred = publish_after("status", &|rows| {
        let sibling = rows
            .iter_mut()
            .find(|row| RowFacts::id_of(row) == Some("x-000a"))
            .unwrap();
        let sibling = sibling.as_object_mut().unwrap();
        sibling.insert("deferred_at".into(), "2026-02-01T00:00:00+00:00".into());
    });
    assert!(matches!(deferred, Err(StoreError::Conflict)));
    let added = publish_after("child", &|rows| {
        rows.push(json!({"id": "x-0099", "title": "new", "parent": "x-0002"}));
    });
    assert!(matches!(added, Err(StoreError::Conflict)));
    publish_after("title", &|rows| retitle(rows, "x-000a", "moved"))
        .expect("a sibling's title is no part of its parent");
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
}

#[test]
fn a_scoped_write_rolls_up_a_plan_that_moved_two_levels_down() {
    for (owner, moved, between) in [("deep", "x-0014", "x-0013"), ("low", "x-0016", "x-0015")] {
        let world = World::new();
        let (scoped, whole) = (world.graph("scoped"), world.graph("whole"));
        assert_ne!(status_of(&scoped, "x-0003"), "ready");
        world.write_plan(owner, "design", "ready");

        let (input, snapshot) = held_write(&scoped, "x-000c");
        graph_store::locked_mutate_snapshot(&scoped, input, snapshot, Duration::from_secs(5))
            .unwrap();
        whole_write(&whole, |rows| retitle(rows, "x-000c", "renamed"));

        for id in [moved, between, "x-0003"] {
            assert_eq!(status_of(&scoped, id), "ready", "{owner}: {id}");
        }
        assert_eq!(stored(&scoped), stored(&whole), "{owner}");
    }
}

/// Every way a row that is not open can move a pick: a closed blocker, direct
/// and behind a superseded row, a finished child that puts its epic under way
/// or makes its parent a container, a deferred row that waits on an open one,
/// a deferred ancestor two levels up, a hold on the closed delivery owner of a
/// closed parent, and a deferred row under a closed epic.
fn pick_world(graph: &Path) {
    let row = |id: &str, status: &str, parent: Option<&str>, day: u8, extra: Value| {
        let stamp = format!("2026-01-{day:02}T00:00:00+00:00");
        let mut row = json!({
            "id": id, "slug": format!("slug-{id}"), "title": id, "type": "feature",
            "status": status, "priority": "p2", "domain": "code", "project": "fno",
            "difficulty": "medium", "audience": "internal", "parent": parent,
            "created_at": stamp,
        });
        let object = row.as_object_mut().unwrap();
        match status {
            "done" => object.insert("completed_at".into(), stamp.into()),
            "deferred" => object.insert("deferred_at".into(), stamp.into()),
            _ => None,
        };
        object.extend(extra.as_object().unwrap().clone());
        row
    };
    let epic = || json!({"type": "epic"});
    let hold = json!({"dispatch_hold": {
        "reason": "r", "release_when": "w", "review_on": "2099-01-01", "set_by": "lead",
    }});
    let rows = [
        row("x-5003", "deferred", None, 1, json!({})),
        row("x-b001", "done", None, 1, json!({})),
        row(
            "x-5001",
            "superseded",
            None,
            1,
            json!({"superseded_by": "x-b001"}),
        ),
        row("x-e001", "in_progress", None, 9, epic()),
        row("x-c001", "done", Some("x-e001"), 1, json!({})),
        row(
            "x-c002",
            "idea",
            Some("x-e001"),
            5,
            json!({"blocked_by": ["x-b001"]}),
        ),
        row("x-e002", "idea", None, 1, epic()),
        row("x-c003", "idea", Some("x-e002"), 1, json!({})),
        row("x-c004", "deferred", Some("x-e002"), 1, json!({})),
        row("x-e003", "done", None, 1, epic()),
        row("x-c005", "done", Some("x-e003"), 1, json!({})),
        row("x-c006", "deferred", Some("x-c005"), 1, json!({})),
        row("x-e004", "idea", None, 1, epic()),
        row("x-c008", "done", Some("x-e004"), 1, json!({})),
        row("x-1001", "idea", None, 2, json!({"blocked_by": ["x-5001"]})),
        row("x-1002", "idea", None, 3, json!({})),
        row(
            "x-d001",
            "deferred",
            None,
            1,
            json!({"blocked_by": ["x-1002"]}),
        ),
        row("x-1003", "idea", None, 1, json!({})),
        row("x-c007", "done", Some("x-1003"), 1, json!({})),
        row("x-5002", "done", Some("x-5003"), 1, json!({})),
        row("x-1004", "idea", Some("x-5002"), 1, json!({})),
        row("x-5004", "done", None, 1, hold),
        row("x-5005", "done", None, 1, json!({"contained_in": "x-5004"})),
        row("x-1005", "idea", Some("x-5005"), 1, json!({})),
        row("x-9001", "done", None, 1, json!({})),
    ];
    graph_store::seed_rows(graph, &rows).unwrap();
}

#[test]
fn a_pick_over_few_rows_offers_the_same_work_as_the_whole_graph() {
    use crate::backlog::workflows::children_all_closed;
    use crate::backlog_ready::{descendants_of, select, ReadyOpts};

    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    pick_world(&graph);
    let whole = graph_store::read_rows_strict(&graph).unwrap();
    let find = |rows: &[Value], id: &str| {
        let row = rows.iter().find(|row| RowFacts::id_of(row) == Some(id));
        row.cloned()
    };
    let pick = |rows: &[Value], epic: Option<&str>, claimed: &str| {
        let opts = ReadyOpts {
            project: epic.is_none().then(|| "fno".to_string()),
            all: epic.is_some(),
            parent: epic.map(str::to_string),
            claimed: BTreeSet::from([claimed.to_string()]),
            now_ms: 1_800_000_000_000,
            staleness_days: Some(10_000),
            ..Default::default()
        };
        let reply = select(rows, &opts).unwrap();
        let drops: Vec<_> = reply
            .drops
            .into_iter()
            .map(|drop| (drop.id, drop.filter, drop.reason))
            .collect();
        (reply.rows, drops)
    };
    let ids = |rows: &[Value]| -> Vec<String> {
        let ids = rows.iter().filter_map(RowFacts::id_of);
        ids.map(str::to_string).collect()
    };

    let few = pick_rows(&graph, None).unwrap();
    let offered = pick(&whole, None, "none").0;
    assert_eq!(ids(&offered), ["x-c002", "x-c003", "x-1002", "x-1001"]);
    // A live worker on a deferred child puts its epic under way as well.
    let offered = pick(&whole, None, "x-c004").0;
    assert_eq!(ids(&offered), ["x-c003", "x-c002", "x-1002", "x-1001"]);
    for id in ["x-e003", "x-c005", "x-9001"] {
        assert!(find(&few, id).is_none(), "{id} moves no pick");
    }
    for id in ["x-e001", "x-c002", "x-e002", "x-c003", "x-1001", "x-1003"] {
        assert_eq!(find(&few, id), find(&whole, id), "{id}");
    }

    for epic in [
        None,
        Some("x-e001"),
        Some("x-e002"),
        Some("x-e003"),
        Some("x-e004"),
    ] {
        let few = pick_rows(&graph, epic).unwrap();
        for claimed in ["none", "x-c004"] {
            assert_eq!(
                pick(&few, epic, claimed),
                pick(&whole, epic, claimed),
                "{epic:?}"
            );
        }
        let Some(epic) = epic else { continue };
        let all_done = |rows: &[Value]| {
            let under = descendants_of(rows, epic);
            let is_under = |row: &&Value| RowFacts::id_of(row).is_some_and(|id| under.contains(id));
            let kids: Vec<&Value> = rows.iter().filter(is_under).collect();
            (
                under.len(),
                children_all_closed(&find(rows, epic).unwrap(), &kids),
            )
        };
        assert_eq!(all_done(&few), all_done(&whole), "{epic}");
        assert_eq!(all_done(&few).1, epic == "x-e004", "{epic}");
    }
    assert!(
        pick_rows(&graph, Some("x-0bad")).is_none(),
        "the whole graph answers"
    );
}
