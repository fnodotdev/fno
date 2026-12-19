use super::*;
use crate::mail_hold::tests::registry_row;

fn team(scope: &str, level: u8, holder: &str, sid: Option<&str>) -> Team {
    Team {
        scope: scope.to_string(),
        level,
        holder: holder.to_string(),
        holder_session: sid.map(str::to_string),
    }
}

fn entries_fixture() -> Vec<Value> {
    vec![
        serde_json::json!({"id": "n-1", "project": "proj-a"}),
        serde_json::json!({"id": "x-epic", "type": "epic"}),
        serde_json::json!({"id": "n-2", "parent": "x-epic"}),
    ]
}

fn world_now(
    teams: Vec<Team>,
    now: i64,
    beats_of: Vec<(&str, i64)>,
    loads: Vec<(&str, u32)>,
) -> World {
    let mut beats = BTreeMap::new();
    for t in &teams {
        beats.insert(t.scope.clone(), None);
    }
    for (scope, ts) in beats_of {
        beats.insert(scope.to_string(), Some(ts));
    }
    let mut load = BTreeMap::new();
    for (scope, n) in loads {
        load.insert(scope.to_string(), n);
    }
    let mut projects = HashMap::new();
    projects.insert("proj-a".to_string(), "proj-a".to_string());
    World {
        teams,
        entries: entries_fixture(),
        projects: Ok(projects),
        beats,
        load,
        now,
    }
}

/// AC1-AC5 in one pass over one fixture world: NodeLead hit, the
/// skip-self climb to HigherUp, the least-loaded pick among two fresh
/// leads, the user rung when every beat is stale, and the role read.
/// The authority-record guard is asserted without its shellout.
#[test]
fn ac1_to_ac5_ladder_rungs_role_and_record_guard() {
    let now = 1_000_000_i64;
    let fresh = now - 60;
    // Rung order: LOWER level numbers sit higher in authority, so the
    // rung-up of the level-1 lead is the level-0 team.
    let teams = vec![
        team("proj-top", 0, "lead-top", Some("sid-top")),
        team("x-epic", 1, "lead-mid", Some("sid-mid")),
        team("proj-a", 0, "lead-a", Some("sid-a")),
        team("proj-b", 0, "lead-b", Some("sid-b")),
    ];
    let loads = vec![("proj-top", 2), ("x-epic", 5), ("proj-a", 3), ("proj-b", 1)];
    let beats = vec![
        ("proj-top", fresh),
        ("x-epic", fresh),
        ("proj-a", fresh),
        ("proj-b", fresh),
    ];

    // AC1: the node's lead at NodeLead.
    let w = world_now(teams.clone(), now, beats.clone(), loads.clone());
    let o = resolve(
        &Ask {
            node: Some("n-2"),
            from_session: None,
            start: Rung::NodeLead,
        },
        &w,
    );
    assert_eq!(o.rung, Rung::NodeLead);
    assert_eq!(o.scope.as_deref(), Some("x-epic"));
    assert_eq!(o.holder.as_deref(), Some("lead-mid"));

    // AC2: the node lead's own session skips to HigherUp.
    let o = resolve(
        &Ask {
            node: Some("n-2"),
            from_session: Some("sid-mid"),
            start: Rung::NodeLead,
        },
        &w,
    );
    assert_eq!(o.rung, Rung::HigherUp);
    assert_eq!(o.scope.as_deref(), Some("proj-top"));
    assert_eq!(o.holder.as_deref(), Some("lead-top"));

    // AC3: no team holds the node; the load-1 lead wins at LeastLoaded.
    let o = resolve(
        &Ask {
            node: Some("n-9"),
            from_session: None,
            start: Rung::NodeLead,
        },
        &w,
    );
    assert_eq!(o.rung, Rung::LeastLoaded);
    assert_eq!(o.scope.as_deref(), Some("proj-b"));
    assert_eq!(o.holder.as_deref(), Some("lead-b"));

    // AC4: every beat stale past the window reads as the user rung.
    let stale = now - LEAST_LOADED_BEAT_WINDOW_SECS - 1;
    let w = world_now(
        teams,
        now,
        vec![
            ("proj-top", stale),
            ("x-epic", stale),
            ("proj-a", stale),
            ("proj-b", stale),
        ],
        loads,
    );
    let o = resolve(
        &Ask {
            node: Some("n-9"),
            from_session: None,
            start: Rung::NodeLead,
        },
        &w,
    );
    assert_eq!(o.rung, Rung::User);
    assert_eq!(o.scope, None);

    // The record guard: only a LeastLoaded pick records, and it does so
    // without a shellout when the guard already refuses.
    assert!(!record_authority_pick(Some("n-9"), &o, "loads"));
    let node_owner = Owner {
        rung: Rung::NodeLead,
        scope: Some("x-epic".to_string()),
        holder: Some("lead-mid".to_string()),
        session: None,
    };
    assert!(!record_authority_pick(Some("n-2"), &node_owner, "loads"));

    // AC5: the role read. Lead beats Worker beats User; a registry row
    // with a node is a Worker; an unknown or empty session is User.
    let rows: Vec<RegistryEntry> = vec![
        {
            let mut r = registry_row("worker-9", "sid-w");
            r["node"] = serde_json::json!("n-1");
            serde_json::from_value(r).unwrap()
        },
        {
            let r = registry_row("worker-8", "sid-n");
            serde_json::from_value(r).unwrap()
        },
    ];
    let live = vec![team("x-epic", 1, "lead-mid", Some("sid-mid"))];
    assert_eq!(role("sid-mid", &rows, &live), Role::Lead);
    assert_eq!(role("sid-w", &rows, &live), Role::Worker);
    assert_eq!(role("sid-n", &rows, &live), Role::User);
    assert_eq!(role("sid-x", &rows, &live), Role::User);
    assert_eq!(role("", &rows, &live), Role::User);
    assert_eq!(Role::parse("worker"), Role::Worker);
    assert_eq!(Role::parse("LEAD"), Role::Lead);
    assert_eq!(Role::parse("nonsense"), Role::User);
    assert_eq!(Role::Worker.word(), "worker");
    assert_eq!(Role::Lead.word(), "lead");
    assert_eq!(Role::User.word(), "user");
}
