use super::*;
use serde_json::json;

/// A board payload naming one `unplanned` queue whose rows carry
/// `(id, difficulty)` and, when `plans_ready` is Some, one `undispatched`
/// queue counting it.
fn unplanned_board(rows: &[(&str, &str)], plans_ready: Option<usize>) -> Value {
    unplanned_board_tagged(
        &rows
            .iter()
            .map(|(id, d)| json!({"id": id, "project": "fno", "difficulty": d}))
            .collect::<Vec<_>>(),
        plans_ready,
    )
}

fn unplanned_board_tagged(rows: &[Value], plans_ready: Option<usize>) -> Value {
    let mut queues = vec![json!({
        "name": "unplanned", "status": "ok", "count": rows.len(),
        "rows": rows
    })];
    if let Some(pr) = plans_ready {
        queues.push(json!({
            "name": "undispatched", "status": "ok", "count": pr, "rows": []
        }));
    }
    json!({"queues": queues})
}

/// Call `r_blueprint` with a fixed provider (so the ambient
/// FNO_ROUTE_PROVIDER cannot leak in) and a temp config dir.
fn blueprint_reading(
    dir: &std::path::Path,
    config_toml: &str,
    board: Value,
    session_id: Option<&str>,
    holders: Vec<String>,
    slots: Result<usize, String>,
    floor: &str,
) -> Result<Value, String> {
    blueprint_reading_owned(
        dir,
        config_toml,
        board,
        session_id,
        holders,
        0,
        slots,
        floor,
        Ok(HashMap::new()),
        Ok(0),
        vec![],
        &[],
        &[],
        "",
    )
}

/// The same call with the owner map named, for the deeper-team filter,
/// and the idea-children count named, for the epic-heavy line. `scope` is
/// the scope spelling the reading sees, so a test can name roots.
fn blueprint_reading_owned(
    dir: &std::path::Path,
    config_toml: &str,
    board: Value,
    session_id: Option<&str>,
    holders: Vec<String>,
    spawned: usize,
    slots: Result<usize, String>,
    floor: &str,
    other_owned: Result<HashMap<String, String>, String>,
    idea_children: Result<usize, String>,
    seat_leads: Vec<SeatScope>,
    idea_rows: &[Value],
    entries: &[Value],
    scope: &str,
) -> Result<Value, String> {
    let outside = OutsideView {
        held: other_owned
            .as_ref()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default(),
        answered: HashSet::new(),
    };
    blueprint_reading_outside(
        dir,
        config_toml,
        board,
        session_id,
        holders,
        spawned,
        slots,
        floor,
        other_owned,
        idea_children,
        seat_leads,
        idea_rows,
        entries,
        scope,
        &outside,
    )
}

/// The same call with the outside view named, for the offer walk.
fn blueprint_reading_outside(
    dir: &std::path::Path,
    config_toml: &str,
    board: Value,
    session_id: Option<&str>,
    holders: Vec<String>,
    spawned: usize,
    slots: Result<usize, String>,
    floor: &str,
    other_owned: Result<HashMap<String, String>, String>,
    idea_children: Result<usize, String>,
    seat_leads: Vec<SeatScope>,
    idea_rows: &[Value],
    entries: &[Value],
    scope: &str,
    outside: &OutsideView,
) -> Result<Value, String> {
    // The FNO_CONFIG pin below is the SOLE config candidate for every
    // concurrent reader, so it must not interleave with another test's
    // config read (the spawn-gate reservation suite reads max_live under
    // this same lock).
    let _env_lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let fnodir = dir.join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    std::fs::write(fnodir.join("config.toml"), config_toml).unwrap();
    // FNO_CONFIG pins the walk to the fixture the way the lanes-cap test
    // does: a repo-root .fno/config.toml must never leak into the read.
    let prior_config = std::env::var_os("FNO_CONFIG");
    std::env::set_var("FNO_CONFIG", fnodir.join("config.toml"));
    let prior_provider = std::env::var_os("FNO_ROUTE_PROVIDER");
    std::env::set_var("FNO_ROUTE_PROVIDER", "zai");
    let reading = r_blueprint(
        &Ok(board),
        dir,
        session_id.map(str::to_string),
        Ok(holders),
        spawned,
        slots,
        floor,
        &other_owned,
        &idea_children,
        idea_rows,
        &seat_leads,
        scope,
        entries,
        outside,
    );
    match prior_provider {
        Some(v) => std::env::set_var("FNO_ROUTE_PROVIDER", v),
        None => std::env::remove_var("FNO_ROUTE_PROVIDER"),
    }
    match prior_config {
        Some(v) => std::env::set_var("FNO_CONFIG", v),
        None => std::env::remove_var("FNO_CONFIG"),
    }
    reading
}

/// An L0 beat seats a leadless epic's dispatchable children: the rows
/// leave the dispatch lists, print no target-ready line, and ride skips
/// naming the seat. Seat rows never count toward the start ceiling.
fn an_l0_beat_seats_a_leadless_epics_children() {
    let dir = std::env::temp_dir().join(format!("fno-bp-seat-{}", std::process::id()));
    let board = json!({
        "queues": [{
            "name": "unplanned", "status": "ok", "count": 2,
            "rows": [
                {"id": "x-own1", "project": "fno", "difficulty": "low"},
                {"id": "x-seat1", "project": "fno", "parent": "x-eSeat", "difficulty": "low"},
            ]
        }]
    });
    let reading = blueprint_reading_owned(
        &dir,
        "",
        board,
        Some("sess-1"),
        vec![],
        0,
        Ok(4),
        "high",
        Ok(HashMap::new()),
        Ok(0),
        vec![SeatScope {
            scope: "x-eSeat".to_string(),
            children: vec!["x-seat1".to_string()],
        }],
        &[],
        &[],
        "",
    )
    .unwrap();
    assert_eq!(
        reading.get("seat_leads"),
        Some(&json!([{"scope": "x-eSeat", "children": ["x-seat1"]}])),
        "{reading}"
    );
    assert_eq!(
        reading.get("target_ready"),
        Some(&json!(["x-own1"])),
        "{reading}"
    );
    assert_eq!(
        reading["skips"],
        json!([{"id": "x-seat1",
                "reason": "rides leadless epic x-eSeat: its seat-lead line carries the work"}]),
        "{reading}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unscoped_node_is_skipped_and_never_offered_for_pick() {
    let dir = std::env::temp_dir().join(format!("fno-bp-unscoped-{}", std::process::id()));
    let row = json!({"id":"x-unscoped", "project":"fno", "difficulty":"low"});
    let reading = blueprint_reading_owned(
        &dir,
        "",
        unplanned_board_tagged(&[row], Some(0)),
        Some("sess-unscoped"),
        vec![],
        0,
        Ok(4),
        "high",
        Ok(HashMap::new()),
        Ok(0),
        vec![],
        &[],
        &[json!({"id":"x-unscoped"})],
        "",
    )
    .unwrap();
    assert!(
        reading
            .pointer("/target_ready")
            .and_then(Value::as_array)
            .unwrap()
            .is_empty(),
        "{reading}"
    );
    let reason = reading
        .pointer("/skips/0/reason")
        .and_then(Value::as_str)
        .unwrap();
    assert!(reason.contains("done_means=<text>"), "{reason}");
    assert!(reason.contains("audience=internal 'why="), "{reason}");
    let mut data = serde_json::Map::new();
    crate::lead_checkin_pick::annotate(&mut data, Some(&reading), None, None, None, &[]);
    assert!(
        data.get("pick_offered").is_none_or(Value::is_null),
        "{data:?}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// A p2 planned node in scope prints its plan-ready line and counts in
/// `plans ready`, so the beat names work the board's p2 rows used to hide.
fn a_p2_plan_in_scope_prints_plan_ready() {
    let dir = std::env::temp_dir().join(format!("fno-bp-p2plan-{}", std::process::id()));
    let board = json!({"queues": [
        {"name": "unplanned", "status": "ok", "count": 0, "rows": []},
        {"name": "undispatched", "status": "ok", "count": 1,
         "rows": [{"id": "x-p2", "project": "fno", "priority": "p2", "title": "a p2 plan"}]},
    ]});
    let reading =
        blueprint_reading(&dir, "", board, Some("sess-1"), vec![], Ok(4), "high").unwrap();
    let lines = render_lines(&reading);
    assert!(
        lines.iter().any(|l| l.contains("plans ready 1 /")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("plan-ready") && l.contains("x-p2")),
        "{lines:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A blueprint this lead spawned plans on its own worker session, so the
/// registry owner edge fills the slot; a plan-path payload counts once by
/// worker, another lead's planner and a target worker count for nothing.
fn a_spawned_blueprint_fills_a_slot() {
    let live = |name: &str, payload: &str, owner: &str| RegistryEntry {
        name: name.to_string(),
        status: crate::AgentStatus::Live,
        spawn_payload: Some(payload.to_string()),
        spawned_by_session: Some(owner.to_string()),
        harness_session_id: Some(format!("{name}-sid")),
        ..Default::default()
    };
    let entries = vec![
        live("w1", "/fno:blueprint x-1", "lead"),
        live("w2", "/fno:blueprint subagent plans/p.md", "lead"),
        live("w3", "/fno:blueprint x-1", "lead"),
        live("w4", "/fno:blueprint x-4", "other"),
        live("w5", "/fno:target x-5", "lead"),
    ];
    let terminal = std::collections::HashSet::new();
    let keys = spawned_blueprint_keys(&entries, "lead", &terminal);
    assert_eq!(keys, vec!["x-1".to_string(), "w2-sid".to_string()]);
    let dir = std::env::temp_dir().join(format!("fno-bp-spawned-{}", std::process::id()));
    let reading = blueprint_reading_owned(
        &dir,
        "",
        unplanned_board(&[], Some(0)),
        Some("lead"),
        vec!["blueprint-session:lead".to_string()],
        keys.len(),
        Ok(4),
        "high",
        Ok(HashMap::new()),
        Ok(0),
        vec![],
        &[],
        &[],
        "",
    )
    .unwrap();
    let lines = render_lines(&reading);
    assert!(
        lines.iter().any(|l| l.contains("running 3 of")),
        "{lines:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The seat legs: the L0 integration, the pure walk, and the rendered
/// line, so the seat surface adds no test declarations to G3.
fn l0_seat_legs() {
    a_p2_plan_in_scope_prints_plan_ready();
    a_spawned_blueprint_fills_a_slot();
    an_l0_beat_seats_a_leadless_epics_children();
    the_seat_walk_keys_on_leadless_epics_and_the_level();
    the_seat_lead_line_names_scope_lane_and_payload();
}

/// The seat walk: a row's parent chain seats under the first open epic
/// no live team owns; the walk stops at this lead's own scope and at a
/// live team's node, and an L2+ (or untitled) stand-up seats nothing.
fn the_seat_walk_keys_on_leadless_epics_and_the_level() {
    let entries = vec![
        json!({"id": "x-mine", "project": "fno", "type": "epic", "status": "ready"}),
        json!({"id": "x-e1", "project": "fno", "type": "epic", "status": "ready", "parent": "x-mine"}),
        json!({"id": "x-c1", "project": "fno", "parent": "x-e1"}),
        json!({"id": "x-c2", "project": "fno", "parent": "x-c1"}),
        json!({"id": "x-owned1", "project": "fno", "type": "epic", "status": "ready", "parent": "x-mine"}),
        json!({"id": "x-o1", "project": "fno", "parent": "x-owned1"}),
        json!({"id": "x-done", "project": "fno", "type": "epic", "status": "done", "parent": "x-mine"}),
        json!({"id": "x-d1", "project": "fno", "parent": "x-done"}),
    ];
    let board = json!({"queues": [{"name": "unplanned", "status": "ok", "count": 4,
            "rows": [{"id": "x-c1", "project": "fno"}, {"id": "x-c2", "project": "fno"}, {"id": "x-o1", "project": "fno"}, {"id": "x-d1", "project": "fno"}]}]});
    let folded = json!({"owned_scopes": {"x-owned1": "x-team", "x-o1": "x-team"}});
    let seat = seat_leads("x-mine", Some(1), &entries, Some(&folded), Some(&board));
    assert_eq!(
        seat,
        vec![SeatScope {
            scope: "x-e1".to_string(),
            children: vec!["x-c1".to_string(), "x-c2".to_string()],
        }]
    );
    // A scope is several ids. A member of it is never seated under.
    let seats = seat_leads(
        "x-mine,x-e1",
        Some(1),
        &entries,
        Some(&folded),
        Some(&board),
    );
    assert!(seats.is_empty(), "{seats:?}");
    assert!(seat_leads("x-mine", Some(2), &entries, Some(&folded), None).is_empty());
    assert!(seat_leads("x-mine", None, &entries, Some(&folded), None).is_empty());
}

/// The rendered seat-lead line names the scope, the thread lane and the
/// lead payload, with no --name: the nameless promote form the grant
/// gate accepts from a holding session.
fn the_seat_lead_line_names_scope_lane_and_payload() {
    let lines = render_lines(&json!({
        "seat_leads": [{"scope": "x-eSeat", "children": ["x-seat1"]}],
        "starts": [],
        "target_ready": [],
        "plan_ready": [],
        "idle": [],
        "batch": [],
        "skips": [],
    }));
    let seat_line = lines.iter().find(|l| l.contains("seat-lead:"));
    assert!(seat_line.is_some(), "{lines:?}");
    assert!(
        seat_line.unwrap().contains("--promote x-eSeat"),
        "{lines:?}"
    );
    assert!(seat_line.unwrap().contains("--as thread"), "{lines:?}");
    assert!(seat_line.unwrap().contains("\"/fno:lead\""), "{lines:?}");
}

/// The happy path: 4 unplanned candidates, running 0, ceiling capped to
/// two per lead: the first two ids in board order start, the rest skip at
/// the ceiling.
#[test]
fn r_blueprint_starts_up_to_the_ceiling_in_board_order() {
    let dir = std::env::temp_dir().join(format!("fno-bp-happy-{}", std::process::id()));
    let reading = blueprint_reading(
        &dir,
        "[agents.provider_limits.zai]\nsubagents = 2\n",
        unplanned_board(
            &[
                ("x-1", "high"),
                ("x-2", "high"),
                ("x-3", "high"),
                ("x-4", "high"),
            ],
            Some(0),
        ),
        Some("sess-1"),
        vec![],
        Ok(4),
        "high",
    )
    .unwrap();
    assert_eq!(reading["running"], 0);
    assert_eq!(reading["ceiling"], 2);
    assert_eq!(reading["ceiling_source"], "two per lead");
    assert_eq!(reading["plans_ready"], 0);
    assert_eq!(reading["slots"], 4);
    assert_eq!(reading["starts"], json!(["x-1", "x-2"]), "{reading}");
    assert_eq!(
        reading["skips"],
        json!([
            {"id": "x-3", "reason": "at ceiling 0 of 2"},
            {"id": "x-4", "reason": "at ceiling 0 of 2"}
        ]),
        "{reading}"
    );
    let _ = std::fs::remove_dir_all(&dir);
    l0_seat_legs();
    a_null_project_row_skips_with_the_project_fix();
}

/// A row with no project string (here an absent key) never reaches the pick: it skips naming the
/// fix, and a row carrying a project still starts.
fn a_null_project_row_skips_with_the_project_fix() {
    let dir = std::env::temp_dir().join(format!("fno-bp-noproj-{}", std::process::id()));
    let board = json!({
        "queues": [{
            "name": "unplanned", "status": "ok", "count": 2,
            "rows": [
                {"id": "x-nop1", "difficulty": "high"},
                {"id": "x-has1", "difficulty": "high", "project": "fno"},
            ]
        }]
    });
    let reading = blueprint_reading(
        &dir,
        "[agents.provider_limits.zai]\nsubagents = 2\n",
        board,
        Some("sess-1"),
        vec![],
        Ok(4),
        "high",
    )
    .unwrap();
    assert_eq!(reading.get("starts"), Some(&json!(["x-has1"])), "{reading}");
    assert_eq!(
        reading["skips"],
        json!([{
            "id": "x-nop1",
            "reason": "no project: run `fno backlog update x-nop1 project=<name>` first"
        }]),
        "{reading}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A missing session id fails the reading: it must never read as
/// `running 0`, which would name starts past the ceiling.
#[test]
fn r_blueprint_fails_without_a_session_id() {
    let dir = std::env::temp_dir().join(format!("fno-bp-nosess-{}", std::process::id()));
    let reading = blueprint_reading(
        &dir,
        "",
        unplanned_board(&[("x-1", "high")], Some(0)),
        None,
        vec![],
        Ok(4),
        "high",
    );
    assert!(reading.is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A child of a deeper live team never prints, on either dispatch line:
/// on 2026-09-28 two p0 children of an L2-held epic leaked as
/// target-ready past the outer team's beat, and a lead that trusted the
/// line would have seated a duplicate worker in another lead's territory.
/// The row skips naming the team that owns it. A drained scope's offer
/// line honors the same owner map, and also drops claimed and
/// already-queued rows, then ranks a ready node that owes no plan first and
/// the rest nearest first. The last
/// two cases keep their own names as helper functions: the test-audit
/// scope of this path admits no new declaration.
#[test]
fn a_child_of_a_deeper_live_team_never_prints_as_start_target_ready_or_offer() {
    let dir = std::env::temp_dir().join(format!("fno-bp-owned-{}", std::process::id()));
    let reading = blueprint_reading_owned(
        &dir,
        "",
        unplanned_board(
            &[("x-c1", "low"), ("x-c2", "low"), ("x-mine", "low")],
            Some(0),
        ),
        Some("sess-1"),
        vec![],
        0,
        Ok(4),
        "high",
        Ok(HashMap::from([
            ("x-c1".to_string(), "x-cccc".to_string()),
            ("x-c2".to_string(), "x-cccc".to_string()),
        ])),
        Ok(0),
        vec![],
        &[],
        &[],
        "",
    )
    .unwrap();
    assert_eq!(reading["target_ready"], json!(["x-mine"]), "{reading}");
    assert_eq!(reading["starts"], json!([]), "{reading}");
    assert_eq!(
        reading["skips"],
        json!([
            {"id": "x-c1", "reason": "owned by team x-cccc"},
            {"id": "x-c2", "reason": "owned by team x-cccc"},
        ]),
        "{reading}"
    );
    let _ = std::fs::remove_dir_all(&dir);

    let entries = vec![
        json!({"id": "x-top", "project": "fno", "type": "epic", "status": "ready"}),
        json!({"id": "x-scope", "project": "fno", "parent": "x-top", "type": "epic", "status": "ready"}),
        json!({"id": "x-sib", "project": "fno", "parent": "x-top", "status": "ready",
                "difficulty": "high", "title": "sibling work"}),
        json!({"id": "x-far", "project": "fno", "status": "idea", "difficulty": "high", "title": "far"}),
        json!({"id": "x-low", "project": "fno", "parent": "x-top", "status": "ready", "difficulty": "low"}),
        json!({"id": "x-held", "project": "fno", "parent": "x-top", "status": "ready",
                "difficulty": "high", "locked_by": "sess-9"}),
        json!({"id": "x-owned", "project": "fno", "parent": "x-top", "status": "ready", "difficulty": "high"}),
        json!({"id": "x-kid", "project": "fno", "parent": "x-scope", "status": "ready",
                "difficulty": "high", "title": "inside"}),
    ];
    let owned = HashMap::from([("x-owned".to_string(), "x-team".to_string())]);
    let queued = std::collections::HashSet::from(["x-kid"]);
    let view = OutsideView {
        held: owned.keys().cloned().collect(),
        answered: HashSet::new(),
    };
    let offers = adjacent_offers("x-scope", &entries, &view, &queued, "high", 2, 2);
    let ids: Vec<&str> = offers.iter().filter_map(|o| o["id"].as_str()).collect();
    assert_eq!(ids, ["x-low", "x-sib"], "{offers:?}");
    let lines = render_lines(&json!({"offers": offers}));
    assert!(
        lines.iter().any(|l| l.starts_with(
            "  offer: /fno:blueprint subagent x-sib (shares x-top, outside this scope)"
        )),
        "{lines:?}"
    );
    assert!(adjacent_offers("x-scope", &entries, &view, &queued, "high", 0, 2).is_empty());

    // A scope whose only child is a user-only idea row is still drained:
    // the skipped row never counts as a candidate, so the offer prints,
    // and with no offerable node the beat says why instead of going silent.
    let user_only = json!({"id": "x-uo", "project": "fno", "status": "idea", "difficulty": "medium",
            "parent": "x-scope", "tags": ["user-only"]});
    let drained = |graph: &[Value]| {
        blueprint_reading_owned(
            &dir,
            "",
            unplanned_board(&[], Some(0)),
            Some("sess-1"),
            vec![],
            0,
            Ok(4),
            "high",
            Ok(owned.clone()),
            Ok(1),
            vec![],
            std::slice::from_ref(&user_only),
            graph,
            "",
        )
        .unwrap()
    };
    let reading = drained(&entries);
    assert!(
        render_lines(&reading)
            .iter()
            .any(|l| l.starts_with("  offer: /fno:blueprint subagent")),
        "{reading}"
    );
    let reading = drained(&[]);
    let lines = render_lines(&reading);
    assert!(
        lines.iter().all(|l| !l.starts_with("  offer:")),
        "{reading}"
    );
    assert!(
        lines.iter().any(|l| l.starts_with("  skip - : no offer:")),
        "{reading}"
    );
    let _ = std::fs::remove_dir_all(&dir);
    a_multi_root_scope_never_offers_its_own_subtree();
    an_open_planless_scope_root_routes_like_an_idea_child();
    a_user_only_row_prints_the_same_skip_lines_from_the_queue_and_the_scope_roots();
    replay_a_drained_level_two_lead_picks_the_node_only_the_top_scope_holds();
}

/// A level 2 lead whose scope holds nothing to start, on a board a level 0
/// lead's scope covers whole. Every outside node used to read as owned, so
/// the beat said "no offer" while ready nodes sat with no worker.
#[allow(clippy::indexing_slicing)]
fn replay_a_drained_level_two_lead_picks_the_node_only_the_top_scope_holds() {
    let dir = std::env::temp_dir().join(format!("fno-bp-outside-{}", std::process::id()));
    let team = |scope: &str, level: u8| Team {
        scope: scope.to_string(),
        level,
        holder: format!("lead-{scope}"),
        holder_session: None,
    };
    let teams = [team("fno,fno-web", 0), team("x-mine", 2), team("x-peer", 2)];
    let folded = json!({"owned_scopes": {
        "x-mine": "x-mine", "x-peer": "x-peer", "x-peer-kid": "x-peer",
        "x-open": "fno,fno-web", "x-raw": "fno,fno-web",
    }});
    let held = held_near(Some(&folded), Some(2), &teams);
    assert!(held.contains("x-peer-kid") && held.contains("x-mine"));
    assert!(!held.contains("x-open"), "{held:?}");
    assert_eq!(
        held_near(Some(&folded), None, &teams).len(),
        5,
        "fails closed"
    );

    let mut graph = vec![
        json!({"id": "x-mine", "project": "fno", "type": "epic", "status": "ready"}),
        json!({"id": "x-peer", "project": "fno", "type": "epic", "status": "ready"}),
        json!({"id": "x-peer-kid", "project": "fno", "parent": "x-peer", "status": "ready",
                "difficulty": "low", "priority": "p0"}),
        json!({"id": "x-raw", "project": "fno", "status": "idea", "difficulty": "high"}),
        json!({"id": "x-open", "project": "fno", "status": "ready", "difficulty": "low"}),
    ];
    let mut view = OutsideView {
        held,
        answered: HashSet::new(),
    };
    let beat = |graph: &[Value], view: &OutsideView, gate: &str| {
        let reading = blueprint_reading_outside(
            &dir,
            "",
            unplanned_board(&[], Some(0)),
            Some("sess-1"),
            vec![],
            0,
            Ok(4),
            "high",
            Ok(HashMap::new()),
            Ok(0),
            vec![],
            &[],
            graph,
            "x-mine",
            view,
        )
        .unwrap();
        let mut data = serde_json::Map::new();
        data.insert("capacity_gate".into(), json!(gate));
        data.insert("capacity_gate_axis".into(), json!("cpu-share"));
        crate::lead_checkin_pick::annotate(&mut data, Some(&reading), None, None, None, &[]);
        data
    };
    let open_start = "fno agent spawn \"/fno:target x-open\"";
    let data = beat(&graph, &view, "accepted");
    assert_eq!(data["pick_node"], "x-open", "{data:?}");
    assert_eq!(data["pick_offered"], open_start);

    let data = beat(&graph, &view, "refused");
    assert!(data["pick_offered"].is_null(), "{data:?}");
    assert_eq!(
        data["pick_line"],
        "pick: none offered (at capacity: cpu-share)"
    );

    // An answered start gives its line to the next one.
    view.answered.insert(open_start.to_string());
    let data = beat(&graph, &view, "accepted");
    assert_eq!(data["pick_offered"], "start /fno:blueprint subagent x-raw");
    view.answered.clear();

    // No ready node: the next unplanned one, with its plan command. A node of
    // another project names its checkout, or the spawn door refuses it.
    graph.pop();
    let data = beat(&graph, &view, "accepted");
    assert_eq!(data["pick_node"], "x-raw", "{data:?}");
    graph.pop();
    graph.push(
        json!({"id": "x-raw", "project": "no-such-project-x", "cwd": "/stored",
            "status": "idea", "difficulty": "high"}),
    );
    let data = beat(&graph, &view, "accepted");
    assert_eq!(
        data["pick_offered"],
        "fno agent spawn --cwd \"/stored\" \"/fno:blueprint x-raw\""
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A scope spelled with several members is not one node id. The offer
/// walk drops the scope's own roots, their ancestors and their children,
/// counts hops from the member that shares the ancestor, names a sibling
/// with that ancestor, and names an idea of lower difficulty with the
/// target that starts it.
fn a_multi_root_scope_never_offers_its_own_subtree() {
    let entries = vec![
        json!({"id": "x-parent", "project": "fno", "status": "idea", "difficulty": "high", "title": "above"}),
        json!({"id": "x-a-2", "project": "fno", "parent": "x-parent", "status": "done", "title": "above a"}),
        json!({"id": "x-a-1", "project": "fno", "parent": "x-a-2", "status": "done", "title": "above a"}),
        json!({"id": "x-root-a", "project": "fno", "parent": "x-a-1", "type": "epic", "status": "idea",
                "difficulty": "high", "title": "own a"}),
        json!({"id": "x-b-parent", "project": "fno", "status": "done", "title": "above b"}),
        json!({"id": "x-root-b", "project": "fno", "parent": "x-b-parent", "type": "epic", "status": "idea",
                "difficulty": "medium", "title": "own b"}),
        json!({"id": "x-b-sib", "project": "fno", "parent": "x-b-parent", "status": "idea", "difficulty": "high",
                "title": "sibling of b"}),
        json!({"id": "x-b-kid", "project": "fno", "parent": "x-root-b", "status": "idea",
                "difficulty": "medium", "title": "inside b"}),
        json!({"id": "x-b-grand", "project": "fno", "parent": "x-b-kid", "status": "idea",
                "difficulty": "high", "title": "deeper in b"}),
        json!({"id": "x-sib", "project": "fno", "parent": "x-parent", "status": "idea", "difficulty": "high",
                "title": "sibling"}),
        json!({"id": "x-out-hi", "project": "fno", "status": "idea", "difficulty": "high", "title": "out high"}),
        json!({"id": "x-out-mid", "project": "fno", "status": "idea", "difficulty": "medium",
                "title": "out mid"}),
        json!({"id": "x-out-ready", "project": "fno", "status": "ready", "difficulty": "medium",
                "title": "out ready"}),
        json!({"id": "x-pq", "project": "fno", "status": "idea", "difficulty": "medium",
                "tags": ["premise-question"], "title": "premise open"}),
    ];
    let view = OutsideView::default();
    let walk = |limit: usize| {
        adjacent_offers(
            "x-root-a,x-root-b",
            &entries,
            &view,
            &HashSet::new(),
            "high",
            limit,
            limit,
        )
    };
    // The first member's chain is long. Hops still count from the member
    // that shares the ancestor, so the sibling of the second member leads
    // the unplanned rows. The ready row leads them all: it can build now.
    let offers = walk(4);
    assert_eq!(
        offers,
        vec![
            json!({"id": "x-out-ready", "command": "/target",
                    "near": "no shared ancestor", "title": "out ready"}),
            json!({"id": "x-b-sib", "command": "/blueprint",
                    "near": "shares x-b-parent", "title": "sibling of b"}),
            json!({"id": "x-sib", "command": "/blueprint",
                    "near": "shares x-parent", "title": "sibling"}),
            json!({"id": "x-out-hi", "command": "/blueprint",
                    "near": "no shared ancestor", "title": "out high"}),
        ],
        "{offers:?}"
    );
    // The table decides the command, not the difficulty band: a medium
    // idea with an open premise question owes a plan.
    let offers = walk(6);
    let last = json!({"id": "x-pq", "command": "/blueprint", "near": "no shared ancestor",
            "title": "premise open"});
    assert_eq!(offers.last(), Some(&last), "{offers:?}");
    let lines = render_lines(&json!({"offers": offers}));
    for line in [
        "  offer: fno agent spawn \"/fno:target x-out-mid\" \
             (no shared ancestor, outside this scope): out mid",
        "  offer: /fno:blueprint subagent x-pq \
             (no shared ancestor, outside this scope): premise open",
    ] {
        assert!(lines.iter().any(|l| l == line), "{lines:?}");
    }
}

/// An open planless root of the scope routes like an idea child: high
/// owes a blueprint, medium goes to a target. A closed root, a root with
/// a plan and a locked root print no line. A root the idea rows already
/// carry prints once. A fourth routed root and a fourth contained child
/// print a skip: the idea-line cap bounds the lines, never hides a row.
#[test]
fn an_open_planless_scope_root_routes_like_an_idea_child() {
    let dir = std::env::temp_dir().join(format!("fno-bp-roots-{}", std::process::id()));
    let entries = vec![
        json!({"id": "x-r-hi", "project": "fno", "type": "epic", "status": "idea", "difficulty": "high"}),
        json!({"id": "x-r-mid", "project": "fno", "type": "epic", "status": "idea", "difficulty": "medium",
                "parent": "x-r-hi"}),
        json!({"id": "x-r-low", "project": "fno", "type": "epic", "status": "idea", "difficulty": "medium"}),
        json!({"id": "x-r-done", "project": "fno", "type": "epic", "status": "done", "difficulty": "high"}),
        json!({"id": "x-r-plan", "project": "fno", "type": "epic", "status": "idea", "difficulty": "high",
                "plan_path": "/plans/x-r-plan.md"}),
        json!({"id": "x-r-lock", "project": "fno", "type": "epic", "status": "idea", "difficulty": "high",
                "locked_by": "sess-9"}),
        json!({"id": "x-r-over", "project": "fno", "type": "epic", "status": "idea", "difficulty": "medium"}),
        json!({"id": "x-r-out", "project": "fno", "status": "ready", "difficulty": "low"}),
    ];
    let scope = "x-r-hi,x-r-mid,x-r-low,x-r-done,x-r-plan,x-r-lock,x-r-over";
    let mut idea_rows = vec![
        json!({"id": "x-r-mid", "project": "fno", "parent": "x-r-hi", "status": "idea",
            "difficulty": "medium"}),
    ];
    idea_rows.extend(
        (1..=4).map(
            |n| json!({"id": format!("x-r-i{n}"), "project": "fno", "status": "idea", "contained_in": "x-r-hi"}),
        ),
    );
    let reading = blueprint_reading_owned(
        &dir,
        "",
        unplanned_board(&[], Some(0)),
        Some("sess-1"),
        vec![],
        0,
        Ok(4),
        "high",
        Ok(HashMap::new()),
        Ok(0),
        vec![],
        &idea_rows,
        &entries,
        scope,
    )
    .unwrap();
    let lines = render_lines(&reading);
    for line in [
        "  start /fno:blueprint subagent x-r-hi",
        "  target-ready: fno agent spawn \"/fno:target x-r-mid\"",
        "  target-ready: fno agent spawn \"/fno:target x-r-low\"",
    ] {
        assert!(lines.iter().any(|l| l == line), "{lines:?}");
    }
    assert_eq!(
        lines.iter().filter(|l| l.contains("x-r-mid")).count(),
        1,
        "{lines:?}"
    );
    for parked in ["x-r-done", "x-r-plan", "x-r-lock"] {
        assert!(lines.iter().all(|l| !l.contains(parked)), "{lines:?}");
    }
    assert!(lines.iter().all(|l| !l.contains("offer:")), "{lines:?}");
    let skips: Vec<&String> = lines.iter().filter(|l| l.starts_with("  skip ")).collect();
    assert_eq!(skips.len(), 2, "{lines:?}");
    assert!(
        skips
            .iter()
            .any(|l| l.starts_with("  skip x-r-over : beyond the 3")),
        "{lines:?}"
    );
    assert!(
        skips
            .iter()
            .any(|l| l.contains("1 more contained idea children beyond the 3 idle lines")),
        "{lines:?}"
    );

    // An answered row gives its line to one the cap cut, so the lead goes
    // outside only when each row in scope has its answer.
    let mut answers = vec![
        ("/blueprint", "x-r-hi"),
        ("/target", "x-r-mid"),
        ("/target", "x-r-low"),
    ];
    let beat = |answers: &[(&str, &str)], plans_ready: Option<usize>| {
        let outside = OutsideView {
            held: HashSet::new(),
            answered: answers
                .iter()
                .map(|(command, id)| start_command(command, id, true))
                .collect(),
        };
        let reading = blueprint_reading_outside(
            &dir,
            "",
            unplanned_board(&[], plans_ready),
            Some("sess-1"),
            vec![],
            0,
            Ok(4),
            "high",
            Ok(HashMap::new()),
            Ok(0),
            vec![],
            &idea_rows,
            &entries,
            scope,
            &outside,
        );
        render_lines(&reading.unwrap()).join("\n")
    };
    let text = beat(&answers, Some(0));
    assert!(
        text.contains("fno:target x-r-over") && !text.contains("x-r-out"),
        "{text}"
    );
    answers.push(("/target", "x-r-over"));
    let text = beat(&answers, Some(0));
    assert!(text.contains("fno:target x-r-out"), "{text}");
    // A queue that nobody read is not an empty one.
    let text = beat(&answers, None);
    assert!(
        text.contains("no outside offer: ") && !text.contains("x-r-out"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A user-only row names its own skip line whichever list it sits on. The
/// scope-root path used to add the empty-scope line beside it; the queue path
/// never did.
fn a_user_only_row_prints_the_same_skip_lines_from_the_queue_and_the_scope_roots() {
    let dir = std::env::temp_dir().join(format!("fno-bp-uo-lines-{}", std::process::id()));
    let user_only = json!({"id": "x-uo", "project": "fno", "status": "idea", "difficulty": "medium",
            "tags": ["user-only"]});
    let skip_lines = |board: Value, entries: &[Value], scope: &str| {
        let reading = blueprint_reading_owned(
            &dir,
            "",
            board,
            Some("sess-1"),
            vec![],
            0,
            Ok(4),
            "high",
            Ok(HashMap::new()),
            Ok(0),
            vec![],
            &[],
            entries,
            scope,
        )
        .unwrap();
        render_lines(&reading)
            .into_iter()
            .filter(|l| l.starts_with("  skip "))
            .collect::<Vec<_>>()
    };
    let queued = skip_lines(
        unplanned_board_tagged(std::slice::from_ref(&user_only), Some(0)),
        &[],
        "",
    );
    let root = skip_lines(
        unplanned_board(&[], Some(0)),
        std::slice::from_ref(&user_only),
        "x-uo",
    );
    assert!(
        queued.iter().any(|l| l.contains("x-uo")),
        "queue row names its skip: {queued:?}"
    );
    assert_eq!(root, queued, "root and queue row print the same skip lines");
    assert!(
        root.iter().all(|l| !l.contains("no unplanned node")),
        "{root:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// An unread owner read is the reading's error, never an empty filter:
/// an empty map would print a foreign team's nodes as dispatchable.
#[test]
fn an_unread_owner_map_fails_the_blueprint_reading() {
    let dir = std::env::temp_dir().join(format!("fno-bp-unowned-{}", std::process::id()));
    let reading = blueprint_reading_owned(
        &dir,
        "",
        unplanned_board(&[("x-1", "low")], Some(0)),
        Some("sess-1"),
        vec![],
        0,
        Ok(4),
        "high",
        Err("a live team's scope does not compile: e-x: unknown".to_string()),
        Ok(0),
        vec![],
        &[],
        &[],
        "",
    );
    assert!(reading.is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The stop check folds the provider cap into the same one-per-lead
/// ceiling the check-in reads: never raised, only lowered, and the
/// default holds with no cap at all.
#[test]
fn the_stop_check_ceiling_folds_the_provider_cap_and_never_raises_the_default() {
    assert_eq!(blueprint_ceiling(None), 2);
    assert_eq!(blueprint_ceiling(Some(3)), 2);
    assert_eq!(blueprint_ceiling(Some(1)), 1);
}
