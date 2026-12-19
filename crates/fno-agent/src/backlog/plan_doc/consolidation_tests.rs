use super::*;

fn fm(block: &str) -> String {
    format!("---\nstatus: ready\n{block}\n---\nbody\n")
}

#[test]
fn shape_defects_and_the_live_number_ack_read_in_channel_words() {
    let none = |_: &str| -> Result<Value, String> { unreachable!() };
    assert_eq!(
        check("no fence", None, &none),
        ["U\tno closed --- frontmatter block"]
    );
    assert!(check(&fm("consolidation: x"), None, &none)[0]
        .starts_with("E\tconsolidation: must be a block of keys"));
    let lines = check(&fm("consolidation:\n  outcome: merge"), None, &none);
    assert!(
        lines[0].contains("consolidation outcome `merge` is not in the enum"),
        "{lines:?}"
    );
    let lines = check(
        &fm("consolidation:\n  outcome: absorb\n  absorbed: []"),
        None,
        &none,
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("outcome is absorb but the absorbed: list is empty")),
        "{lines:?}"
    );
    let lines = check(
        &fm("consolidation:\n  outcome: proceed_alone\n  outcome: absorb"),
        None,
        &none,
    );
    assert!(
        lines[0].contains("more than one `outcome:` line"),
        "{lines:?}"
    );
    // A D-number ack matches the live ruling through the row's number
    // field; an unacknowledged ruling still reads missing. The same
    // run drives the schema door's widened decision_id shape end to
    // end, so one test owns both facets.
    use serde_json::json;
    let row = |did: &str, number: &str| {
        json!({
            "decision_id": did, "number": number, "lifecycle": "live",
            "decision": "one ruling", "ts": "2026-11-18T00:00:00Z"
        })
    };
    let block = "consolidation:\n  outcome: proceed_alone\n  decisions_acknowledged:\n    - decision_id: D3478\n      reason: shapes the work; does not close it";
    let answer = json!({"decisions": [row("d-abc12345", "D3478")], "damaged": 0});
    let lines = check(
        &fm(block),
        Some("x-1234abcd"),
        &|_: &str| Ok(answer.clone()),
    );
    assert!(
        lines.iter().all(|l| !l.starts_with("M\t")),
        "the number ack matched nothing: {lines:?}"
    );
    let other = json!({"decisions": [row("d-fff98765", "D3500")], "damaged": 0});
    let lines = check(&fm(block), Some("x-1234abcd"), &|_: &str| Ok(other.clone()));
    assert!(
        lines.iter().any(|l| l.starts_with("M\t")),
        "an unacknowledged ruling read acknowledged: {lines:?}"
    );
}
