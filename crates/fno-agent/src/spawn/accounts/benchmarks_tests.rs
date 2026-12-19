use super::*;

fn tiers(rows: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
    rows.iter()
        .map(|(b, names)| (b.to_string(), names.iter().map(|n| n.to_string()).collect()))
        .collect()
}

#[test]
fn a_planted_dead_id_is_flagged_by_name_and_the_shipped_table_is_green() {
    let (shipped, reach) = route_gather::load_model_tiers();
    let planted = tiers(&[("high", &["claude-opus", "gpt-dead-9.9"])]);
    assert_eq!(unreachable_tier_ids(&planted, &reach), ["gpt-dead-9.9"]);
    assert!(unreachable_tier_ids(&shipped, &reach).is_empty());
    assert!(empty_bands(&["claude", "codex"], &shipped, &reach).is_empty());
}

#[test]
fn a_band_a_harness_cannot_serve_is_reported() {
    let (_, reach) = route_gather::load_model_tiers();
    let planted = tiers(&[("max", &["codex-sol"]), ("low", &["claude-haiku"])]);
    let holes = empty_bands(&["claude", "codex"], &planted, &reach);
    assert_eq!(holes["claude"], ["max"]);
    assert_eq!(holes["codex"], ["low"]);
}

#[test]
fn refresh_writes_the_snapshot_whole_or_fails_loud_and_leaves_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("cache/benchmarks.json");
    let now = chrono::DateTime::parse_from_rfc3339("2026-10-24T04:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let answer = |status: u16, body: &'static str| {
        move |config: &str| -> Result<(u16, String), ()> {
            assert!(config.contains("Authorization: Bearer k"));
            assert!(config.contains("?task_type=coding"));
            Ok((status, body.to_string()))
        }
    };
    let fails = [
        (answer(429, "{}"), "rate limit (HTTP 429)"),
        (answer(500, "{}"), "fetch failed: HTTP 500"),
        (answer(200, "not json"), "was not JSON"),
        (
            answer(200, r#"{"models": [{"id": ""}]}"#),
            "zero usable models",
        ),
    ];
    for (http, want) in fails {
        let err = refresh("k", &dest, now, &http).unwrap_err();
        assert!(err.contains(want), "{err}");
        assert!(!dest.exists(), "a failed refresh left {}", dest.display());
    }
    let dead = |_: &str| -> Result<(u16, String), ()> { Err(()) };
    assert!(refresh("k", &dest, now, &dead)
        .unwrap_err()
        .contains("did not complete"));

    let ok = answer(
        200,
        r#"[{"model": "claude-opus", "percentile": 96}, "junk"]"#,
    );
    assert_eq!(refresh("k", &dest, now, &ok).unwrap(), 1);
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&dest).unwrap()).unwrap();
    assert_eq!(written["fetched_at"], "2026-10-24T04:00:00+00:00");
    assert_eq!(
        written["models"],
        json!([{"name": "claude-opus", "coding_percentile": 96}])
    );
    let leftovers = std::fs::read_dir(dest.parent().unwrap()).unwrap().count();
    assert_eq!(leftovers, 1, "the atomic write left a temp file");
}
