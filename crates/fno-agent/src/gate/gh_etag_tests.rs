use super::*;

fn spawn_of(stdout: &str, exit_ok: bool) -> impl Fn(&[&str]) -> SpawnAnswer {
    let stdout = stdout.to_string();
    move |_args| Ok((exit_ok, stdout.clone().into_bytes(), String::new()))
}

#[test]
fn eligible_strips_one_leading_slash_and_still_bars_page_two() {
    // The fleet carries both spellings (`gh api /repos/...` from the
    // review scanners, `gh api repos/...` elsewhere); one shared row
    // means a 304 served to either spelling replays for both.
    assert_eq!(
        eligible(&["api".into(), "/repos/o/r/pulls/1".into()]).as_deref(),
        Some("repos/o/r/pulls/1")
    );
    assert_eq!(
        eligible(&["api".into(), "repos/o/r/pulls/1".into()]).as_deref(),
        Some("repos/o/r/pulls/1")
    );
    // The strip must not widen what qualifies: a page past the first
    // stays unconditional, slash or not.
    assert_eq!(
        eligible(&["api".into(), "/repos/o/r/pulls?per_page=100&page=2".into()]),
        None
    );
}

#[test]
fn served_304_refreshes_the_row_ts() {
    // A row stamped at the edge of the 24h TTL would fall off and
    // refetch unconditionally on the next poll if the 304 did not
    // re-stamp it: the row's age counts from the last GitHub
    // confirmation, not from the first write.
    let root = tempfile::tempdir().unwrap();
    let old = crate::gh_cache::now_secs() - (ROW_TTL_S - 60.0);
    let file = row_path(root.path(), "repos/o/r/pulls/1");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(
        &file,
        json!({"etag": "W/\"abc\"", "body": "{\"n\":1}", "ts": old}).to_string(),
    )
    .unwrap();
    let counter = AtomicUsize::new(0);
    let spawn = spawn_of("HTTP/2.0 304 Not Modified\r\n\r\n", false);
    let (ok, body, _) =
        conditional_api_get_at(root.path(), "repos/o/r/pulls/1", &counter, spawn).unwrap();
    assert!(ok);
    assert_eq!(body, "{\"n\":1}");
    let row = read_row_at(
        root.path(),
        "repos/o/r/pulls/1",
        crate::gh_cache::now_secs(),
    )
    .expect("a 304 refresh must keep the row readable");
    assert_eq!(row.etag, "W/\"abc\"");
}

#[test]
fn served_304_refreshes_the_paged_row_ts() {
    let root = tempfile::tempdir().unwrap();
    let old = crate::gh_cache::now_secs() - (ROW_TTL_S - 60.0);
    let file = row_path(root.path(), &paged_key("repos/o/r/pulls/1/files"));
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(
        &file,
        json!({"etag": "W/\"abc\"", "body": "[{\"a\":1}]", "ts": old}).to_string(),
    )
    .unwrap();
    let counter = AtomicUsize::new(0);
    let spawn = spawn_of("HTTP/2.0 304 Not Modified\r\n\r\n", false);
    let fetch_all = || -> FetchAll { Err("must not refetch".to_string()) };
    let (ok, body, _) = conditional_paginated_get_at(
        root.path(),
        "repos/o/r/pulls/1/files",
        &counter,
        fetch_all,
        spawn,
    )
    .unwrap();
    assert!(ok);
    assert_eq!(body, "[{\"a\":1}]");
    let row = read_row_at(
        root.path(),
        &paged_key("repos/o/r/pulls/1/files"),
        crate::gh_cache::now_secs(),
    )
    .expect("a 304 refresh must keep the paged row readable");
    assert_eq!(row.etag, "W/\"abc\"");
}

#[test]
fn conditional_serves_row_on_304() {
    let root = tempfile::tempdir().unwrap();
    write_row_at(root.path(), "repos/o/r/pulls/1", "W/\"abc\"", "{\"n\":1}");
    let counter = AtomicUsize::new(0);
    let spawn = spawn_of(
        "HTTP/2.0 304 Not Modified\r\netag: W/\"abc\"\r\n\r\n",
        false,
    );
    let (ok, body, stderr) =
        conditional_api_get_at(root.path(), "repos/o/r/pulls/1", &counter, spawn).unwrap();
    assert!(ok);
    assert_eq!(body, "{\"n\":1}");
    assert_eq!(stderr, "");
    // The test's own counter sees exactly this call's serve, so a
    // parallel test on the process-global counter cannot touch it.
    assert_eq!(counter.load(Ordering::SeqCst), 1);
}

#[test]
fn budget_refusal_propagates_and_writes_no_row() {
    let root = tempfile::tempdir().unwrap();
    write_row_at(root.path(), "repos/o/r/pulls/3", "W/\"old\"", "{\"n\":0}");
    let counter = AtomicUsize::new(0);
    let spawn = |_args: &[&str]| -> SpawnAnswer {
        Err("pr-status: refused by the fleet request budget".to_string())
    };
    let err =
        conditional_api_get_at(root.path(), "repos/o/r/pulls/3", &counter, spawn).unwrap_err();
    assert!(err.contains("refused"));
    let now = crate::gh_cache::now_secs();
    let row = read_row_at(root.path(), "repos/o/r/pulls/3", now).expect("row untouched");
    assert_eq!(row.etag, "W/\"old\"");
    assert_eq!(counter.load(Ordering::SeqCst), 0);
}

#[test]
fn paginated_200_with_a_next_link_refetches_everything_and_is_never_cached() {
    // A genuinely multi-page resource: page 1's ETag vouches only for
    // page 1 (GitHub ETags each page independently), so a cached row
    // here would let a later 304-on-page-1 replay a stale assembly
    // whose page 2 changed on its own - the exact risk a reviewer
    // named. The pre-existing row must therefore survive UNCHANGED,
    // never overwritten with this read's fresh etag/body.
    let root = tempfile::tempdir().unwrap();
    write_row_at(
        root.path(),
        &paged_key("repos/o/r/commits/sha/check-runs"),
        "W/\"old\"",
        "[{\"a\":1}]",
    );
    let counter = AtomicUsize::new(0);
    let spawn = spawn_of(
            "HTTP/2.0 200 OK\r\netag: W/\"new\"\r\nLink: <https://api.github.com/x?page=2>; rel=\"next\"\r\n\r\n{\"check_runs\":[]}",
            true,
        );
    let fetch_all = || -> FetchAll { Ok("[{\"a\":1},{\"a\":2},{\"a\":3}]".to_string()) };
    let (ok, body, _) = conditional_paginated_get_at(
        root.path(),
        "repos/o/r/commits/sha/check-runs",
        &counter,
        fetch_all,
        spawn,
    )
    .unwrap();
    assert!(ok);
    assert_eq!(body, "[{\"a\":1},{\"a\":2},{\"a\":3}]");
    let now = crate::gh_cache::now_secs();
    let row = read_row_at(
        root.path(),
        &paged_key("repos/o/r/commits/sha/check-runs"),
        now,
    )
    .expect("the pre-existing row must survive, untouched");
    assert_eq!(row.etag, "W/\"old\"");
    assert_eq!(row.body, "[{\"a\":1}]");
    assert_eq!(counter.load(Ordering::SeqCst), 0);
}
