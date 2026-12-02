use super::*;

/// Oracle: the deleted Python unfinished-work and stale-escalate lanes.
const GOLDEN: &str = include_str!("../../../tests/golden/watchdog/unfinished.json");

#[test]
fn classify_and_renders_match_the_python_leg() {
    let golden: Value = serde_json::from_str(GOLDEN).unwrap();
    for case in golden["classify"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let obs: Observations = serde_json::from_value(case["observations"].clone()).unwrap();
        let snapshot = classify(&obs);
        assert_eq!(
            snapshot_payload(&snapshot).to_string(),
            case["payload"].to_string(),
            "{name}: payload"
        );
        assert_eq!(snapshot_digest(&snapshot), case["digest"], "{name}: digest");
        assert_eq!(
            snapshot_signature(&snapshot),
            case["signature"],
            "{name}: signature"
        );
        let identities: Vec<String> = unique_findings(&snapshot.findings)
            .iter()
            .map(|f| finding_identity(f))
            .collect();
        let key = dedupe_key(&identities);
        assert_eq!(key, case["key"], "{name}: key");
        if !snapshot.findings.is_empty() {
            let unknown: Vec<String> =
                serde_json::from_value(case["unknown_dimensions"].clone()).unwrap();
            assert_eq!(
                question_text(&snapshot.findings, &key, &unknown),
                case["question"],
                "{name}: question"
            );
            assert_eq!(ask_line(&snapshot.findings), case["ask"], "{name}: ask");
        }
    }
}
