// --- the approved board score (the design's worked example) ---

#[test]
fn the_worked_example_reads_430_and_outranks_a_fresh_p1() {
    // A p2 customers node, four distinct voters, two open dependents,
    // 60 idle days: 200 + 100 + 50 + 20 + 60 = 430.
    let entry = serde_json::json!({
        "id": "ab-1",
        "priority": "p2",
        "audience": "customers",
        "created_at": "2025-11-16T00:00:00Z",
        "encounters": [
            {"voter_key": "s-1"},
            {"voter_key": "s-2"},
            {"voter_key": "s-3"},
            {"voter_key": "s-4"},
            {"voter_key": "outside-1", "voter_kind": "external"}
        ],
    });
    let now = parse_iso_str("2026-01-15T00:00:00Z").expect("the fixed now parses");
    let score = importance_score(&entry, "p2", 2, now);
    assert_eq!(score, 430.0, "the worked example: {score}");
    // The fresh p1 internal node (no voters, no dependents, created
    // today) reads 300 and loses.
    let fresh = serde_json::json!({
        "id": "ab-2",
        "priority": "p1",
        "audience": "internal",
        "created_at": "2026-01-15T00:00:00Z",
    });
    let fresh_score = importance_score(&fresh, "p1", 0, now);
    assert_eq!(fresh_score, 300.0);
    assert!(score > fresh_score, "430 outranks 300");
    // Fan-out caps at 50 and the external vote stays out.
    let capped = importance_score(&entry, "p2", 7, now);
    assert_eq!(capped, 460.0, "fan-out capped at 50: {capped}");
}

// --- the dispatch router (the user-only offer the retro caught) ---

/// A user-only node refuses every dispatch rung, a declared command
/// included: the tag says no worker can do the work.
#[test]
fn a_user_only_tag_refuses_dispatch_before_the_declared_command() {
    let row = serde_json::json!({
        "id": "x-pick",
        "difficulty": "low",
        "dispatch_command": "/target",
        "tags": ["user-only"],
    });
    let err =
        effective_command_with_floor(&row, DEFAULT_BLUEPRINT_FLOOR).expect_err("user-only refuses");
    assert!(err.contains("user-only"), "{err}");
    assert!(err.contains("x-pick"), "{err}");

    let clean = serde_json::json!({
        "id": "x-plain",
        "difficulty": "low",
        "dispatch_command": "/target",
    });
    assert!(
        effective_command_with_floor(&clean, DEFAULT_BLUEPRINT_FLOOR).is_ok(),
        "untagged rows route"
    );
}

/// The same tag holds the dispatch selection: a tagged ready row drops
/// from the pick (next, ready, the drain and the board all read this
/// cascade) with the tag as the reason, and an untagged sibling survives.
#[test]
fn a_user_only_tag_drops_the_pick_and_names_the_reason() {
    let now = parse_iso_str("2026-12-02T00:00:00Z").expect("the fixed now parses");
    let row = |id: &str, tags: serde_json::Value| {
        serde_json::json!({
            "id": id,
            "status": "ready",
            "difficulty": "medium",
            "tags": tags,
            "created_at": "2026-12-01T00:00:00Z",
        })
    };
    let tagged = row("x-cred", json!(["user-only"]));
    let plain = row("x-plain", json!([]));
    let held = std::collections::BTreeMap::new();
    assert_eq!(
        selection_guards(&tagged, &std::collections::BTreeMap::new(), now, 21, &held),
        Some("user-only".to_string()),
        "the tag is the drop reason"
    );
    let entries = vec![tagged, plain];
    let opts = ReadyOpts {
        now_ms: now,
        staleness_days: Some(21),
        ..ReadyOpts::default()
    };
    let reply = select(&entries, &opts).expect("the selection answers");
    let ids: Vec<&str> = reply
        .rows
        .iter()
        .filter_map(|r| r.get("id"))
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        ids,
        vec!["x-plain"],
        "the tagged row never prints as a pick"
    );
    let drop = reply
        .drops
        .iter()
        .find(|d| d.id == "x-cred")
        .expect("the drop names the tagged row");
    assert_eq!(drop.filter, "selection-guard", "{drop:?}");
    assert_eq!(drop.reason, "user-only", "{drop:?}");
}

/// A plan doc whose frontmatter reads `status: draft` reads the design
/// rung, so the lifecycle table routes the node to blueprint instead of
/// refusing `plan rung "unreadable"` - the lead's re-plan door.
#[test]
fn a_draft_plan_doc_routes_to_blueprint() {
    let dir = tempfile::tempdir().unwrap();
    let plan = dir.path().join("plan.md");
    std::fs::write(&plan, "---\nstatus: draft\n---\n\n# T\n").unwrap();
    let row = serde_json::json!({
        "id": "x-draft",
        "plan_path": plan.display().to_string(),
    });
    let (command, note) =
        effective_command_with_floor(&row, DEFAULT_BLUEPRINT_FLOOR).expect("a draft doc routes");
    assert_eq!(command.as_deref(), Some("/blueprint"));
    assert!(note.contains("plan design"), "{note}");

    // The deny arm of the same guard: an unresolvable status word still
    // fails closed, so the fix does not widen the vocabulary for junk.
    let junk = dir.path().join("junk.md");
    std::fs::write(&junk, "---\nstatus: zzz-not-a-word\n---\n\n# T\n").unwrap();
    let row = serde_json::json!({
        "id": "x-junk",
        "plan_path": junk.display().to_string(),
    });
    let err = effective_command_with_floor(&row, DEFAULT_BLUEPRINT_FLOOR)
        .expect_err("unknown words still refuse");
    assert!(err.contains("unreadable"), "{err}");
}

/// The ranking-and-drain rule for outside votes: one voter set, one
/// movement read, with and without the external records.
#[test]
fn the_global_config_answers_first_for_a_store_in_db() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    std::fs::create_dir_all(&db).unwrap();
    let global = root.path().join("config.toml");
    let read = |pin| backlog_config_int_pinned(&db, "max_open_ideas", pin);
    std::fs::write(&global, "[backlog]\nmax_open_ideas = 400\n").unwrap();
    assert_eq!(read(None), Some(400));

    std::fs::write(db.join("config.toml"), "[backlog]\nmax_open_ideas = 50\n").unwrap();
    assert_eq!(read(None), Some(400));

    let pin = root.path().join("pinned.toml");
    std::fs::write(&pin, "[backlog]\nmax_open_ideas = 7\n").unwrap();
    assert_eq!(read(Some(pin.as_path())), Some(7));

    std::fs::write(&global, "[backlog]\n").unwrap();
    assert_eq!(read(None), Some(50));
}

#[test]
fn an_outside_vote_counts_nowhere_in_ranking_or_the_stale_drain() {
    let row = |encs: serde_json::Value| {
        serde_json::json!({
            "id": "x-voted",
            "encounters": encs,
        })
    };
    let ranked = encounter_voters(&row(serde_json::json!([
        {"voter_key": "agent-a", "voter_kind": "agent"},
        {"voter_key": "github:v1", "voter_kind": "external"},
        {"voter_key": "github:v2", "voter_kind": "external"},
    ])));
    assert_eq!(ranked.len(), 1, "the two outside votes are one zero");
    assert_eq!(ranked, BTreeSet::from(["agent-a".to_string()]));
    assert_eq!(
        encounter_voters(&row(
            serde_json::json!([{"voter_key": "agent-a", "voter_kind": "agent"}])
        )),
        ranked,
        "the board order is the same with and without the outside votes"
    );
    let now_ms = parse_iso_ms(&serde_json::json!("2026-10-16T00:00:00Z")).unwrap_or(0);
    let day = 86_400_000i64;
    let recent = |voter_key: &str, voter_kind: &str| {
        serde_json::json!({
            "id": "x-drain",
            "encounters": [{
                "voter_key": voter_key,
                "voter_kind": voter_kind,
                "created_at": "2026-10-15T00:00:00Z",
            }],
        })
    };
    assert!(
        !node_has_movement(&recent("github:v1", "external"), now_ms + day, 14),
        "an outside vote keeps no row out of the stale drain"
    );
    assert!(node_has_movement(
        &recent("agent-b", "agent"),
        now_ms + day,
        14
    ));
}

#[test]
fn the_verdict_walks_parent_and_contained_owner_and_names_the_owner() {
    let owner = serde_json::json!({
        "id": "x-owner",
        "dispatch_hold": {"reason": "r", "release_when": "w", "review_on": "2099-01-01", "set_by": "lead"},
    });
    let parent = serde_json::json!({"id": "x-parent", "parent": "x-owner"});
    let child = serde_json::json!({"id": "x-child", "contained_in": "x-parent"});
    let by_id: BTreeMap<String, Value> = [owner, parent.clone(), child.clone()]
        .into_iter()
        .filter_map(|e| get_str(&e, "id").map(|id| (id.to_string(), e.clone())))
        .collect();
    let v = hold_verdict_receipt(&child, &by_id).expect("hold reachable");
    assert_eq!(v.owner, "x-owner");
    assert_eq!(v.guard_reason, "dispatch-hold:x-owner");
    assert!(v.held);
    assert_eq!(v.reason, "r");
    assert!(dispatch_hold_verdict(&child, &by_id).is_some());
    fan_in_cap_contract();
}

fn fan_in_cap_contract() {
    // 200 middle nodes fanning into one shared root: reconverging
    // duplicates must burn the cap, never skip a held root past dequeue
    // 64, and no id may be evaluated twice.
    let mut rows: Vec<Value> = vec![serde_json::json!({"id": "x-root"})];
    for i in 0..200 {
        rows.push(serde_json::json!({
            "id": format!("x-mid{i:03}"),
            "parent": "x-root",
            "contained_in": "x-root",
        }));
    }
    let by_id: BTreeMap<String, Value> = rows
        .iter()
        .filter_map(|e| get_str(e, "id").map(|id| (id.to_string(), e.clone())))
        .collect();
    assert!(hold_verdict_receipt(&rows[100], &by_id).is_none());
}

use super::*;
use serde_json::json;

// -- the ported lifecycle table (effective_command) + is_blueprint_doc --

fn plan_at(dir: &std::path::Path, name: &str, body: &str) -> String {
    let probe = dir.join(name);
    std::fs::write(&probe, body).unwrap();
    probe.to_str().unwrap().to_string()
}

fn row_with(plan_path: &str, extra: serde_json::Map<String, Value>) -> Value {
    let mut row = serde_json::Map::new();
    row.insert("id".into(), json!("x-test"));
    row.insert("plan_path".into(), json!(plan_path));
    if let Some(cwd) = std::path::Path::new(plan_path)
        .parent()
        .map(|d| d.to_str().unwrap().to_string())
    {
        row.insert("cwd".into(), json!(cwd));
    }
    for (k, v) in extra {
        row.insert(k, v);
    }
    Value::Object(row)
}

#[test]
fn planless_medium_derives_target_under_the_lean_floor() {
    let row = json!({"id": "x-lean", "difficulty": "medium"});
    let (command, note) = effective_command_with_floor(&row, DEFAULT_BLUEPRINT_FLOOR).unwrap();
    assert_eq!(command.as_deref(), Some("/target"));
    assert!(note.contains("lean dispatch"), "{note}");
    assert!(note.contains("plans inline"), "{note}");
}

#[test]
fn done_think_brief_on_an_open_node_routes_to_blueprint() {
    let dir = tempfile::tempdir().unwrap();
    let brief = plan_at(
        dir.path(),
        "brief.md",
        "---\nkind: think-brief\nstatus: done\n---\n# findings\n",
    );
    let done_plan = plan_at(
        dir.path(),
        "plan.md",
        "---\nkind: quick-plan\nstatus: done\n---\n# contract\n",
    );
    let (command, note) = effective_command_with_floor(
        &row_with(&brief, serde_json::Map::new()),
        DEFAULT_BLUEPRINT_FLOOR,
    )
    .unwrap();
    assert_eq!(command.as_deref(), Some("/blueprint"));
    assert!(note.contains("plan done not a blueprint"), "{note}");
    // A finished real plan on an open node still refuses.
    assert!(effective_command_with_floor(
        &row_with(&done_plan, serde_json::Map::new()),
        DEFAULT_BLUEPRINT_FLOOR
    )
    .is_err());
}

#[test]
fn serve_effective_command_answers_the_row_and_the_refusal_is_the_error() {
    let dir = tempfile::tempdir().unwrap();
    let research = plan_at(
        dir.path(),
        "research.md",
        "---\nkind: research\nstatus: ready\n---\n# findings\n",
    );
    let qp = plan_at(
        dir.path(),
        "qp.md",
        "---\nkind: quick-plan\nstatus: ready\n---\n# contract\n",
    );
    let research_row = row_with(
        &research,
        serde_json::Map::from_iter([("dispatch_command".to_string(), json!("/fno:blueprint"))]),
    );
    let qp_row = row_with(&qp, serde_json::Map::new());
    let reply = serve_effective_command(&json!({"entries": [research_row, qp_row]})).unwrap();
    assert_eq!(reply["verb"], json!("/blueprint"));
    // Declared /blueprint agrees with the not-a-blueprint answer, so the
    // note takes the lifecycle form; the declared form is for a
    // disagreement (the declared_blueprint_on_ready test above).
    assert!(reply["note"]
        .as_str()
        .unwrap()
        .contains("command=lifecycle(plan ready not a blueprint -> /blueprint)"));
    assert_eq!(
        serve_effective_command(&json!({"entries": [qp_row]})).unwrap()["verb"],
        json!("/target")
    );
    let refusal = serve_effective_command(&json!({"entries": [
        json!({"id": "x-planless", "difficulty": "spicy"})
    ]}))
    .unwrap_err();
    assert!(
        refusal.starts_with("dispatch command cannot be derived for node x-planless:"),
        "{refusal}"
    );
    // A plan written on another host names the path and the sync command;
    // a malformed file that exists keeps the plain refusal.
    let absent = dir.path().join("written-elsewhere.md");
    let absent = absent.to_str().unwrap();
    let refusal = effective_command_with_floor(
        &row_with(&absent, serde_json::Map::new()),
        DEFAULT_BLUEPRINT_FLOOR,
    )
    .unwrap_err();
    assert!(
        refusal.contains("plan file absent on this host")
            && refusal.contains("fno agent claim backlog sync"),
        "{refusal}"
    );
    let malformed = plan_at(dir.path(), "bad.md", "---\nstatus: [ready\n---\n");
    let refusal = effective_command_with_floor(
        &row_with(&malformed, serde_json::Map::new()),
        DEFAULT_BLUEPRINT_FLOOR,
    );
    assert!(
        refusal
            .as_ref()
            .map_or_else(|e| !e.contains("absent on this host"), |_| true),
        "{refusal:?}"
    );
}

#[test]
fn unknown_sort_and_missing_values_are_refused() {
    for args in [
        vec!["--bogus".to_string()],
        vec!["--sort".to_string(), "priority".to_string()],
        vec!["--created-after".to_string()],
    ] {
        let error = parse_date_filter(&args, 1_800_000_000_000).unwrap_err();
        assert!(error.starts_with("ready filter: "), "{error}");
        assert!(error.ends_with(DATE_FILTER_USAGE), "{error}");
    }
}

/// The plan file has the last word on both sides: a stored word it outran
/// neither hides a ready node nor offers one still in design. A plan that does
/// not read proves nothing, so its row stays hidden.
#[test]
fn the_plan_file_outranks_the_stored_word_when_a_row_is_picked() {
    let dir = tempfile::tempdir().unwrap();
    let ready = plan_at(dir.path(), "ready.md", "---\nstatus: ready\n---\n");
    let design = plan_at(dir.path(), "design.md", "---\nstatus: design\n---\n");
    let gone = dir.path().join("gone.md").display().to_string();
    let row = |id: &str, status: &str, plan: &str| {
        json!({
            "id": id, "status": status, "plan_path": plan, "difficulty": "medium",
            "created_at": "2026-12-01T00:00:00Z",
        })
    };
    let entries = vec![
        row("x-promoted", "design", &ready),
        row("x-current", "design", &design),
        row("x-demoted", "ready", &design),
        row("x-gone", "design", &gone),
    ];
    let opts = ReadyOpts {
        now_ms: parse_iso_str("2026-12-02T00:00:00Z").unwrap(),
        ..ReadyOpts::default()
    };
    let reply = select(&entries, &opts).expect("the selection answers");
    let picked: Vec<_> = reply
        .rows
        .iter()
        .map(|row| (&row["id"], &row["status"]))
        .collect();
    assert_eq!(picked, [(&json!("x-promoted"), &json!("ready"))]);
    let dropped: Vec<&str> = reply.drops.iter().map(|drop| drop.id.as_str()).collect();
    assert_eq!(
        dropped,
        ["x-demoted"],
        "a row already hidden is not a new drop"
    );
}
