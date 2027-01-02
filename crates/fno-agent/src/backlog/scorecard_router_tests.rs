use super::*;

fn cell(
    kind: &str,
    harness: &str,
    provider: &str,
    model: &str,
    nodes: u64,
    merged: u64,
    cost: Option<f64>,
) -> Value {
    // The same closed form slice 2 folds with, so the fixture bounds
    // read like production's.
    let (_rate, lo, hi) = crate::evals_trend::wilson_rate(nodes as usize, merged as usize);
    json!({
        "kind": kind,
        "harness": harness,
        "provider": provider,
        "model": model,
        "nodes": nodes,
        "merged": merged,
        "merged_ci95": [lo, hi],
        "cost_per_merged_usd": cost,
    })
}

fn row(name: &str, harness: &str, model: &str, vendor: &str) -> RowKey {
    RowKey {
        name: name.to_string(),
        harness: harness.to_string(),
        model_norm: crate::context_window::normalize_model(model),
        model_raw: model.to_string(),
        vendor: vendor.to_string(),
        frontier: ["opus", "fable", "gpt-5.6-sol", "gpt-6-astra"]
            .iter()
            .any(|p| model.starts_with(p)),
    }
}

/// The eve of the temporary seat law's lapse: the tests pin the day
/// so their law assertions never depend on when they run.
fn before_lapse() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 10, 22).unwrap()
}

fn incumbents(band: &str, lane: &str) -> BTreeMap<String, Option<String>> {
    BTreeMap::from([(band.to_string(), Some(lane.to_string()))])
}

#[test]
fn a_cheaper_close_candidate_proposes_with_the_accept_line() {
    // Incumbent sonnet: 40% merged, $10 per merged. Candidate glm flash:
    // 45% merged, $6 per merged - 40% cheaper, close enough to propose.
    let cells = vec![
        cell(
            "target/medium",
            "claude",
            "anthropic",
            "sonnet",
            20,
            8,
            Some(10.0),
        ),
        cell(
            "target/medium",
            "claude",
            "zai",
            "glm-5.3-flash",
            20,
            9,
            Some(6.0),
        ),
    ];
    let rows = vec![
        row("claude-sonnet", "claude", "sonnet", ""),
        row("zai-flash", "claude", "glm-5.3-flash[1m]", "zai"),
    ];
    let out = propose_with(
        &cells,
        "target",
        &rows,
        &incumbents("medium", "claude-sonnet"),
        before_lapse(),
    );
    let props = out["proposals"].as_array().unwrap();
    let p = props
        .iter()
        .find(|p| p["lane"] == json!("zai-flash"))
        .unwrap();
    assert_eq!(p["verdict"], json!("propose"), "{p}");
    // The accept line names the candidate row first: the lanes array
    // opens with the trial lane, single-quoted shell-side.
    let line = p["accept_line"].as_str().unwrap();
    assert!(line.contains("'[\"zai-flash"), "{line}");
    assert!(line.contains("on_exhausted degrade"), "{line}");
    assert!(p["climb_cmd"].as_str().unwrap().contains("--climb"));
    // On the pinned day the temporary seat law is live, so a glm proposal
    // names it. The assertion reads the same pinned day, never the clock.
    let laws: Vec<&str> = p["laws"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["contradicted"] == json!(true))
        .filter_map(|l| l["id"].as_str())
        .collect();
    assert!(laws.contains(&"d-e38d92cc"), "{laws:?}");
}

#[test]
fn a_pricier_candidate_holds_and_the_blueprint_stage_never_sees_glm() {
    // Incumbent sonnet $10; the glm candidate is only 10% cheaper: hold.
    let target_cells = vec![
        cell(
            "target/medium",
            "claude",
            "anthropic",
            "sonnet",
            20,
            8,
            Some(10.0),
        ),
        cell(
            "target/medium",
            "claude",
            "zai",
            "glm-5.3-flash",
            20,
            8,
            Some(9.0),
        ),
    ];
    let rows = vec![
        row("claude-sonnet", "claude", "sonnet", ""),
        row("zai-flash", "claude", "glm-5.3-flash[1m]", "zai"),
    ];
    let out = propose_with(
        &target_cells,
        "target",
        &rows,
        &incumbents("medium", "claude-sonnet"),
        before_lapse(),
    );
    let p = out["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["lane"] == json!("zai-flash"))
        .unwrap();
    assert_eq!(p["verdict"], json!("hold"), "{p}");

    // The same cheaper glm cell under the blueprint stage never becomes
    // a candidate: the d-7b9e5ce4 list bars glm there.
    let bp_cells = vec![
        cell(
            "blueprint/medium",
            "claude",
            "anthropic",
            "claude-opus-5-5",
            20,
            8,
            Some(10.0),
        ),
        cell(
            "blueprint/medium",
            "claude",
            "zai",
            "glm-5.3-flash",
            20,
            9,
            Some(1.0),
        ),
    ];
    let bp_rows = vec![
        row("claude-opus-5-5", "claude", "claude-opus-5-5", ""),
        row("zai-flash", "claude", "glm-5.3-flash[1m]", "zai"),
    ];
    let out = propose_with(
        &bp_cells,
        "blueprint",
        &bp_rows,
        &incumbents("medium", "claude-opus-5-5"),
        before_lapse(),
    );
    let props = out["proposals"].as_array().unwrap();
    assert!(
        props.iter().all(|p| p["lane"] != json!("zai-flash")),
        "{props:?}"
    );
    assert_eq!(props.len(), 0, "{props:?}");
}

#[test]
fn the_spawn_line_names_only_flags_the_spawn_door_accepts() {
    // route_seam refuses --route on a non-claude harness and
    // resolve_target refuses a lane that declares no route, so a bare
    // row prints the --model= form and only a vendor-backed row prints
    // --route. The door has no -m or -c flag.
    let bare = row("codex-luna", "codex", "gpt-6-luna", "");
    let line = spawn_line(&bare);
    assert!(
        line.contains("-H codex --model=gpt-6-luna --cwd <repo>"),
        "{line}"
    );
    assert!(!line.contains("--route"), "{line}");
    assert!(!line.contains(" -m "), "{line}");
    assert!(!line.contains(" -c "), "{line}");

    let unrouted_claude = row("claude-sonnet-5-5", "claude", "claude-sonnet-5-5", "");
    let line = spawn_line(&unrouted_claude);
    assert!(
        line.contains("-H claude --model=claude-sonnet-5-5 --cwd <repo>"),
        "{line}"
    );
    assert!(!line.contains("--route"), "{line}");

    let routed = row("zai-flash", "claude", "glm-5.3-flash[1m]", "zai");
    let line = spawn_line(&routed);
    assert!(
        line.contains("-H claude --route zai-flash --cwd <repo>"),
        "{line}"
    );
    assert!(!line.contains(" -c "), "{line}");
}
