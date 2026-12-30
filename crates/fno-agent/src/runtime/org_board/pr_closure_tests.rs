use super::*;

fn corpus_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/pr-closure-cases.json")
}

/// The shared corpus is the one contract both legs read. A missing or
/// malformed fixture fails here, never silently passes.
#[test]
fn the_shared_corpus_parses_as_the_claims_column_says() {
    let text = std::fs::read_to_string(corpus_path()).expect("shared corpus fixture");
    let parsed: serde_json::Value = serde_json::from_str(&text).expect("corpus is JSON");
    let cases = parsed
        .as_object()
        .expect("corpus object")
        .get("cases")
        .expect("cases array");
    let cases = cases.as_array().expect("cases array");
    assert!(
        cases.len() >= 7,
        "the corpus carries at least the plan's seven cases"
    );
    for case in cases {
        let body = case
            .get("body")
            .and_then(|b| b.as_str())
            .expect("case body");
        let labels: std::collections::HashMap<String, String> = case
            .get("labels")
            .map(|v| serde_json::from_value(v.clone()).unwrap_or_default())
            .unwrap_or_default();
        let resolve = |t: &str| labels.get(t).map(|s| s.to_string());
        let want: Vec<String> = case
            .get("claims")
            .and_then(|c| c.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            parse_with(body, &resolve),
            want,
            "corpus case failed: {body:?}"
        );
        let want_gone: Vec<String> = case
            .get("retargeted_from")
            .and_then(|c| c.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            retargeted_from_with(body, &resolve),
            want_gone,
            "corpus retargeted_from failed: {body:?}"
        );
    }
}

#[test]
fn render_emits_only_the_new_spelling_and_round_trips() {
    let none = |_: &str| None;
    assert_eq!(
        render_with(["x-aaaa", "x-bbbb"], &none),
        "Fixes x-aaaa x-bbbb"
    );
    assert_eq!(
        parse_with(&render_with(["x-aaaa", "x-bbbb"], &none), &none),
        vec!["x-aaaa", "x-bbbb"]
    );
    assert_eq!(
        render_with(["not-an-id", "x-aaaa", "x-aaaa"], &none),
        "Fixes x-aaaa"
    );
    assert_eq!(render_with(Vec::<String>::new(), &none), "");
    // A new board's numbers are shorter than an id: the line render writes
    // for one reads back with no store to resolve it.
    let line = render_with(["x-c99b"], &|_| Some("x-2".to_string()));
    assert_eq!(line, "Fixes x-2 (x-c99b)");
    assert_eq!(parse_with(&line, &none), vec!["x-c99b"]);
}

#[test]
fn a_multibyte_line_never_panics_the_keyword_slice() {
    // A body line opening with a multibyte character puts a non-char
    // boundary at the keyword length; the prefix check must read None,
    // not panic.
    let body = "日本語の行です。\nFixes x-aaaa\n";
    assert_eq!(parse(body), vec!["x-aaaa"]);
    assert_eq!(line_ids("日本語の行です。"), Vec::<String>::new());
}
