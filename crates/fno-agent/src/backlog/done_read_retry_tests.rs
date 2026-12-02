use super::*;

#[test]
fn a_burst_404_retries_before_the_ref_is_refused() {
    let calls = std::cell::Cell::new(0);
    let query = |_n: i64, _: Option<&str>, _: Option<&str>| {
        calls.set(calls.get() + 1);
        if calls.get() == 1 {
            return Err(PrReadError::new("gh: Not Found (HTTP 404)", ""));
        }
        Ok(("MERGED".to_string(), None))
    };
    let refs = vec![(7, Some("https://github.com/o/r/pull/7".to_string()))];
    let ev = resolve_merge_evidence_with(&refs, None, &query);
    assert_eq!(ev.outcome, Outcome::Merged);
    assert_eq!(calls.get(), 2);
}

#[test]
fn a_404_that_persists_still_refuses_after_the_retries() {
    let calls = std::cell::Cell::new(0);
    let query = |_n: i64, _: Option<&str>, _: Option<&str>| {
        calls.set(calls.get() + 1);
        Err(PrReadError::new("gh: Not Found (HTTP 404)", ""))
    };
    let refs = vec![(7, Some("https://github.com/o/r/pull/7".to_string()))];
    let ev = resolve_merge_evidence_with(&refs, None, &query);
    assert_eq!(ev.outcome, Outcome::Refused);
    assert_eq!(calls.get(), 1 + NOT_FOUND_RETRIES as i32);
}
