use super::*;
use std::cell::Cell;
use std::rc::Rc;

/// The shape measured on this machine, verbatim.
const ANSWER: &str = r#"{"hosts":{"github.com":[{"state":"success","active":true,"host":"github.com","login":"bllshttng","tokenSource":"keyring"}]}}"#;
/// The failing-token shape measured: state error, empty login.
const FAILED: &str = r#"{"hosts":{"github.com":[{"state":"error","error":"non-200 OK status code: 401 Unauthorized","active":true,"host":"github.com","login":"","tokenSource":"GH_TOKEN"}]}}"#;

#[test]
fn two_reads_inside_the_ttl_spawn_gh_once() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("github-login.json");
    let spawns = Rc::new(Cell::new(0));
    let counter = Rc::clone(&spawns);
    let first = current_with(&cache, 1_000, false, move || {
        counter.set(counter.get() + 1);
        parse_hosts(ANSWER)
    });
    assert_eq!(first.as_deref(), Some("bllshttng"), "parsed and lowercased");
    let counter = Rc::clone(&spawns);
    let second = current_with(&cache, 2_000, false, move || {
        counter.set(counter.get() + 1);
        parse_hosts(ANSWER)
    });
    assert_eq!(second.as_deref(), Some("bllshttng"));
    assert_eq!(spawns.get(), 1, "the second read must ride the cache");
    assert!(cache.exists());
}

#[test]
fn a_failed_read_is_cached_and_an_env_token_skips_the_probe() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("github-login.json");
    let spawns = Rc::new(Cell::new(0));
    let counter = Rc::clone(&spawns);
    let first = current_with(&cache, 1_000, false, move || {
        counter.set(counter.get() + 1);
        parse_hosts(FAILED)
    });
    assert_eq!(first, None, "an empty login reads as no login");
    let counter = Rc::clone(&spawns);
    let second = current_with(&cache, 30_000, false, move || {
        counter.set(counter.get() + 1);
        parse_hosts(FAILED)
    });
    assert_eq!(second, None);
    assert_eq!(spawns.get(), 1, "the failure is cached for 60s");
    let counter = Rc::clone(&spawns);
    let third = current_with(&cache, 70_000, false, move || {
        counter.set(counter.get() + 1);
        parse_hosts(ANSWER)
    });
    assert_eq!(
        third.as_deref(),
        Some("bllshttng"),
        "past the TTL it probes again"
    );
    let counter = Rc::clone(&spawns);
    let with_env = current_with(&cache, 80_000, true, move || {
        counter.set(counter.get() + 1);
        parse_hosts(ANSWER)
    });
    assert_eq!(with_env, None, "a token env reads None");
    assert_eq!(spawns.get(), 2, "the env check skips the probe");
}
