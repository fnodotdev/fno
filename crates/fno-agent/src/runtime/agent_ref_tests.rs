use super::*;
use crate::AgentStatus;

fn entry(name: &str, session: &str, extra: serde_json::Value) -> RegistryEntry {
    let mut row = serde_json::json!({
        "name": name,
        "cwd": "/tmp",
        "status": "live",
        "created_at": "2026-10-04T00:00:00Z",
        "harness": "claude",
        "harness_session_id": session,
    });
    for (key, value) in extra.as_object().unwrap() {
        row[key] = value.clone();
    }
    serde_json::from_value(row).unwrap()
}

#[test]
fn the_identity_tiers_resolve_and_refuse() {
    // Key::Id answers identity only: a row NAMED like another row's id
    // never answers, and a predecessor session id still finds the row
    // that succeeded it.
    let rows = vec![
        entry("lead", "sess-1", serde_json::json!({"fno_id": "f-1"})),
        entry("f-1", "sess-2", serde_json::json!({})),
        entry(
            "successor",
            "sess-3",
            serde_json::json!({"predecessor_session_ids": ["sess-0"]}),
        ),
    ];
    let got = resolve(&rows, Key::Id("f-1"), |_| true);
    assert!(matches!(got, Join::One(row) if std::ptr::eq(row, &rows[0])));
    assert!(matches!(
        resolve(&rows, Key::Id("sess-0"), |_| true),
        Join::One(row) if std::ptr::eq(row, &rows[2])
    ));
    assert!(matches!(
        resolve(&rows, Key::Id("nobody"), |_| true),
        Join::None
    ));
    // Key::Name is an edge input: the label, an alias, and the 8-hex
    // short id answer; a second match refuses rather than guessing.
    let labeled = vec![entry(
        "new",
        "sess-1",
        serde_json::json!({"aliases": ["old"], "short_id": "abcd1234"}),
    )];
    assert!(matches!(
        resolve(&labeled, Key::Name("old"), |_| true),
        Join::One(_)
    ));
    assert!(matches!(
        resolve(&labeled, Key::Name("abcd1234"), |_| true),
        Join::One(_)
    ));
    let twins = vec![
        entry("dupe", "sess-1", serde_json::json!({})),
        entry("dupe", "sess-2", serde_json::json!({"status": "exited"})),
    ];
    assert!(matches!(
        resolve(&twins, Key::Name("dupe"), |_| true),
        Join::Ambiguous
    ));
    let got = resolve(&twins, Key::Name("dupe"), |row| {
        row.status != AgentStatus::Exited
    });
    assert!(matches!(got, Join::One(row) if row.harness_session_id.as_deref() == Some("sess-1")));
    // An untagged address resolves across the tiers and refuses a
    // cross-tier second match.
    let one = vec![entry("lead", "sess-1", serde_json::json!({}))];
    assert!(matches!(
        resolve_address(&one, "sess-1", |_| true),
        Join::One(_)
    ));
    assert!(matches!(
        resolve_address(&one, "lead", |_| true),
        Join::One(_)
    ));
    let twin = vec![
        entry("x", "sess-1", serde_json::json!({})),
        entry("y", "x", serde_json::json!({})),
    ];
    assert!(matches!(
        resolve_address(&twin, "x", |_| true),
        Join::Ambiguous
    ));
}
