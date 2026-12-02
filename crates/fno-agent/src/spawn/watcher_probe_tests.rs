use super::*;

#[test]
fn warn_set_covers_the_down_words_and_spares_deliberate_offs() {
    for word in ["dead", "wedged", "unhealthy"] {
        assert!(watcher_is_down(word), "{word} is down and must warn");
    }
    for word in ["disabled", "healthy", "healthy-pending"] {
        assert!(!watcher_is_down(word), "{word} must stay silent");
    }
    let line = warning_line("dead", "no plist");
    assert!(line.contains("fno-agent pr-watch install --ensure"));
    assert!(line.contains("no settle mail"));
}
