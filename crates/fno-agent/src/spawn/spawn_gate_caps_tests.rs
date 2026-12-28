use super::*;

fn rows_for_probe() -> Vec<Value> {
    let mut rows = vec![
        json!({"name": "fleet-rows", "measured": "1", "threshold": "32", "verdict": "pass", "key": "agents.max_live"}),
        json!({"name": "provider-lane", "measured": "0 (zai)", "threshold": "2", "verdict": "pass", "key": "agents.provider_limits.zai.lanes"}),
        json!({"name": "provider-lane", "measured": "7 (anthropic)", "threshold": "uncapped", "verdict": "pass", "key": "agents.provider_limits.anthropic.lanes"}),
        count_row("territory", "19 (team-x)".into(), 20, TERRITORY_KEY.into()),
        count_row(
            "blueprint",
            "5".into(),
            5,
            "agents.profiles.blueprint.max_live".into(),
        ),
    ];
    annotate(&mut rows);
    rows
}

fn accepted(headroom: u64, rows: Vec<Value>) -> Value {
    json!({"verdict": "accepted", "headroom": headroom, "binding": binding_of(&rows), "rows": rows})
}

#[test]
fn only_the_fleet_row_binds_so_a_scoped_cap_never_answers_for_all() {
    let binding = binding_of(&rows_for_probe());
    assert_eq!(binding["key"], "agents.max_live");
    assert_eq!(binding["headroom"], 31);
}

#[test]
fn a_full_territory_and_two_zai_lanes_leave_the_count_at_31() {
    let mut rows = rows_for_probe();
    rows.retain(|r| r["name"] != "territory");
    let mut full = count_row("territory", "20 (team-x)".into(), 20, TERRITORY_KEY.into());
    full["scope"] = json!("team-x");
    rows.push(full);
    annotate(&mut rows);
    let out = human(&accepted(31, rows));
    let mut lines = out.lines();
    assert_eq!(
        lines.next(),
        Some("31 more workers can start now; agents.max_live = 32 limits that (1 running).")
    );
    assert_eq!(
        lines.next(),
        Some("Fewer for some: zai 2 (agents.provider_limits.zai.lanes), blueprint 0 (agents.profiles.blueprint.max_live), team-x 0 (agents.max_live_per_territory).")
    );
    assert!(out.contains("agents.max_live = 32  used 1  left 31"));
    assert_eq!(out.lines().last(), Some(FREEZE_NOTE));
}

#[test]
fn a_cpu_hold_is_named_in_place_of_max_live() {
    let mut answer = accepted(0, rows_for_probe());
    answer["headroom_note"] = json!("cpu admission hold, headroom capped at 0");
    let first = human(&answer)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string();
    assert_eq!(
        first,
        "0 more workers can start now: cpu admission hold, headroom capped at 0."
    );
}

#[test]
fn an_unreadable_territory_never_nulls_the_binding() {
    let mut rows = rows_for_probe();
    rows.retain(|r| r["name"] != "territory");
    rows.push(json!({"name": "territory", "measured": "unknown", "threshold": "20", "verdict": "unknown", "key": TERRITORY_KEY, "scope": "territories"}));
    annotate(&mut rows);
    assert_eq!(binding_of(&rows)["key"], "agents.max_live");
}

#[test]
fn a_machine_gate_refusal_leads_the_sentence() {
    let answer = json!({
        "verdict": "refused", "reason": "ram_floor", "message": "available RAM 1.0GB is below the floor",
        "rows": [{"name": "ram-floor", "threshold": "4.0GB", "verdict": "refuse", "key": "agents.min_free_gb"}],
    });
    assert!(human(&answer).starts_with(
        "No more workers can start now: the machine gate refuses: available RAM 1.0GB is below the floor, limited by agents.min_free_gb = 4.0GB."
    ));
}
