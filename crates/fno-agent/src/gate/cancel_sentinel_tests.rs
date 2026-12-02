use super::*;

#[test]
fn author_reason_and_via_lines_parse() {
    let (author, reason, via) =
        parse_cancel_payload("author: operator\nreason: wrong direction\nvia: user\n");
    assert_eq!(author.as_deref(), Some("operator"));
    assert_eq!(reason.as_deref(), Some("wrong direction"));
    assert_eq!(via.as_deref(), Some("user"));
    // First occurrence wins; unknown lines are ignored.
    let (author, reason, via) = parse_cancel_payload(
            "note: hello\nauthor: first\nauthor: second\nreason: r1\nreason: r2\nvia: assistant\nvia: user\n",
        );
    assert_eq!(author.as_deref(), Some("first"));
    assert_eq!(reason.as_deref(), Some("r1"));
    assert_eq!(via.as_deref(), Some("assistant"));
}

#[test]
fn attribution_covers_all_four_shapes() {
    let hit = |author: Option<&str>, reason: Option<&str>| CancelHit {
        kind: CancelKind::TargetSentinel,
        path: PathBuf::from("/tmp/s"),
        author: author.map(str::to_string),
        reason: reason.map(str::to_string),
        via: None,
    };
    assert_eq!(
        hit(Some("op"), Some("why")).attribution(),
        " (author: op, reason: why)"
    );
    assert_eq!(
        hit(Some("op"), None).attribution(),
        " (author: op, no reason given)"
    );
    assert_eq!(
        hit(None, Some("why")).attribution(),
        " (unattributed, reason: why)"
    );
    assert_eq!(hit(None, None).attribution(), " (no author recorded)");
}
