use super::*;

fn rows_for_probe() -> Vec<Value> {
    let mut rows = vec![
        json!({"name": "fleet-rows", "measured": "3", "threshold": "32", "verdict": "pass", "key": "agents.max_live"}),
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

#[test]
fn the_binding_cap_is_the_row_with_the_least_room_and_skips_blueprint() {
    let binding = binding_of(&rows_for_probe());
    assert_eq!(binding["key"], TERRITORY_KEY);
    assert_eq!(binding["headroom"], 1);
}

#[test]
fn an_unreadable_territory_never_nulls_the_binding() {
    let mut rows = rows_for_probe();
    rows.retain(|r| r["name"] != "territory");
    rows.push(json!({"name": "territory", "measured": "unknown", "threshold": "20", "verdict": "unknown", "key": TERRITORY_KEY}));
    annotate(&mut rows);
    assert_eq!(binding_of(&rows)["key"], "agents.provider_limits.zai.lanes");
}

#[test]
fn the_human_read_opens_with_the_sentence_and_ends_with_the_freeze_note() {
    let mut answer = json!({"verdict": "accepted", "headroom": 29, "rows": rows_for_probe()});
    answer["binding"] = binding_of(&rows_for_probe());
    let out = human(&answer);
    let mut lines = out.lines();
    assert_eq!(
        lines.next(),
        Some("1 more worker can start now; agents.max_live_per_territory = 20 limits that (measured 19 (team-x)).")
    );
    assert!(out.contains("agents.max_live = 32  used 3  left 29"));
    assert_eq!(out.lines().last(), Some(FREEZE_NOTE));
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
