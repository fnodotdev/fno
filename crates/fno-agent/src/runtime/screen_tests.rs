use super::*;

#[test]
fn partial_escape_split_across_feeds_is_buffered() {
    let mut grid = TerminalGrid::new(4, 20);
    // Split a CSI sequence (\x1b[1;1H) across two feeds.
    grid.feed(b"X\x1b[1");
    grid.feed(b";1HY");
    let owned = grid.snapshot();
    assert!(!owned.text.contains('\x1b'));
    // The completed home sequence repositions to top-left so 'Y' overwrites 'X'.
    assert!(owned.text.starts_with('Y'), "got {:?}", owned.text);
}

#[test]
fn osc_title_exposed_on_snapshot_and_reassembled_across_feeds() {
    // AC-E6-1 at the read-loop level: an OSC title split across two feeds
    // reassembles, is exposed on the snapshot (owned + borrowed view), and
    // is NOT echoed into the visible grid (the grid parser consumes it).
    let mut grid = TerminalGrid::with_default_size();
    // OSC 2 set-title "⠋ Compiling" (braille spinner = claude "working"
    // signal), split mid-codepoint, then plain "hello" to the grid.
    grid.feed(b"\x1b]2;\xe2\xa0\x8b Compil");
    grid.feed(b"ing\x07hello");
    let owned = grid.snapshot();
    assert_eq!(owned.osc_title.as_deref(), Some("\u{280b} Compiling"));
    assert!(
        owned.text.starts_with("hello"),
        "OSC bytes must not leak into the grid, got {:?}",
        owned.text
    );
    // Exposed through the borrowed detector seam too.
    let view = owned.view();
    assert_eq!(view.osc_title, Some("\u{280b} Compiling"));
}
