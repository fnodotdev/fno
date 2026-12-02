use super::*;

#[test]
fn an_external_bind_records_the_pr_on_the_named_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let fake = crate::tracker::FakeTracker(&["o/r#1"]);
    let url = "https://github.com/o/r/pull/7";
    let (code, out, _) = bind_external(
        &serde_json::json!({"url": url, "node": "o/r#1"}),
        &fake,
        dir.path(),
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("\"outcome\":\"bound\""), "{out}");
    let got = crate::tracker::sidecar::load(dir.path(), "o/r#1").unwrap();
    assert_eq!(got["pr_number"], serde_json::json!(7));
    assert_eq!(got["pr_url"], serde_json::json!(url));

    let (code, out, _) = bind_external(&serde_json::json!({"url": url}), &fake, dir.path());
    assert_eq!(code, 1);
    assert!(
        out.contains("\"refused\"") && out.contains("--node"),
        "{out}"
    );
}

#[test]
fn a_graph_conflict_retries_the_bind_and_a_plain_error_stops_at_once() {
    // Two conflicts, then the write lands on the third try.
    let mut tries = 0;
    let got = retry_on_conflict(BIND_ATTEMPTS, || {
        tries += 1;
        if tries < 3 {
            Err(StoreError::Conflict)
        } else {
            Ok(tries)
        }
    });
    assert!(matches!(got, Ok(3)), "landed on try {tries}");

    // A store that keeps moving gives up after the bounded tries, naming it.
    let mut tries = 0;
    let got: Result<(), StoreError> = retry_on_conflict(BIND_ATTEMPTS, || {
        tries += 1;
        Err(StoreError::Conflict)
    });
    assert!(matches!(got, Err(StoreError::Conflict)));
    assert_eq!(tries, BIND_ATTEMPTS);

    // A refusal that is not a conflict is final on the first try.
    let mut tries = 0;
    let got: Result<(), StoreError> = retry_on_conflict(BIND_ATTEMPTS, || {
        tries += 1;
        Err(StoreError::Invalid("no".into()))
    });
    assert!(matches!(got, Err(StoreError::Invalid(_))));
    assert_eq!(tries, 1);
}
