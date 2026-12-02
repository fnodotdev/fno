use super::*;

fn law(id: &str, scope: Option<&str>, subject: &str, text: &str) -> Value {
    let mut row = json!({
        "_event_type": "operator_decision", "decision_id": id, "subject": subject,
        "decision": text, "authority_source": "operator",
        "strength": "warn", "ts": "2026-09-01T00:00:00Z"
    });
    if let Some(s) = scope {
        if let Some(map) = row.as_object_mut() {
            map.insert("scope".into(), json!(s));
        }
    }
    row
}

#[test]
fn rescope_data_amends_reach_and_refuses_the_rest() {
    let op = Caller::as_authority("operator");
    let rows = vec![law(
        "d-aaaa0001",
        Some("project:demo"),
        "quiet-hours",
        "No pushes at night",
    )];
    let data = rescope_data("d-aaaa0001", "global", &rows, &op).expect("rescopes");
    assert_eq!(data.get(de::TARGET), Some(&json!("d-aaaa0001")));
    assert_eq!(data.get(de::REACH), Some(&json!("global")));
    assert_eq!(data.get(de::PRIOR_REACH), Some(&json!("project:demo")));

    // A bad reach value refuses before any lookup.
    let refusal = rescope_data("d-aaaa0001", "internal", &rows, &op).expect_err("bad reach");
    assert!(refusal.to_string().contains("reach must be"), "{refusal}");
    let refusal = rescope_data("d-aaaa0001", "project:", &rows, &op).expect_err("empty slug");
    assert!(refusal.to_string().contains("reach must be"), "{refusal}");

    let refusal = rescope_data("nope", "global", &rows, &op).expect_err("none");
    assert!(
        refusal.to_string().contains("no live decision matches"),
        "{refusal}"
    );

    // Two live laws under one subject refuse until one is named by id.
    let rows = vec![
        law("d-aaaa0001", None, "quiet-hours", "No pushes at night"),
        law("d-bbbb0002", None, "quiet-hours", "No deploys either"),
    ];
    let refusal = rescope_data("quiet-hours", "global", &rows, &op).expect_err("ambiguous");
    assert!(
        refusal.to_string().contains("rescope one by id"),
        "{refusal}"
    );
}

#[test]
fn rescoping_needs_the_operators_yes() {
    let chat = Caller::as_authority("chat_attested");
    let agent = Caller::as_authority("agent");
    let rows = vec![law("d-aaaa0001", None, "quiet-hours", "No pushes at night")];
    for caller in [&chat, &agent] {
        let refusal =
            rescope_data("d-aaaa0001", "global", &rows, caller).expect_err("not the user's yes");
        assert!(
            refusal.to_string().contains("needs superuser authority"),
            "{refusal}"
        );
    }
}

#[test]
fn proposal_proposes_from_text_evidence_and_keeps_explicit_rows() {
    let rows = vec![
        law(
            "d-aaaa0001",
            Some("project:fno"),
            "review-gate",
            "Two review rounds",
        ),
        law("d-bbbb0002", None, "dispatch-rules", "How workers dispatch"),
        law(
            "d-cccc0003",
            None,
            "fnh-installer",
            "The fnh installer layout",
        ),
        law(
            "d-dddd0004",
            None,
            "reading-list",
            "Every session reads the board",
        ),
        law("d-eeee0005", None, "quiet-hours", "No pushes at night"),
    ];
    let lines = proposal_lines(&rows);
    let get = |id: &str| lines.iter().find(|l| l.id == id).expect("line");
    assert_eq!(get("d-aaaa0001").proposed, "project:fno");
    assert_eq!(get("d-aaaa0001").reason, "already explicit");
    assert_eq!(get("d-bbbb0002").proposed, "global");
    assert_eq!(get("d-cccc0003").proposed, "project:fnh");
    assert_eq!(get("d-dddd0004").proposed, "global");
    assert_eq!(get("d-eeee0005").proposed, "project:fno");
}
