use super::*;

#[test]
fn osc_title_split_across_two_feeds_reassembles() {
    // AC-E6-1: a split OSC sequence across two reads reassembles.
    let mut osc = OscCapture::new();
    osc.feed(b"\x1b]2;hel");
    assert_eq!(osc.title(), None, "not terminated yet, nothing captured");
    osc.feed(b"lo world\x07");
    assert_eq!(osc.title(), Some("hello world"));
}

#[test]
fn osc_9_4_is_progress_but_bare_osc_9_is_not() {
    let mut osc = OscCapture::new();
    osc.feed(b"\x1b]9;4;1;50\x07");
    assert_eq!(osc.progress(), Some("4;1;50"));
    // A bare OSC 9 (iTerm2 notification) must not be read as progress.
    let mut other = OscCapture::new();
    other.feed(b"\x1b]9;build done\x07");
    assert_eq!(other.progress(), None);
}

#[test]
fn oversized_osc_body_is_dropped_not_published_truncated() {
    // A body longer than MAX_OSC_BODY is truncated mid-stream; publishing the
    // prefix would be a bogus title, so the terminator must drop it.
    let mut osc = OscCapture::new();
    let mut seq = b"\x1b]2;".to_vec();
    seq.extend(std::iter::repeat(b'x').take(MAX_OSC_BODY + 100));
    seq.push(BEL);
    osc.feed(&seq);
    assert_eq!(
        osc.title(),
        None,
        "truncated oversized title must not publish"
    );
    // A later well-formed OSC still wins (overflow flag reset on new start).
    osc.feed(b"\x1b]2;ok\x07");
    assert_eq!(osc.title(), Some("ok"));
}
