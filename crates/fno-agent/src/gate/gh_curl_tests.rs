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
