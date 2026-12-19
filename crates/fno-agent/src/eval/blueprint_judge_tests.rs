use super::*;

#[test]
fn run_judge_refuses_bad_invocations() {
    assert_eq!(run_judge(&["--bogus".to_string()]), 2);
    assert_eq!(run_judge(&[]), 2);
}

#[test]
fn a_fail_quoting_invented_text_is_not_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let lenses = (
        String::new(),
        HashMap::from([("epic_fit".to_string(), "argue from the source".to_string())]),
    );
    let bundle = "a done sibling already ships Board queue for undriven PRs";
    let reply = "made up\nEVIDENCE: \"a wholly invented line that proves it\"\nVERDICT: fail";
    let spawn = move |_name: &str, _: &str, _: &Path, _: u64, _: &ReaderRoute| {
        Ok((0, reply.to_string(), String::new()))
    };
    let (verdict, reason) = judge_plan(
        "a plan",
        "",
        "epic_fit",
        dir.path(),
        &lenses,
        Some(bundle),
        READER_TIMEOUT_SECS,
        &ReaderRoute::pinned("claude", JUDGE_MODEL),
        &spawn,
    );
    assert_eq!(verdict, None);
    assert!(reason.starts_with("unverified evidence: "));
}

#[test]
fn a_feature_node_gets_twelve_rows_and_a_fault_leaves_a_gap() {
    let dir = tempfile::tempdir().unwrap();
    let mut feature = serde_json::Map::new();
    feature.insert("id".to_string(), Value::String("x-f1".to_string()));
    feature.insert("type".to_string(), Value::String("feature".to_string()));
    let entries = vec![Value::Object(feature)];
    let spawn = |name: &str, _: &str, _: &Path, _: u64, _: &ReaderRoute| {
        if name.ends_with("persona") {
            Err("spawn went sideways".to_string())
        } else {
            Ok((0, "VERDICT: pass".to_string(), String::new()))
        }
    };
    let lenses = (
        String::new(),
        JUDGE_DIMENSIONS
            .iter()
            .map(|d| (d.to_string(), "grade it".to_string()))
            .collect(),
    );
    let (kind, rows, _) = judge_rows_in(
        &entries,
        "a plan",
        Some("x-f1"),
        dir.path(),
        &lenses,
        &spawn,
        600,
        None,
    );
    assert_eq!(kind, "feature");
    assert_eq!(rows.len(), 12, "{rows:?}");
    assert!(rows.iter().all(|r| r["secs"].is_u64()));
    let persona = rows
        .iter()
        .find(|r| r["dimension"] == "persona")
        .expect("persona row");
    assert!(persona["verdict"].is_null());
    assert!(persona["reason"]
        .as_str()
        .unwrap()
        .contains("went sideways"));
    let others: Vec<&Value> = rows
        .iter()
        .filter(|r| r["dimension"] != "persona")
        .collect();
    // A row is a pass or a named gap (this fixture carries no PRODUCT.md
    // and no epic/vision/citations, so the source readers gap out).
    for r in others {
        let verdict = r["verdict"].as_str();
        assert!(
            verdict == Some("pass")
                || (verdict.is_none()
                    && r["reason"].as_str().is_some_and(|s| s.ends_with(" source"))),
            "{r}"
        );
    }
}
