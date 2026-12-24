use super::*;

#[test]
fn all_contracts_in_one_declaration() {
    an_aliased_recorded_repo_reads_the_new_location();
    fresh_read_refuses_a_state_outside_the_three_values();
    files_pagination_stops_on_the_short_page_and_fails_the_cap();
    cap_with_merge_sha_falls_back_to_the_git_diff();
    cap_with_a_failing_git_fallback_names_both();
    cap_without_a_merge_sha_and_non_cap_errors_propagate();
    a_github_5xx_read_retries_and_a_refusal_does_not();
    only_a_real_404_is_kept_and_for_a_day();
}

fn only_a_real_404_is_kept_and_for_a_day() {
    let dir = tempfile::tempdir().unwrap();
    let asked = std::cell::Cell::new(0);
    let now = gh_cache::now_secs();
    let read = |pr, at, error: &str, repo_answers| {
        let before = asked.get();
        let ask = || {
            asked.set(before + 1);
            Err(PrReadError::new(error, ""))
        };
        let kind = unless_missing(dir.path(), "o/r", pr, at, ask, || repo_answers)
            .unwrap_err()
            .kind;
        (kind, asked.get() > before)
    };
    const GONE: &str = "gh: Not Found (HTTP 404)";
    let missing = |asked| ("not_found".to_string(), asked);
    assert_eq!(read(1, now, GONE, true), missing(true));
    assert_eq!(read(1, now, GONE, true), missing(false), "kept");
    assert_eq!(
        read(1, now + 86_401.0, GONE, true),
        missing(true),
        "a day on"
    );

    let others = [
        (GONE, false),
        ("gh: Bad credentials (HTTP 401)", true),
        ("gh: API rate limit exceeded (HTTP 403)", true),
        ("dial tcp: lookup api.github.com: no such host", true),
        ("git: not found on PATH", true),
    ];
    for (pr, (error, repo_answers)) in (2..).zip(others) {
        assert!(read(pr, now, error, repo_answers).1);
        assert!(read(pr, now, error, repo_answers).1, "kept: {error}");
    }
}

fn an_aliased_recorded_repo_reads_the_new_location() {
    // The done_means probe: a PR url recorded under the dead
    // fnodotdev/fno-web name resolves through repo_aliases before the
    // gh call, so the close path reads the live repo instead of 404ing.
    let dir = tempfile::tempdir().unwrap();
    let slug = repo_slug_or_err(Some("fnodotdev/fno-web"), dir.path()).unwrap();
    assert_eq!(slug, "footnote-sh/fno-web");
    // An unknown slug passes through lowercased; an aliased slug is
    // idempotent, so an already-canonical read is unchanged.
    assert_eq!(
        repo_slug_or_err(Some("Some/Repo"), dir.path()).unwrap(),
        "some/repo"
    );
    assert_eq!(
        repo_slug_or_err(Some("footnote-sh/fno-web"), dir.path()).unwrap(),
        "footnote-sh/fno-web"
    );
}

fn fresh_read_refuses_a_state_outside_the_three_values() {
    let err = fresh_read(
        7,
        Some("o/r"),
        Path::new("."),
        false,
        |_, _, _| Ok(json!({"pr": 7, "state": "WIP"})),
        |_, _, _| unreachable!("files never read for a refused state"),
        |_, _| unreachable!("git never read for a refused state"),
    )
    .expect_err("malformed state");
    assert_eq!(err.kind, "malformed");
    let msg = err.message.clone();
    assert!(msg.contains("malformed state"), "{msg}");
}

fn files_pagination_stops_on_the_short_page_and_fails_the_cap() {
    let full_page: Value = (0..FILES_PAGE_SIZE)
        .map(|i| json!({"filename": format!("f{i}.rs")}))
        .collect();
    let short: Value = (0..3)
        .map(|i| json!({"filename": format!("tail{i}.rs")}))
        .collect();
    let pages = [full_page.clone(), short];
    let mut calls = 0usize;
    let paths = paginate_files(|page| {
        calls += 1;
        Ok(pages.get(page - 1).cloned().unwrap_or_default())
    })
    .expect("paginated");
    assert_eq!(calls, 2, "stops on the first short page");
    assert_eq!(paths.len(), FILES_PAGE_SIZE + 3);
    let cap = paginate_files(|_| Ok(full_page.clone())).expect_err("cap fails closed");
    assert_eq!(cap.kind, "evidence_incomplete", "{}", cap.kind);
    let cap_msg = cap.message.clone();
    assert!(cap_msg.contains("3,000-file cap"), "{cap_msg}");
    // The commits loop shares the pagination contract: same short-page
    // stop, same cap, messages parsed once at the boundary.
    let commit_page: Value = (0..FILES_PAGE_SIZE)
        .map(|i| json!({"sha": format!("s{i}"), "commit": {"message": format!("m{i}")}}))
        .collect();
    let commit_tail: Value = (0..2)
        .map(|i| json!({"commit": {"message": format!("tail{i}")}}))
        .collect();
    let pages = [commit_page, commit_tail];
    let messages = paginate_messages(|page| Ok(pages.get(page - 1).cloned().unwrap_or_default()))
        .expect("paginated");
    assert_eq!(messages.len(), FILES_PAGE_SIZE + 2);
    assert_eq!(
        messages.get(FILES_PAGE_SIZE).map(String::as_str),
        Some("tail0")
    );
    let blank = json!({"commit": {"message": ""}});
    let messages = paginate_messages(|_| {
        Ok(json!([
            blank.clone(),
            json!({"commit": {"message": "kept"}})
        ]))
    })
    .expect("paginated");
    assert_eq!(messages, vec!["kept".to_string()], "blank message skipped");
}

fn cap_with_merge_sha_falls_back_to_the_git_diff() {
    let state = fresh_read(
        9,
        Some("o/r"),
        Path::new("."),
        true,
        |_, _, _| Ok(json!({"pr": 9, "state": "MERGED", "merge_sha": "abc123"})),
        |_, _, _| {
            Err(PrReadError::new(
                "gh api pull files reached GitHub's 3,000-file cap without a short page",
                "evidence_incomplete",
            ))
        },
        |sha, _| {
            assert_eq!(sha, "abc123");
            Ok(vec!["a.rs".to_string(), "b.rs".to_string()])
        },
    )
    .expect("cap substitutes the git diff");
    assert_eq!(
        state.changed_files,
        vec!["a.rs".to_string(), "b.rs".to_string()]
    );
    assert_eq!(state.merge_sha.as_deref(), Some("abc123"));
}

fn cap_with_a_failing_git_fallback_names_both() {
    let err = fresh_read(
        9,
        Some("o/r"),
        Path::new("."),
        true,
        |_, _, _| Ok(json!({"pr": 9, "state": "MERGED", "merge_sha": "abc123"})),
        |_, _, _| {
            Err(PrReadError::new(
                "gh api pull files reached GitHub's 3,000-file cap without a short page",
                "evidence_incomplete",
            ))
        },
        |_, _| Err(PrReadError::new("fatal: bad object abc123^1", "")),
    )
    .expect_err("fallback failure surfaces");
    assert_eq!(err.kind, "evidence_incomplete", "{}", err.kind);
    let msg = err.message.clone();
    assert!(msg.contains("3,000-file cap"), "{msg}");
    assert!(msg.contains("bad object"), "{msg}");
}

fn cap_without_a_merge_sha_and_non_cap_errors_propagate() {
    // No merge sha on the info: the cap error propagates fail-closed.
    // The git seam is Fn, so the uncalled proof is the guard: a call
    // would panic the test through its own name.
    let err = fresh_read(
        9,
        Some("o/r"),
        Path::new("."),
        true,
        |_, _, _| Ok(json!({"pr": 9, "state": "MERGED"})),
        |_, _, _| {
            Err(PrReadError::new(
                "gh api pull files reached GitHub's 3,000-file cap without a short page",
                "evidence_incomplete",
            ))
        },
        |_, _| unreachable!("git seam ran without a merge sha"),
    )
    .expect_err("cap without a sha fails closed");
    let msg = err.message.clone();
    assert!(msg.contains("3,000-file cap"), "{msg}");
    // A non-cap files error propagates unchanged; the git seam may not
    // touch it either.
    let err = fresh_read(
        9,
        Some("o/r"),
        Path::new("."),
        true,
        |_, _, _| Ok(json!({"pr": 9, "state": "MERGED", "merge_sha": "abc123"})),
        |_, _, _| Err(PrReadError::new("gh: rate limit", "availability")),
        |_, _| unreachable!("git seam ran on a non-cap error"),
    )
    .expect_err("non-cap error propagates");
    assert_eq!(err.message, "gh: rate limit");
}

fn a_github_5xx_read_retries_and_a_refusal_does_not() {
    // A template path keeps the plain spawn, so no etag cache is touched.
    let path = "repos/{owner}/{repo}/pulls/7";
    let dir = tempfile::tempdir().unwrap();
    let answer = |answers: Vec<(bool, &'static str, &'static str)>| {
        let calls = std::cell::Cell::new(0usize);
        let mut waits: Vec<u64> = Vec::new();
        let got = gh_api_json_retried(&mut |s| waits.push(s), || {
            gh_api_json_via(dir.path(), path, |_argv| {
                let (ok, out, err) = answers
                    .get(calls.get())
                    .or(answers.last())
                    .copied()
                    .unwrap_or_default();
                calls.set(calls.get() + 1);
                Ok((ok, out.as_bytes().to_vec(), err.to_string()))
            })
        });
        (got, calls.get(), waits)
    };
    let bad_gateway = (false, "", "gh: Bad Gateway (HTTP 502)");
    let (got, calls, waits) = answer(vec![bad_gateway, (true, r#"{"number":7}"#, "")]);
    assert_eq!(got.unwrap().get("number"), Some(&json!(7)));
    assert_eq!((calls, waits), (2, vec![2]));

    let (got, calls, waits) = answer(vec![bad_gateway]);
    let err = got.expect_err("an exhausted read fails");
    assert_eq!(
        err.message, "gh: Bad Gateway (HTTP 502)",
        "the last error, verbatim"
    );
    assert_eq!((calls, waits), (5, vec![2, 4, 8, 16]));

    // GitHub answering no (the outer not_found loop owns 404) and a body
    // that is not JSON both return at once.
    for once in [
        (false, "", "gh: Not Found (HTTP 404)"),
        (true, "<html>", ""),
    ] {
        let (got, calls, waits) = answer(vec![once]);
        assert!(got.is_err());
        assert_eq!((calls, waits), (1, vec![]));
    }
}
