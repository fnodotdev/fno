use super::*;

#[test]
fn warn_set_covers_the_down_words_and_spares_deliberate_offs() {
    for word in ["dead", "wedged", "unhealthy"] {
        assert!(watcher_is_down(word), "{word} is down and must warn");
    }
    for word in ["disabled", "healthy", "healthy-pending"] {
        assert!(!watcher_is_down(word), "{word} must stay silent");
    }
    let verdict = |word: &str, fix: &str, pr_lane_cut: bool| Verdict {
        word: word.into(),
        detail: "why".into(),
        fix: Some(fix.into()),
        enabled: true,
        bounce_pending: false,
        pr_lane_cut,
        fleet_tail: None,
    };
    let dead = warning_line(&verdict("dead", "fno do pr watch install", false));
    assert!(dead.contains("fno-agent pr-watch install --ensure"));
    assert!(dead.contains("no settle mail"));
    let wedged = warning_line(&verdict("wedged", "fno do pr watch refresh", false));
    assert!(wedged.contains("fno do pr watch refresh"));
    assert!(!wedged.contains("install --ensure"));
    let merge_cut = warning_line(&verdict("unhealthy", "fno agent session status", true));
    assert!(merge_cut.contains("fno agent session status"));
    assert!(!merge_cut.contains("install --ensure"));
    let tail_streak = warning_line(&verdict("unhealthy", "fno agent session status", false));
    assert!(!tail_streak.contains("no settle mail"));
}
