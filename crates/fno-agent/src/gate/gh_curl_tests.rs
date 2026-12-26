use super::*;

/// The door's conditional probe and the plain read parse; a placeholder
/// path, a paginated read, a write and a foreign header stay gh's.
#[test]
fn parse_takes_only_the_plain_get_shapes() {
    assert_eq!(
        parse(&[
            "api",
            "--allow-escape-sequences",
            "-i",
            "repos/o/r/pulls/1",
            "-H",
            "If-None-Match: W/\"abc\"",
        ]),
        Some(Get {
            path: "repos/o/r/pulls/1",
            head: true,
            if_none_match: Some("W/\"abc\""),
        })
    );
    assert_eq!(
        parse(&["api", "--allow-escape-sequences", "repos/o/r/branches/main"]),
        Some(Get {
            path: "repos/o/r/branches/main",
            head: false,
            if_none_match: None,
        })
    );
    for refused in [
        &["api", "repos/{owner}/{repo}/pulls/1"][..],
        &["api", "repos/o/r/pulls/1", "--paginate", "--slurp"],
        &["api", "repos/o/r/pulls/1", "-X", "PUT"],
        &["api", "repos/o/r/pulls/1", "-H", "Accept: text/plain"],
        &["api", "graphql", "-f", "query=q"],
        &["pr", "view", "1"],
    ] {
        assert_eq!(parse(refused), None, "{refused:?}");
    }
}

/// An interim 100 block is skipped, and the final head's status is the
/// answer the etag door reads.
#[test]
fn split_head_reads_the_final_response() {
    let raw = "HTTP/1.1 100 Continue\r\n\r\nHTTP/2 304\r\netag: W/\"x\"\r\n\r\n";
    let (status, head, body) = split_head(raw).unwrap();
    assert_eq!(status, 304);
    assert!(head.contains("etag: W/\"x\""));
    assert_eq!(body, "");
    let (status, _, body) = split_head("HTTP/2 200\r\nx: y\r\n\r\n{\"a\":1}").unwrap();
    assert_eq!((status, body.as_str()), (200, "{\"a\":1}"));
}

/// The shared bounded read answers a plain GET through curl: no gh starts,
/// and the token reaches curl on stdin only.
#[test]
fn a_shared_read_goes_out_on_curl_and_keeps_the_token_off_argv() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _path = crate::path_test_guard();
    let dir = tempfile::tempdir().unwrap();
    // No `#!`, so the transport reads it as the real gh. It answers nothing,
    // so a read that falls back to it fails here.
    crate::write_exec_stub(dir.path(), "gh", "exit 3\n");
    let curl = format!(
        "#!/bin/sh\necho \"$@\" > {0}/argv\n/bin/cat > {0}/stdin\nprintf 'HTTP/2 200\\r\\nx: y\\r\\n\\r\\n[7]'\n",
        dir.path().display()
    );
    crate::write_exec_stub(dir.path(), "curl", &curl);
    let path = crate::path_with(dir.path());
    let _bin = crate::claims::EnvVarGuard::set("PATH", path.to_str().unwrap());
    let _token = crate::claims::EnvVarGuard::set("GH_TOKEN", "tok-secret");
    let _host = crate::claims::EnvVarGuard::set("GH_HOST", "github.com");

    let read = |args: &[&str]| {
        crate::pr_push::run_labeled("test", "gh", args, dir.path(), Duration::from_secs(10))
    };
    let answer = read(&["api", "--allow-escape-sequences", "repos/o/r/pulls?page=2"]);
    assert_eq!(answer, Ok((true, "[7]".to_string(), String::new())));
    let seen = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
    assert!(!seen("argv").contains("tok-secret"), "{}", seen("argv"));
    assert!(seen("stdin").contains("Authorization: Bearer tok-secret"));
    assert!(seen("stdin").contains("https://api.github.com/repos/o/r/pulls?page=2"));

    // The gate's probe and the repository lookup go out the same way.
    let argv = ["gh", "api", "repos/o/r"];
    let probe = crate::gate_probes::run_probe(fno_proto::git::argv_in(&argv, dir.path())).unwrap();
    assert_eq!((probe.code, probe.stdout.as_str()), (Some(0), "[7]"));
    assert_eq!(
        crate::backlog::pr_link::pr_exists_in_repo("o/r", 7, dir.path().to_str()),
        Some(true)
    );
    assert!(seen("stdin").contains("https://api.github.com/repos/o/r/pulls/7"));

    // A write is never curl's to answer.
    std::fs::remove_file(dir.path().join("argv")).unwrap();
    let write = read(&["api", "repos/o/r/pulls/1", "-X", "PATCH"]);
    assert!(!matches!(write, Ok((true, _, _))), "{write:?}");
    assert!(!dir.path().join("argv").exists());
}
