use super::*;

fn argv(tokens: &[&str]) -> Vec<String> {
    tokens.iter().map(|t| t.to_string()).collect()
}

#[test]
fn codex_config_model_reads_the_top_level_key_only() {
    let text = "model = \"gpt-6.3-astra\"\n[profiles.fast]\nmodel = \"gpt-mini\"\n";
    assert_eq!(codex_config_model(text).as_deref(), Some("gpt-6.3-astra"));
    assert_eq!(codex_config_model("[profiles.fast]\nmodel = \"x\"\n"), None);
}

#[test]
fn argv_pin_names_the_model_with_its_compose_tier() {
    let pinned = resolve(
        "codex",
        &argv(&["-c", "model=\"gpt-x\""]),
        None,
        Path::new("/tmp"),
        Some("agents.leads.default"),
    );
    assert_eq!(pinned.model.as_deref(), Some("gpt-x"));
    assert_eq!(pinned.basis, "agents.leads.default");
    let typed = resolve(
        "gemini",
        &argv(&["--model", "g-1"]),
        None,
        Path::new("/tmp"),
        None,
    );
    assert_eq!(
        (typed.model.as_deref(), typed.basis.as_str()),
        (Some("g-1"), "requested")
    );
}

#[test]
fn stamp_keeps_a_value_the_lane_already_wrote() {
    let mut obj = Map::new();
    obj.insert("model".into(), Value::String("lane".into()));
    ReceiptModel {
        model: Some("other".into()),
        basis: "requested".into(),
    }
    .stamp(&mut obj);
    assert_eq!(
        Value::Object(obj).to_string(),
        r#"{"model":"lane","model_basis":"requested"}"#
    );
}

#[test]
fn stamp_line_appends_to_a_lane_receipt_and_skips_a_named_basis() {
    let m = ReceiptModel {
        model: Some("gpt-x".into()),
        basis: "harness-config".into(),
    };
    assert_eq!(
        m.stamp_line("{\"name\": \"w\", \"status\": \"live\"}\n"),
        "{\"name\": \"w\", \"status\": \"live\", \"model\": \"gpt-x\", \"model_basis\": \"harness-config\"}\n"
    );
    let named = "{\"name\": \"w\", \"model_basis\": \"route\"}";
    assert_eq!(m.stamp_line(named), named);
    assert_eq!(m.stamp_line("a model reply"), "a model reply");
}

#[test]
fn stamp_line_names_a_lane_default_the_config_answered() {
    let m = ReceiptModel {
        model: Some("opus".into()),
        basis: "harness-config".into(),
    };
    assert_eq!(
        m.stamp_line("{\"harness\": \"claude\", \"model_basis\": \"lane-default\", \"status\": \"live\"}\n"),
        "{\"harness\": \"claude\", \"model\": \"opus\", \"model_basis\": \"harness-config\", \"status\": \"live\"}\n"
    );
}
