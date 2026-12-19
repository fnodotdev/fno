use super::*;

#[test]
fn project_local_team_cost_cap_overrides_the_global_cap() {
    let temp = tempfile::tempdir().unwrap();
    let local_dir = temp.path().join(".fno");
    std::fs::create_dir_all(&local_dir).unwrap();
    std::fs::write(
        temp.path().join(".fno/config.toml"),
        "[budget.team]\ncost_cap_usd = 10.0\n",
    )
    .unwrap();
    let global = temp.path().join("global.toml");
    std::fs::write(&global, "[budget.team]\ncost_cap_usd = 3.0\n").unwrap();

    let inputs = resolve_review_inputs(temp.path(), None, None, None, Some(&global), None);
    assert_eq!(inputs.settings.team_cost_cap_usd, Some(Ok(10.0)));
    // The person gate rides this declaration (G3 is shrink-only): on a
    // stock install with review.human = always, human_required resolves
    // and the lane lights so the stock-install skip cannot bypass the
    // gate, while lane_configured stays keyed to the login/local lanes
    // (the self-review floor's stock-install predicate reads it).
    std::fs::write(
        temp.path().join(".fno/config.toml"),
        "[review]\nhuman = \"always\"\n",
    )
    .unwrap();
    let inputs = resolve_review_inputs(temp.path(), None, None, None, None, None);
    assert!(inputs.human_required, "always resolves human_required");
    assert!(!inputs.lane_configured);
    assert!(
        crate::pr_status::reviews::review_lane(temp.path(), 0, None),
        "review.human = always is a lane: the stock-install skip cannot bypass the gate"
    );
    // Explicit `ui` gates exactly like `always`: the person approval is
    // owed and the lane lights, while the absent key below keeps the
    // stock install on the no-person-gate side.
    std::fs::write(
        temp.path().join(".fno/config.toml"),
        "[review]\nhuman = \"ui\"\n",
    )
    .unwrap();
    let inputs = resolve_review_inputs(temp.path(), None, None, None, None, None);
    assert!(inputs.human_required, "ui resolves human_required");
    assert!(
        crate::pr_status::reviews::review_lane(temp.path(), 0, None),
        "review.human = ui is a lane: the stock-install skip cannot bypass the gate"
    );
    // And `never` keeps today's lane answer: the same stock install
    // without the key answers identically (the floor arm, not the gate).
    std::fs::write(
        temp.path().join(".fno/config.toml"),
        "[review]\nhuman = \"never\"\n",
    )
    .unwrap();
    let inputs = resolve_review_inputs(temp.path(), None, None, None, None, None);
    assert!(!inputs.human_required);
    let never_lane = crate::pr_status::reviews::review_lane(temp.path(), 0, None);
    std::fs::write(temp.path().join(".fno/config.toml"), "").unwrap();
    let inputs = resolve_review_inputs(temp.path(), None, None, None, None, None);
    assert!(!inputs.human_required);
    assert_eq!(
        never_lane,
        crate::pr_status::reviews::review_lane(temp.path(), 0, None),
        "never keeps today's lane answer on the same stock install"
    );
}
