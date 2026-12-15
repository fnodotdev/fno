use super::*;

/// The speak rule over one key: it opens, repeats quiet, speaks on a
/// changed state, speaks again past its receipt, and reopens after a
/// resolve. A project's `[signal.conditions.<name>]` row sets the receipt.
#[test]
fn a_condition_speaks_on_open_change_receipt_and_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join(".fno")).unwrap();
    std::fs::write(
        tmp.path().join(".fno/config.toml"),
        "[signal.conditions.help]\nreceipt_s = 600\n",
    )
    .unwrap();
    let cond = condition(HELP, tmp.path());
    assert_eq!(
        cond.receipt_s, 600,
        "the config row overrides the built-in 0"
    );
    assert_eq!(condition(PROVIDER_CAP, tmp.path()).receipt_s, 0);
    let store = Store::at(tmp.path().join("conditions"));
    let t = 1_800_000_000;
    assert!(store.speak(&cond, "help:x-1:wait", "a", "", t), "opens");
    assert!(
        !store.speak(&cond, "help:x-1:wait", "a", "", t + 60),
        "repeat"
    );
    assert!(
        store.speak(&cond, "help:x-1:wait", "b", "", t + 120),
        "changed"
    );
    assert!(
        !store.speak(&cond, "help:x-1:wait", "b", "", t + 700),
        "receipt runs from the last speak"
    );
    assert!(
        store.speak(&cond, "help:x-1:wait", "b", "", t + 721),
        "past the receipt"
    );
    store.resolve("help:x-1:wait", t + 722);
    assert!(
        store.speak(&cond, "help:x-1:wait", "b", "", t + 723),
        "reopens"
    );
    assert!(
        store.speak(&cond, "help:x-2:wait", "b", "", t + 723),
        "keys are independent"
    );
    assert_eq!(
        store
            .read()
            .open_counts(HELP, t + 723)
            .values()
            .sum::<u32>(),
        2
    );
}

/// The lane-headroom-low row keys one lane and one reset window, so a
/// lane's repeat reroutes inside a window are quiet and the next window
/// speaks again.
#[test]
fn lane_headroom_low_speaks_once_per_lane_and_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let cond = condition(LANE_HEADROOM_LOW, tmp.path());
    assert_eq!(cond.receipt_s, 0);
    let store = Store::at(tmp.path().join("conditions"));
    let t = 1_800_000_000;
    let key = |reset: i64| format!("{LANE_HEADROOM_LOW}:p1:{reset}");
    assert!(store.speak(&cond, &key(100), "low", "dispatcher", t));
    assert!(!store.speak(&cond, &key(100), "low", "dispatcher", t + 60));
    assert!(store.speak(&cond, &key(200), "low", "dispatcher", t + 120));
}

/// The session-zombie row keys one row, so a repeat pass over the same
/// zombie is quiet.
#[test]
fn session_zombie_speaks_once_per_row() {
    let tmp = tempfile::tempdir().unwrap();
    let cond = condition(SESSION_ZOMBIE, tmp.path());
    assert_eq!(cond.receipt_s, 0);
    let store = Store::at(tmp.path().join("conditions"));
    let t = 1_800_000_000;
    let key = format!("{SESSION_ZOMBIE}:ab12cd34");
    assert!(store.speak(&cond, &key, "orphaned", "daemon", t));
    assert!(!store.speak(&cond, &key, "orphaned", "daemon", t + 60));
}
