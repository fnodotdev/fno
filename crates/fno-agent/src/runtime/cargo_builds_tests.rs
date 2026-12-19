use super::*;

#[test]
fn the_view_reads_holder_kind_and_duration() {
    assert_eq!(
        parse_holder("cargo:/w/feature:4242"),
        Some(("/w/feature".to_string(), 4242))
    );
    assert_eq!(parse_holder("worktree:/w"), None);
    assert_eq!(cargo_kind("/opt/cargo +1.94.1 test -p fno-agent"), "test");
    assert_eq!(cargo_kind("cargo check --workspace"), "check");
    assert_eq!(cargo_kind("cargo build --release"), "build");
    assert_eq!(cargo_kind("cargo"), "unknown");
    assert_eq!(duration(4), "4s");
    assert_eq!(duration(250), "4m10s");
    assert_eq!(duration(3725), "1h02m");
}

#[test]
fn row_kind_drops_phantom_and_labels_off_host() {
    let cmd = |pid: u32, c: &str| (pid, c.to_string());
    let table: std::collections::HashMap<u32, String> =
        [cmd(4242, "cargo test")].into_iter().collect();
    let job = |pid: u32, waiting: Option<&str>, off_host: bool| Job {
        cargo_pid: pid,
        worktree: String::new(),
        slots: Vec::new(),
        since_ms: 0,
        waiting: waiting.map(String::from),
        marker_pid: None,
        off_host,
    };
    // pid 1 drops in every posture.
    assert_eq!(row_kind(&job(1, None, false), &table), None);
    assert_eq!(row_kind(&job(1, None, true), &table), None);
    assert_eq!(row_kind(&job(1, Some("normal"), true), &table), None);
    // A dead local pid drops; a live local row renders its cargo kind.
    assert_eq!(row_kind(&job(9999, None, false), &table), None);
    assert_eq!(row_kind(&job(4242, None, false), &table), Some("test"));
    // An off-host row labels itself instead of lying with `gone`.
    assert_eq!(row_kind(&job(9999, None, true), &table), Some("off-host"));
    // A waiting row keeps its row; its cargo has not started yet.
    assert_eq!(
        row_kind(&job(9999, Some("normal"), false), &table),
        Some("gone")
    );
}
