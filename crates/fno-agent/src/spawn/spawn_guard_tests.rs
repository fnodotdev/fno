use super::*;

fn request<'a>(root: &'a Path, holder: &'a str, handover: Option<&'a str>) -> GuardRequest<'a> {
    GuardRequest {
        node_id: "x-1",
        holder,
        ttl_ms: RESERVATION_TTL_MS,
        no_reserve: false,
        cwd: None,
        handover_holder: handover,
        root: Some(root),
        pid: None,
        phase: None,
    }
}

fn holder_of(root: &Path, key: &str) -> Option<String> {
    crate::claims::status(key, Some(root)).1.map(|r| r.holder)
}

#[test]
fn planner_refusal_names_doc_date_host_and_target() {
    // AC4: the planner-held refusal carries the doc, its date, the holder's
    // host and the target door, in one line a shell can read.
    let facts = super::PlanDocFacts {
        path: "/plans/20261102-somewhere-x-1.md".into(),
        date: Some("2026-11-02".into()),
        status: None,
    };
    let fields = super::planner_fields(
        Some(&facts),
        "x-1",
        "blueprint-session:s9",
        Some("other-host"),
    );
    let mut verdict = serde_json::Map::new();
    verdict.insert("verdict".into(), serde_json::json!("already-running"));
    verdict.insert("reason".into(), serde_json::json!("live-claim"));
    verdict.insert("holder".into(), serde_json::json!("blueprint-session:s9"));
    for (k, v) in fields {
        verdict.insert(k, serde_json::json!(v));
    }
    let line = super::refusal_line("x-1", &serde_json::Value::Object(verdict));
    assert!(
        line.contains("plan=/plans/20261102-somewhere-x-1.md"),
        "{line}"
    );
    assert!(line.contains("plan_date=2026-11-02"), "{line}");
    assert!(line.contains("host=other-host"), "{line}");
    assert!(line.contains("/fno:target x-1"), "{line}");
}

#[test]
fn planner_refusal_without_a_doc_points_at_the_holder() {
    let fields = super::planner_fields(None, "x-1", "blueprint-session:s9", None);
    assert_eq!(
        fields.iter().find(|(k, _)| k == "next").unwrap().1,
        "wait for blueprint-session:s9 or peek it"
    );
}

#[test]
fn plan_fresh_gates_think_by_age_and_blueprint_by_status() {
    // AC5: a think refuses a doc inside the window and warns past it; a
    // blueprint refuses only a ready doc. A doc with no date gates nothing.
    let today = chrono::Utc::now().date_naive().to_string();
    let old = (chrono::Utc::now().date_naive() - chrono::Duration::days(30)).to_string();
    let facts = |date: Option<&str>, status: Option<&str>| super::PlanDocFacts {
        path: "/plans/20261101-somewhere-x-1.md".into(),
        date: date.map(str::to_string),
        status: status.map(str::to_string),
    };
    let refuse = |f: &super::PlanDocFacts| match super::plan_fresh_for_facts("think", f) {
        Some(super::PlanFresh::Refuse { fields, .. }) => fields,
        other => panic!("expected refuse, got {other:?}"),
    };
    let fresh = facts(Some(&today), None);
    let fields = refuse(&fresh);
    assert!(fields
        .iter()
        .any(|(k, v)| k == "plan" && v.ends_with("somewhere-x-1.md")));
    assert!(fields.iter().any(|(k, v)| k == "plan_date" && *v == today));

    let stale = facts(Some(&old), None);
    match super::plan_fresh_for_facts("think", &stale) {
        Some(super::PlanFresh::Warn(line)) => assert!(line.contains("somewhere-x-1.md")),
        other => panic!("expected warn, got {other:?}"),
    }

    let ready = facts(Some(&today), Some("ready"));
    assert!(refuse_bp(&ready).is_some());
    let design = facts(Some(&today), Some("design"));
    assert!(super::plan_fresh_for_facts("blueprint", &design).is_none());
    // The lead's hand-stamped re-plan word admits blueprint the same way
    // a design doc does; only `ready` is the target door's input.
    let draft = facts(Some(&today), Some("draft"));
    assert!(super::plan_fresh_for_facts("blueprint", &draft).is_none());
    let undated = facts(None, None);
    assert!(super::plan_fresh_for_facts("think", &undated).is_none());
}

fn refuse_bp(f: &super::PlanDocFacts) -> Option<super::PlanFresh> {
    super::plan_fresh_for_facts("blueprint", f)
}

#[test]
fn a_free_node_reserves_and_takes_the_handover_claim() {
    // AC1: dispatch:<id> under spawn-cli:<pid>, node:<id> under the
    // worker's handover holder.
    let tmp = tempfile::tempdir().unwrap();
    let (out, exit) = reserve_and_hand_over(&request(
        tmp.path(),
        "spawn-cli:1",
        Some("spawn-handover:w"),
    ));
    assert_eq!(exit, 0);
    assert_eq!(out["verdict"], "dispatchable");
    assert_eq!(out["reservation_key"], "dispatch:x-1");
    assert_eq!(out["node_claim_holder"], "spawn-handover:w");
    assert_eq!(
        holder_of(tmp.path(), "dispatch:x-1").as_deref(),
        Some("spawn-cli:1")
    );
    assert_eq!(
        holder_of(tmp.path(), "node:x-1").as_deref(),
        Some("spawn-handover:w")
    );
    // The handover outlives the spawn client: it carries no pid, so a dead
    // client never reads as pid-absent; the TTL alone bounds it.
    let record = crate::claims::status("node:x-1", Some(tmp.path()))
        .1
        .unwrap();
    assert!(record.pid_unavailable && record.pid.is_none(), "{record:?}");
    let gone = |_| crate::claims::PidProbe::Absent;
    assert_eq!(
        crate::claims::classify_with_basis(&record, None, &gone),
        (crate::claims::ClaimState::Suspect, "pid-unavailable")
    );
}

#[test]
fn two_racing_spawns_launch_exactly_one() {
    // AC4: the second dispatcher meets the first one's live reservation.
    let tmp = tempfile::tempdir().unwrap();
    let first = reserve_and_hand_over(&request(
        tmp.path(),
        "spawn-cli:1",
        Some("spawn-handover:a"),
    ));
    let second = reserve_and_hand_over(&request(
        tmp.path(),
        "spawn-cli:2",
        Some("spawn-handover:b"),
    ));
    assert_eq!(first.0["verdict"], "dispatchable");
    assert_eq!(second.0["verdict"], "already-running");
    assert_eq!(second.0["reason"], "reservation-held");
    assert_eq!(second.0["holder"], "spawn-cli:1");
    assert!(second.0.get("remedy").is_none(), "{}", second.0);
    assert_eq!(
        holder_of(tmp.path(), "node:x-1").as_deref(),
        Some("spawn-handover:a")
    );
}

#[test]
fn a_held_node_refuses_and_hands_back_the_reservation() {
    // AC2: a node somebody else claimed refuses, and the refusal keeps
    // no key of its own.
    let tmp = tempfile::tempdir().unwrap();
    let held = crate::claims::acquire(
        "node:x-1",
        "worker:t-x",
        AcquireOpts {
            ttl_ms: Some(RESERVATION_TTL_MS),
            // A foreign session: the ambient one would let a lead running
            // this test delegate the claim to the handover holder.
            identity: Some(("s-foreign-holder".into(), "claude".into())),
            root: Some(tmp.path().to_path_buf()),
            events_dir: Some(tmp.path().to_path_buf()),
            ..Default::default()
        },
    );
    assert!(matches!(held, AcquireOutcome::Acquired(_)), "{held:?}");
    let (out, exit) = reserve_and_hand_over(&request(
        tmp.path(),
        "spawn-cli:1",
        Some("spawn-handover:w"),
    ));
    assert_eq!(exit, 0);
    assert_eq!(out["verdict"], "already-running");
    assert_eq!(out["reason"], "unproven-claim");
    assert_eq!(out["holder"], "worker:t-x");
    assert_eq!(holder_of(tmp.path(), "dispatch:x-1"), None);
}

#[test]
fn a_hold_dropped_before_launch_releases_both_keys() {
    // AC3: the gate refused after the guard passed; both keys go back.
    let tmp = tempfile::tempdir().unwrap();
    let (out, _) = reserve_and_hand_over(&request(
        tmp.path(),
        "spawn-cli:1",
        Some("spawn-handover:w"),
    ));
    assert_eq!(out["verdict"], "dispatchable");
    let claims = vec![
        ("dispatch:x-1".to_string(), "spawn-cli:1".to_string()),
        ("node:x-1".to_string(), "spawn-handover:w".to_string()),
    ];
    let hold = |claims, launched| SpawnHold {
        claims,
        root: Some(tmp.path().to_path_buf()),
        launched,
        node: "x-1".into(),
        phase: "execute".into(),
        message: String::new(),
        one_shot: false,
    };
    drop(hold(claims.clone(), true));
    assert!(holder_of(tmp.path(), "dispatch:x-1").is_some());
    drop(hold(claims, false));
    assert_eq!(holder_of(tmp.path(), "dispatch:x-1"), None);
    assert_eq!(holder_of(tmp.path(), "node:x-1"), None);
}

#[test]
fn the_refusal_line_keeps_reason_first_and_detail_last() {
    let live = json!({"verdict": "already-running", "reason": "live-claim",
                          "holder": "target-session:s1"});
    assert_eq!(
        refusal_line("x-1", &live),
        "node dispatch refused: node=x-1 verdict=already-running reason=live-claim \
             prior_holder=target-session:s1; no worker launched"
    );
    let row = json!({"verdict": "already-running", "reason": "worker-row",
                         "worker": "t-a (unmeasurable: x), t-b", "worker_unmeasured": true,
                         "detail": "it's held"});
    assert_eq!(
        refusal_line("x-1", &row),
        "node dispatch refused: node=x-1 verdict=already-running reason=worker-row \
             worker=t-a,t-b worker_unmeasured=true; no worker launched detail=\"it's held\""
    );
    let error = json!({"verdict": "error", "detail": "probe failed"});
    assert!(refusal_line("x-1", &error).contains(" reason=error; "));
}

#[test]
fn an_unreachable_primary_refuses_as_an_outage_not_a_corrupted_claim() {
    let dead = crate::store_remote::test_primary::dead();
    let shared = crate::claim_store::directory(None).unwrap();
    crate::claim_store::route_to_primary(Some((dead.clone(), shared)));
    let tmp = tempfile::tempdir().unwrap();
    let (out, exit) = decide(&request(tmp.path(), "spawn-cli:1", None));
    crate::claim_store::route_to_primary(None);
    assert_eq!(exit, 3, "{out}");
    assert_eq!(out["reason"], "claims-unavailable");
    let detail = out["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains(dead.url()) && detail.contains("store.remote_url"),
        "{detail}"
    );
    assert!(detail.contains("config unset store.remote_url"), "{detail}");
    assert!(refusal_line("x-1", &out).contains(" reason=claims-unavailable; "));
}

/// A busy machine loses graph writes. The grant is the spawner's own word.
#[test]
fn a_grant_outlives_a_graph_that_cannot_take_its_row() {
    let env = crate::law_match::scope_tests::DoorEnv::new();
    let home = crate::paths::AgentsHome::from_env();
    home.ensure_root().unwrap();
    crate::state::update_registry(&home.registry_json(), |registry| {
        registry.entries.push(crate::state::RegistryEntry {
            name: "grant-outlives".into(),
            harness: Some("claude".into()),
            harness_session_id: Some("s-grant-outlives".into()),
            ..Default::default()
        });
    })
    .unwrap();
    let broken = env.0.path().join("broken");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(broken.join("graph.db"), "not a database").unwrap();
    let hold = SpawnHold {
        claims: Vec::new(),
        root: None,
        launched: true,
        node: "x-aaaa".into(),
        phase: "execute".into(),
        message: "/fno:target x-aaaa".into(),
        one_shot: false,
    };
    open_session_row(&broken.join("graph.json"), &hold, "grant-outlives");
    let store = crate::trust_store::TrustStore::open_at(env.0.path()).unwrap();
    let harness = store.spawned("x-aaaa", "s-grant-outlives").unwrap();
    assert_eq!(harness.as_deref(), Some("claude"));
}
