use super::*;

#[test]
fn github_failing_retries_github_refusing_does_not() {
    assert!(transient("gh: Server Error (HTTP 502)"));
    assert!(transient("gh: Gateway Timeout (HTTP 504)"));
    assert!(transient("gh: API rate limit exceeded (HTTP 429)"));
    assert!(transient("dial tcp: lookup github.com: no such host"));
    assert!(transient("read: connection reset by peer"));
    assert!(transient("(HTTP 403) then later (HTTP 502)"));
    assert!(!transient(
        "gh: Resource not accessible by integration (HTTP 403)"
    ));
    assert!(!transient("gh: Not Found (HTTP 404)"));
    assert!(!transient("(HTTP 404) and (HTTP 422)"));
    assert!(!transient(
        "To get started with GitHub CLI, please run:  gh auth login"
    ));
}

#[test]
fn a_flaky_read_recovers_within_the_budget() {
    let mut calls = 0u32;
    let mut waits: Vec<u64> = Vec::new();
    let sleep = &mut |secs: u64| waits.push(secs);
    let got = retried_read(
        3,
        1,
        sleep,
        || {
            calls += 1;
            if calls < 3 {
                Err(calls)
            } else {
                Ok("read")
            }
        },
        |err| *err > 0,
    );
    assert_eq!(got, Ok("read"));
    assert_eq!(calls, 3);
    assert_eq!(waits, vec![1, 2]);
}

#[test]
fn an_exhausted_read_returns_the_last_error() {
    let mut calls = 0u32;
    let sleep = &mut |_secs: u64| {};
    let got: Result<(), u32> = retried_read(
        2,
        0,
        sleep,
        || {
            calls += 1;
            Err(calls)
        },
        |err| *err > 0,
    );
    assert_eq!(got, Err(2));
    assert_eq!(calls, 2);
}

#[test]
fn a_refused_read_gives_up_at_once() {
    let mut calls = 0u32;
    let sleep = &mut |_secs: u64| {};
    let got: Result<(), u32> = retried_read(
        5,
        0,
        sleep,
        || {
            calls += 1;
            Err(0)
        },
        |err| *err > 0,
    );
    assert_eq!(got, Err(0));
    assert_eq!(calls, 1);
}

#[test]
fn zero_attempts_still_reads_once() {
    let mut calls = 0u32;
    let sleep = &mut |_secs: u64| {};
    let got: Result<(), u32> = retried_read(
        0,
        0,
        sleep,
        || {
            calls += 1;
            Err(7)
        },
        |_| true,
    );
    assert_eq!(got, Err(7));
    assert_eq!(calls, 1);
}
