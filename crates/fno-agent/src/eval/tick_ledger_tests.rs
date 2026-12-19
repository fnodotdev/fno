use super::*;

/// One current anchor keeps fixture rows inside retention and preserves
/// equal timestamps across setup and assertions.
fn stamp_ago(secs: u64) -> String {
    static NOW: std::sync::OnceLock<chrono::DateTime<chrono::Utc>> = std::sync::OnceLock::new();
    (*NOW.get_or_init(chrono::Utc::now) - chrono::Duration::seconds(secs as i64))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn temp_dir() -> PathBuf {
    // A counter joins pid+nanos: same-process tests can read the same
    // coarse nanos on macOS, and a collided name made one test's
    // remove_dir_all delete another test's journal mid-read.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut p = std::env::temp_dir();
    p.push(format!(
        "fno-tick-ledger-{}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    p
}

fn write_rows(path: &Path, rows: &[Value]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut text = String::new();
    for row in rows {
        text.push_str(&serde_json::to_string(row).unwrap());
        text.push('\n');
    }
    std::fs::write(path, text).unwrap();
}

fn tick_envelope(
    ts: &str,
    arm: &str,
    scheduler: &str,
    acted: u64,
    skip: Value,
    interval_s: u64,
) -> Value {
    json!({
        "ts": ts,
        "type": EVENT_TYPE,
        "source": "loop",
        "data": {
            "arm": arm,
            "scheduler": scheduler,
            "acted": acted,
            "skip_reason": skip,
            "detail": null,
            "interval_s": interval_s,
        }
    })
}

#[test]
fn starve_rows() {
    let mut row = arm_status("heal", Some(SCHED_LAUNCHD), 600, None, None, 0);
    row.arm_key = Some("auto_heal.enabled".into());
    row.arm_value = Some("false".into());
    let line = render_row(&row);
    assert!(line.contains(" unarmed "), "{line}");
    assert!(line.contains("key=auto_heal.enabled=false"), "{line}");
    assert!(!needs_attention(&row));
    mark_runner_off(&mut row, false);
    assert!(row.cause.is_none(), "an unarmed row stays unarmed");

    let mut row = arm_status("heal", Some(SCHED_LAUNCHD), 600, None, None, 0);
    row.arm_key = Some("auto_heal.enabled".into());
    row.arm_value = Some("true".into());
    mark_runner_off(&mut row, false);
    let mut rows = vec![row];
    crate::arm_repair::annotate(&mut rows, &crate::arm_repair::RepairFacts::new(false, &[]));
    let line = &rows[0].line;
    assert!(line.contains("cause=runner_off"), "{line}");
    assert!(line.contains("pr_watch.enabled=false"), "{line}");
    assert!(
        line.contains("repair: fno config set pr_watch.enabled true"),
        "{line}"
    );
    assert!(!line.contains("heal="), "{line}");

    let dir = temp_dir();
    let path = dir.join("events.jsonl");
    write_rows(
        &path,
        &[
            tick_envelope(
                "2026-09-14T11:00:00Z",
                "heal",
                SCHED_LAUNCHD,
                1,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-20T12:00:00Z",
                "heal",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-21T11:59:00Z",
                "heal",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-21T12:00:00Z").unwrap();
    let journals = vec![path.clone()];
    let mut rows = read_arms(&journals, now);
    mark_starved(&journals, &mut rows, now, 604_800);
    let heal = rows.iter().find(|r| r.arm == "heal").expect("heal row");
    assert!(heal.starved, "{heal:?}");
    assert!(
        render_row(heal).contains(" starved "),
        "{}",
        render_row(heal)
    );
    assert!(!needs_attention(heal));

    let dir = temp_dir();
    let path = dir.join("events.jsonl");
    write_rows(
        &path,
        &[
            tick_envelope(
                "2026-09-14T11:00:00Z",
                "notify_watch",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-20T12:00:00Z",
                "notify_watch",
                SCHED_LAUNCHD,
                0,
                json!("starved"),
                600,
            ),
            tick_envelope(
                "2026-09-21T11:59:00Z",
                "notify_watch",
                SCHED_LAUNCHD,
                0,
                json!("starved"),
                600,
            ),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-21T12:00:00Z").unwrap();
    let journals = vec![path.clone()];
    let mut rows = read_arms(&journals, now);
    mark_starved(&journals, &mut rows, now, 604_800);
    let notify = rows
        .iter()
        .find(|r| r.arm == "notify_watch")
        .expect("notify row");
    assert!(notify.starved, "{notify:?}");
    assert!(!notify.failing, "a starved row is not a failing row");
    let line = render_row(notify);
    assert!(line.contains(" starved "), "{line}");
    assert!(!line.contains("FAIL"), "{line}");

    let dir = temp_dir();
    let path = dir.join("events.jsonl");
    write_rows(
        &path,
        &[
            tick_envelope(
                "2026-09-14T11:00:00Z",
                "heal",
                SCHED_LAUNCHD,
                1,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-20T12:00:00Z",
                "heal",
                SCHED_LAUNCHD,
                1,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-21T11:59:00Z",
                "heal",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-21T12:00:00Z").unwrap();
    let journals = vec![path.clone()];
    let mut rows = read_arms(&journals, now);
    mark_starved(&journals, &mut rows, now, 604_800);
    let heal = rows.iter().find(|r| r.arm == "heal").expect("heal row");
    assert!(!heal.starved);

    let dir = temp_dir();
    let path = dir.join("events.jsonl");
    // Every in-window tick idles, but each names its skip reason: the arm
    // states its own idleness, which is not starvation.
    write_rows(
        &path,
        &[
            tick_envelope(
                "2026-09-20T12:00:00Z",
                "heal",
                SCHED_LAUNCHD,
                0,
                json!("calm"),
                600,
            ),
            tick_envelope(
                "2026-09-21T11:59:00Z",
                "heal",
                SCHED_LAUNCHD,
                0,
                json!("calm"),
                600,
            ),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-21T12:00:00Z").unwrap();
    let journals = vec![path.clone()];
    let mut rows = read_arms(&journals, now);
    mark_starved(&journals, &mut rows, now, 604_800);
    let heal = rows.iter().find(|r| r.arm == "heal").expect("heal row");
    assert!(!heal.starved);

    let dir = temp_dir();
    let path = dir.join("events.jsonl");
    write_rows(
        &path,
        &[
            tick_envelope(
                "2026-09-20T12:00:00Z",
                "heal",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-21T11:59:00Z",
                "heal",
                SCHED_LAUNCHD,
                0,
                json!("timeout"),
                600,
            ),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-21T12:00:00Z").unwrap();
    let journals = vec![path.clone()];
    let mut rows = read_arms(&journals, now);
    mark_starved(&journals, &mut rows, now, 604_800);
    let heal = rows.iter().find(|r| r.arm == "heal").expect("heal row");
    assert!(heal.failing);
    assert!(!heal.starved);
    assert_eq!(render_row(heal).split_whitespace().nth(1), Some("FAIL"));

    // The merge arm's delivery is dispositions: the live 2026-11-20
    // shape held every grant (dispatch hold, merged, parked) with the
    // budget never firing, so the row's acted counts the dispositions
    // and the window is not starvation.
    let dir = temp_dir();
    let path = dir.join("events.jsonl");
    write_rows(
        &path,
        &[
            tick_envelope(
                "2026-09-20T12:00:00Z",
                "pr_watch_merge",
                SCHED_LAUNCHD,
                4,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-21T11:59:00Z",
                "pr_watch_merge",
                SCHED_LAUNCHD,
                4,
                json!(null),
                600,
            ),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-21T12:00:00Z").unwrap();
    let journals = vec![path.clone()];
    let mut rows = read_arms(&journals, now);
    mark_starved(&journals, &mut rows, now, 604_800);
    let merge = rows
        .iter()
        .find(|r| r.arm == "pr_watch_merge")
        .expect("merge row");
    assert!(!merge.starved, "{merge:?}");

    // The guard holds in both directions: a window of silent zeroes
    // (acted=0, no skip token) still reads starved, so this is not an
    // unconditional merge exemption.
    let dir = temp_dir();
    let path = dir.join("events.jsonl");
    write_rows(
        &path,
        &[
            tick_envelope(
                "2026-09-20T12:00:00Z",
                "pr_watch_merge",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-21T11:59:00Z",
                "pr_watch_merge",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-21T12:00:00Z").unwrap();
    let journals = vec![path.clone()];
    let mut rows = read_arms(&journals, now);
    mark_starved(&journals, &mut rows, now, 604_800);
    let merge = rows
        .iter()
        .find(|r| r.arm == "pr_watch_merge")
        .expect("merge row");
    assert!(merge.starved, "{merge:?}");
}

// A pass the tick's budget cut every time emits skip="starved",
// acted=0. That run of starved rows is starvation - the arm's input was
// never empty - so it must reach the starved verdict, not sit as an
// explained-skip ok row nobody reads.

#[test]
fn journal_rows() {
    let dir = temp_dir();
    let project = dir.join("events.jsonl");
    let journal = Journal::new_raw(project.clone(), dir.join("global.jsonl"));
    emit_tick(
        &journal,
        "active_backlog",
        "daemon",
        2,
        None,
        Some("mission=x"),
        300,
    );

    let text = crate::events::committed_journal_text(&project);
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["type"], EVENT_TYPE);
    assert_eq!(lines[0]["data"]["arm"], "active_backlog");
    assert_eq!(lines[0]["data"]["scheduler"], "daemon");
    assert_eq!(lines[0]["data"]["acted"], 2);
    assert_eq!(lines[0]["data"]["skip_reason"], Value::Null);
    assert_eq!(lines[0]["data"]["interval_s"], 300);
    assert!(lines[0]["ts"].as_str().unwrap().ends_with('Z'));
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("events.jsonl");
    std::fs::create_dir_all(&dir).unwrap();
    let row = tick_envelope(
        "2026-09-22T08:27:07Z",
        "lead_wake",
        SCHED_DAEMON,
        1,
        json!(null),
        900,
    );
    commit_row(&journal, &row);
    let now = parse_rfc3339_unix("2026-09-22T08:27:17Z").unwrap();
    let rows = read_arms(&[journal.clone()], now);
    let lead = rows
        .iter()
        .find(|r| r.arm == "lead_wake")
        .expect("lead_wake row");
    assert_eq!(lead.producer_evidence, ProducerEvidence::Observed);
    assert_eq!(lead.age_s, Some(10));
    assert!(!lead.stale);
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("events.jsonl");
    write_rows(
        &journal,
        &[tick_envelope(
            "2026-09-22T05:00:00Z",
            "lead_wake",
            SCHED_DAEMON,
            1,
            json!(null),
            900,
        )],
    );
    std::fs::write(dir.join("events.db"), b"not a sqlite database").unwrap();
    let now = parse_rfc3339_unix("2026-09-22T05:00:10Z").unwrap();
    let rows = read_arms(&[journal], now);
    let lead = rows
        .iter()
        .find(|r| r.arm == "lead_wake")
        .expect("lead_wake row");
    assert_eq!(lead.acted, Some(1));
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("events.jsonl");
    let frozen = tick_envelope(
        "2026-09-22T04:51:51Z",
        "lead_wake",
        SCHED_DAEMON,
        1,
        json!(null),
        900,
    );
    let fresh = tick_envelope(
        "2026-09-22T08:27:07Z",
        "lead_wake",
        SCHED_DAEMON,
        0,
        json!("no_trigger"),
        900,
    );
    write_rows(&journal, &[frozen.clone()]);
    commit_row(&journal, &frozen);
    commit_row(&journal, &fresh);
    let now = parse_rfc3339_unix("2026-09-22T08:27:17Z").unwrap();
    let rows = read_arms(&[journal], now);
    let lead = rows
        .iter()
        .find(|r| r.arm == "lead_wake")
        .expect("lead_wake row");
    assert_eq!(lead.skip_reason.as_deref(), Some("no_trigger"));
    assert_eq!(lead.age_s, Some(10));
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("events.jsonl");
    std::fs::create_dir_all(&dir).unwrap();
    for ts in [
        "2026-09-22T08:20:00Z",
        "2026-09-22T08:25:00Z",
        "2026-09-22T08:30:00Z",
    ] {
        let row = tick_envelope(ts, "watchdog", SCHED_DAEMON, 0, json!(null), 600);
        commit_row(&journal, &row);
    }
    let now = parse_rfc3339_unix("2026-09-22T08:30:10Z").unwrap();
    let mut rows = read_arms(&[journal.clone()], now);
    mark_starved(&[journal], &mut rows, now, 3_600);
    let wd = rows
        .iter()
        .find(|r| r.arm == "watchdog")
        .expect("watchdog row");
    assert!(wd.starved);
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("events.jsonl");
    std::fs::create_dir_all(&dir).unwrap();
    let row = json!({
        "ts": "2026-09-22T08:27:07Z",
        "type": "pr_watch_tick_end",
        "source": "daemon",
        "data": {"phase": "merge", "outcome": "ok", "duration_s": 4, "cut": ["merge"]},
    });
    commit_row(&journal, &row);
    let now = parse_rfc3339_unix("2026-09-22T08:27:17Z").unwrap();
    let trace = read_tick_trace(&[journal], now);
    assert_eq!(trace.end_phase.as_deref(), Some("merge"));
    assert_eq!(trace.end_outcome.as_deref(), Some("ok"));
    assert_eq!(trace.end_cut, Some(vec!["merge".to_string()]));
    std::fs::remove_dir_all(&dir).ok();
}

fn commit_row(journal: &Path, row: &Value) {
    crate::event_store::append_envelope(journal, &serde_json::to_string(row).unwrap(), None)
        .unwrap();
}

#[test]
fn fresh_rows() {
    let dir = temp_dir();
    let a = dir.join("global.jsonl");
    let a_rotated = dir.join("global.jsonl.1");
    let b = dir.join("agents.jsonl");
    write_rows(
        &a_rotated,
        &[tick_envelope(
            "2026-09-04T10:00:00Z",
            "lead_wake",
            SCHED_DAEMON,
            0,
            json!("no_teamed_target"),
            900,
        )],
    );
    write_rows(
        &a,
        &[tick_envelope(
            "2026-09-04T11:00:00Z",
            "lead_wake",
            SCHED_DAEMON,
            1,
            json!(null),
            900,
        )],
    );
    write_rows(
        &b,
        &[tick_envelope(
            "2026-09-04T11:00:00.500Z",
            "active_backlog",
            SCHED_DAEMON,
            3,
            json!(null),
            300,
        )],
    );

    let now = parse_rfc3339_unix("2026-09-04T11:00:10Z").unwrap();
    let rows = read_arms(&[a, b], now);
    let lead = rows.iter().find(|r| r.arm == "lead_wake").unwrap();
    assert_eq!(lead.acted, Some(1));
    assert_eq!(lead.skip_reason, None);
    assert!(!lead.stale);
    let ab = rows.iter().find(|r| r.arm == "active_backlog").unwrap();
    assert_eq!(ab.acted, Some(3));
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    // pr_watch_merge's table default is 600s, so 700s alone would read
    // fresh. The row claims interval 300, and 700 > 2x300 flips it
    // stale: the row's own interval, not the table default, drives the
    // verdict. (The arm was watchdog before the fleet-tail cadence gave
    // that name a 3-bucket stale bound.)
    write_rows(
        &journal,
        &[tick_envelope(
            "2026-09-04T10:00:00Z",
            "pr_watch_merge",
            SCHED_LAUNCHD,
            0,
            json!("disabled"),
            300,
        )],
    );
    let now = parse_rfc3339_unix("2026-09-04T10:11:40Z").unwrap(); // 700s later
    let rows = read_arms(&[journal.clone()], now);
    let wd = rows.iter().find(|r| r.arm == "pr_watch_merge").unwrap();
    assert_eq!(wd.skip_reason.as_deref(), Some("disabled"));
    assert_eq!(wd.producer_evidence, ProducerEvidence::Observed);
    assert!(
        wd.stale,
        "700s against the row's own 300s interval is stale"
    );

    // 599s against the same row: under 2x300, fresh.
    let now_earlier = parse_rfc3339_unix("2026-09-04T10:09:59Z").unwrap();
    let rows = read_arms(&[journal], now_earlier);
    let wd = rows.iter().find(|r| r.arm == "pr_watch_merge").unwrap();
    assert!(!wd.stale);
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    write_rows(
        &journal,
        &[tick_envelope(
            "2026-09-27T08:00:00Z",
            "watchdog",
            SCHED_LAUNCHD,
            0,
            json!("off_cadence"),
            600,
        )],
    );
    // 1700s later: past the old 2 x 600 bound, inside the 3-bucket
    // rotation (real runs every 1800s; grace rides the rotation).
    let now = parse_rfc3339_unix("2026-09-27T08:28:20Z").unwrap();
    let rows = read_arms(&[journal], now);
    let wd = rows.iter().find(|r| r.arm == "watchdog").unwrap();
    assert!(
        !wd.stale,
        "a one-in-three arm on its rest tick is fresh: {}",
        wd.line
    );
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    write_rows(
        &journal,
        &[tick_envelope(
            "2026-09-27T08:00:00Z",
            "notify_watch",
            SCHED_LAUNCHD,
            0,
            json!("notify_off"),
            600,
        )],
    );
    // 960s: the worst healthy slip under the 600s bucket, fresh.
    let now = parse_rfc3339_unix("2026-09-27T08:16:00Z").unwrap();
    let rows = read_arms(&[journal.clone()], now);
    let nw = rows.iter().find(|r| r.arm == "notify_watch").unwrap();
    assert!(!nw.stale, "healthy sub-bucket age is fresh: {}", nw.line);
    // 1900s: three buckets silent, past its own interval's grace - stale.
    let now_late = parse_rfc3339_unix("2026-09-27T08:31:40Z").unwrap();
    let rows = read_arms(&[journal], now_late);
    let nw = rows.iter().find(|r| r.arm == "notify_watch").unwrap();
    assert!(nw.stale, "three silent buckets is stale: {}", nw.line);
    std::fs::remove_dir_all(&dir).ok();

    // AC1-HP: an empty journal is not a staleness measurement. Every
    // known arm - interval-bearing or not - reads UNOBSERVED with
    // last_ts=null, stale=false, failing=false, and no measured cause.
    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&journal, "").unwrap();
    let rows = read_arms(&[journal.clone()], 1_800_000_000);
    assert!(rows.len() >= KNOWN_ARMS.len());
    for spec in KNOWN_ARMS {
        let row = rows.iter().find(|r| r.arm == spec.arm).unwrap();
        assert_eq!(
            row.producer_evidence,
            ProducerEvidence::Unobserved,
            "arm {} holds no receipt",
            spec.arm
        );
        assert!(!row.stale, "unobserved arm {} never reads stale", spec.arm);
        assert!(
            !row.failing,
            "unobserved arm {} never reads failing",
            spec.arm
        );
        assert_eq!(row.last_ts, None);
    }
    // `explain` owns every row's `line`; run it before the line asserts.
    let mut rows = rows;
    explain(&mut rows, &DaemonFacts::Unknown);
    for spec in KNOWN_ARMS {
        let row = rows.iter().find(|r| r.arm == spec.arm).unwrap();
        assert!(row.line.contains("UNOBSERVED"), "line: {}", row.line);
        assert!(!row.line.contains("STALE"), "line: {}", row.line);
    }
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    write_rows(
        &journal,
        &[tick_envelope(
            "2026-09-04T11:59:00Z",
            "watchdog",
            SCHED_LAUNCHD,
            0,
            json!("no_work"),
            600,
        )],
    );
    let now = parse_rfc3339_unix("2026-09-04T12:00:00Z").unwrap();
    let rows = read_arms(&[journal], now);
    let wd = rows.iter().find(|r| r.arm == "watchdog").unwrap();
    assert_eq!(wd.producer_evidence, ProducerEvidence::Observed);
    assert_eq!(wd.skip_reason.as_deref(), Some("no_work"));
    assert!(!wd.stale && !wd.failing);
    assert!(!needs_attention(wd), "line: {}", wd.line);
    let line = render_row(wd);
    assert!(line.contains("acted=0"), "line: {line}");
    assert!(line.contains("skip=no_work"), "line: {line}");
    assert!(!line.contains("UNOBSERVED"), "line: {line}");
    std::fs::remove_dir_all(&dir).ok();

    let observed_fresh_ok = ArmStatus {
        arm: "a".into(),
        scheduler: None,
        last_ts: Some("2026-09-04T12:00:00Z".into()),
        age_s: Some(10),
        acted: Some(1),
        skip_reason: None,
        detail: None,
        interval_s: 300,
        producer_evidence: ProducerEvidence::Observed,
        stale: false,
        failing: false,
        failing_for_s: None,
        cause: None,
        line: String::new(),
        repair: None,
        heal: None,
        upstream: None,
        arm_key: None,
        arm_value: None,
        reader: None,
        starved: false,
        retries: Vec::new(),
    };
    assert!(!needs_attention(&observed_fresh_ok));
    let mut failing = observed_fresh_ok.clone();
    failing.failing = true;
    assert!(needs_attention(&failing));
    let mut stale = observed_fresh_ok.clone();
    stale.stale = true;
    assert!(needs_attention(&stale));
    let mut unobserved = observed_fresh_ok.clone();
    unobserved.producer_evidence = ProducerEvidence::Unobserved;
    assert!(needs_attention(&unobserved));
}

/// A fleet-tail arm runs one real run every three buckets, so mid-rotation
/// silence up to three intervals is its rest tick, not staleness. The old
/// one-bucket bound (2 x interval) called exactly this shape STALE and the
/// lead check-in paged a healthy rotation.

/// notify_watch is checked against the same reader rule: cadence 1, so it
/// goes stale past its own carried interval and never rides the fleet-tail
/// grace. Its rows carry the pr-watch bucket (600s), so a healthy
/// sub-bucket age reads fresh while a missed bucket reads STALE.

/// AC2-HP: an emitted `acted=0` row is a measurement. A fresh zero-work
/// tick keeps its skip reason, reads ok (not UNOBSERVED), and lands in
/// no attention set.

/// AC5: the attention predicate is unobserved, stale, or failing - and
/// nothing else. A pending (daemon_young) row and an ok row ask for no
/// operator; a failing row does even while fresh.

/// An empty journal dir: every known arm reads never-ticked.
fn empty_journal() -> (TempGuard, PathBuf) {
    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&journal, "").unwrap();
    (TempGuard(dir), journal)
}

/// Removes the temp dir on drop, so explain tests cannot leak state.
struct TempGuard(PathBuf);
impl Drop for TempGuard {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

#[test]
fn explain_rows() {
    // The drifted case runs first: it proves the stale_daemon rule CAN
    // fire before the second call proves the clean-daemon absence. A test
    // that asserted only the absence would pass on a reader that never
    // implemented the rule at all. An observed 3000s-old receipt is what
    // puts the row in the ladder; an unobserved row would read
    // UNOBSERVED instead.
    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    write_rows(
        &journal,
        &[tick_envelope(
            "2026-09-04T11:10:00Z",
            "active_backlog",
            SCHED_DAEMON,
            0,
            json!(null),
            300,
        )],
    );
    let now = parse_rfc3339_unix("2026-09-04T12:00:00Z").unwrap();

    let mut rows = read_arms(&[journal.clone()], now);
    explain(
        &mut rows,
        &DaemonFacts::Up {
            uptime_s: 40_000,
            drifted: true,
        },
    );
    let ab = rows.iter().find(|r| r.arm == "active_backlog").unwrap();
    assert_eq!(ab.cause.as_deref(), Some("stale_daemon"));
    assert!(ab.stale);
    assert!(ab.line.contains("STALE"), "line: {}", ab.line);
    assert!(ab.line.contains("fno agent restart"), "line: {}", ab.line);

    let mut rows = read_arms(&[journal], now);
    explain(
        &mut rows,
        &DaemonFacts::Up {
            uptime_s: 40_000,
            drifted: false,
        },
    );
    let ab = rows.iter().find(|r| r.arm == "active_backlog").unwrap();
    assert_eq!(ab.cause.as_deref(), Some("unexplained"));
    assert!(ab.line.contains("STALE"), "line: {}", ab.line);
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    // active_backlog last ticked 900s ago (interval 300: overdue at 600).
    write_rows(
        &journal,
        &[tick_envelope(
            "2026-09-04T11:45:00Z",
            "active_backlog",
            SCHED_DAEMON,
            0,
            json!(null),
            300,
        )],
    );
    let now = parse_rfc3339_unix("2026-09-04T12:00:00Z").unwrap();

    let mut rows = read_arms(&[journal], now);
    explain(
        &mut rows,
        &DaemonFacts::Up {
            uptime_s: 120,
            drifted: false,
        },
    );
    let ab = rows.iter().find(|r| r.arm == "active_backlog").unwrap();
    assert!(!ab.stale, "young daemon window clears the stale flag");
    assert_eq!(ab.cause.as_deref(), Some("daemon_young"));
    assert!(ab.line.contains("pending"), "line: {}", ab.line);
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    // pr_watch_merge ticked 100s ago and its tick timed out; lead_wake's
    // newest tick is 10000s old (interval 900: stale past 1800).
    write_rows(
        &journal,
        &[
            tick_envelope(
                "2026-09-04T11:58:20Z",
                "pr_watch_merge",
                SCHED_LAUNCHD,
                0,
                json!("timeout"),
                600,
            ),
            tick_envelope(
                "2026-09-04T09:33:20Z",
                "lead_wake",
                SCHED_LAUNCHD,
                0,
                json!(null),
                900,
            ),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-04T12:00:00Z").unwrap();

    let mut rows = read_arms(&[journal], now);
    explain(&mut rows, &DaemonFacts::Unknown);
    let pm = rows.iter().find(|r| r.arm == "pr_watch_merge").unwrap();
    assert!(pm.failing, "a fresh timeout row is failing");
    assert!(!pm.stale);
    assert!(pm.line.contains("FAIL"), "line: {}", pm.line);
    let kw = rows.iter().find(|r| r.arm == "lead_wake").unwrap();
    assert_eq!(kw.cause.as_deref(), Some("tick_timeout"));
    assert!(kw.line.contains("STALE"), "line: {}", kw.line);
    std::fs::remove_dir_all(&dir).ok();

    // Observed-stale receipts put the arms in the cause ladder at all;
    // an unobserved row would never enter it.
    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    write_rows(
        &journal,
        &[
            tick_envelope(
                "2026-09-04T11:00:00Z",
                "reap",
                SCHED_DAEMON,
                0,
                json!(null),
                60,
            ),
            tick_envelope(
                "2026-09-04T11:00:00Z",
                "lead_wake",
                SCHED_LAUNCHD,
                0,
                json!(null),
                900,
            ),
            tick_envelope(
                "2026-09-04T11:00:00Z",
                "pr_watch_merge",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
        ],
    );
    let mut rows = read_arms(
        &[journal],
        parse_rfc3339_unix("2026-09-04T12:00:00Z").unwrap(),
    );
    explain(&mut rows, &DaemonFacts::Down);
    let reap = rows.iter().find(|r| r.arm == "reap").unwrap();
    assert_eq!(reap.producer_evidence, ProducerEvidence::Observed);
    assert_eq!(reap.cause.as_deref(), Some("daemon_down"));
    assert!(reap.line.contains("STALE"), "line: {}", reap.line);
    // A launchd arm names its overdue tick tier, not the daemon:
    // pr_watch_merge is itself stale, so the stamps are tier-wide overdue.
    let kw = rows.iter().find(|r| r.arm == "lead_wake").unwrap();
    assert_eq!(kw.cause.as_deref(), Some("tick_overdue"));
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    // pr_watch_merge ticked fresh but its run errored; lead_wake is stale.
    // Any failure-token skip (not just timeout) blames the tick.
    write_rows(
        &journal,
        &[
            tick_envelope(
                "2026-09-04T11:58:20Z",
                "pr_watch_merge",
                SCHED_LAUNCHD,
                0,
                json!("error"),
                600,
            ),
            tick_envelope(
                "2026-09-04T09:33:20Z",
                "lead_wake",
                SCHED_LAUNCHD,
                0,
                json!(null),
                900,
            ),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-04T12:00:00Z").unwrap();

    let mut rows = read_arms(&[journal], now);
    explain(&mut rows, &DaemonFacts::Unknown);
    let kw = rows.iter().find(|r| r.arm == "lead_wake").unwrap();
    assert_eq!(kw.cause.as_deref(), Some("tick_timeout"));
    assert!(
        kw.line.contains("the pr-watch tick cut this arm's phase"),
        "line: {}",
        kw.line
    );
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    // The sweep finished inside its cap and stamped the merge row ok; the
    // tick then hit its wall in a later phase. The row's ok describes the
    // phase, and the reader corrects it from the tick's end record.
    write_rows(
        &journal,
        &[
            tick_envelope(
                "2026-09-04T11:58:20Z",
                "pr_watch_merge",
                SCHED_LAUNCHD,
                3,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-04T09:33:20Z",
                "lead_wake",
                SCHED_LAUNCHD,
                0,
                json!(null),
                900,
            ),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-04T12:00:00Z").unwrap();
    let trace = TickTrace {
        end_ts_unix: Some(parse_rfc3339_unix("2026-09-04T11:59:30Z").unwrap()),
        end_phase: Some("catchup".to_string()),
        end_outcome: Some("timeout".to_string()),
        ..TickTrace::default()
    };

    let mut rows = read_arms(&[journal], now);
    explain_with_trace(&mut rows, &DaemonFacts::Unknown, &trace);
    let pm = rows.iter().find(|r| r.arm == "pr_watch_merge").unwrap();
    assert!(
        pm.failing,
        "the containing tick's timeout outranks the sweep's ok"
    );
    assert_eq!(pm.cause.as_deref(), Some("tick_timeout"));
    assert!(pm.line.contains("FAIL"), "line: {}", pm.line);
    assert!(
        pm.line.contains("ended timeout in phase catchup"),
        "line: {}",
        pm.line
    );
    // The synthesized failure is not an absence: the corrected row itself
    // was the newest healthy run, so the duration anchors to it instead
    // of claiming the journal held no healthy run.
    assert_eq!(pm.failing_for_s, Some(100));
    assert!(
        pm.line.contains("failing_for=100s") && !pm.line.contains("no_ok_in_journal"),
        "line: {}",
        pm.line
    );
    // The downstream rule now sees an honest merge row: the stale arm
    // blames the tick instead of reading unexplained.
    let kw = rows.iter().find(|r| r.arm == "lead_wake").unwrap();
    assert_eq!(kw.cause.as_deref(), Some("tick_timeout"));
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    // An end record older than the row is the PREVIOUS tick's outcome;
    // this row's own tick has not ended, so the fresh ok stands.
    write_rows(
        &journal,
        &[tick_envelope(
            "2026-09-04T11:58:20Z",
            "pr_watch_merge",
            SCHED_LAUNCHD,
            3,
            json!(null),
            600,
        )],
    );
    let now = parse_rfc3339_unix("2026-09-04T12:00:00Z").unwrap();
    let trace = TickTrace {
        end_ts_unix: Some(parse_rfc3339_unix("2026-09-04T11:50:00Z").unwrap()),
        end_phase: Some("catchup".to_string()),
        end_outcome: Some("timeout".to_string()),
        ..TickTrace::default()
    };

    let mut rows = read_arms(&[journal], now);
    explain_with_trace(&mut rows, &DaemonFacts::Unknown, &trace);
    let pm = rows.iter().find(|r| r.arm == "pr_watch_merge").unwrap();
    assert!(!pm.failing, "line: {}", pm.line);
    assert_eq!(pm.cause, None);
    assert!(pm.line.contains("ok"), "line: {}", pm.line);
    std::fs::remove_dir_all(&dir).ok();

    // The fault shape: launchd showed the job loaded and a tick
    // was running throughout, yet pr_watch_merge is stale because ticks
    // died before writing a merge row. The attempt + end records are the
    // evidence; the cause must name the phase, not blame the scheduler.
    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    write_rows(
        &journal,
        &[
            tick_envelope(
                "2026-09-04T11:30:00Z",
                "pr_watch_merge",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-04T09:33:20Z",
                "lead_wake",
                SCHED_LAUNCHD,
                0,
                json!(null),
                900,
            ),
            json!({
                "ts": "2026-09-04T11:58:00Z",
                "type": "pr_watch_tick_attempt",
                "source": "daemon",
                "data": {"pid": 32078, "phase": "entry"},
            }),
            json!({
                "ts": "2026-09-04T11:59:00Z",
                "type": "pr_watch_tick_end",
                "source": "daemon",
                "data": {"outcome": "error", "why": "self_killed",
                         "phase": "catchup", "duration_s": 60.0, "pid": 32078},
            }),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-04T12:00:00Z").unwrap();

    let mut rows = read_arms(&[journal], now);
    let trace = read_tick_trace(&[dir.join("global.jsonl")], now);
    explain_with_trace(&mut rows, &DaemonFacts::Unknown, &trace);
    let kw = rows.iter().find(|r| r.arm == "lead_wake").unwrap();
    assert_eq!(kw.cause.as_deref(), Some("tick_overdue"));
    assert!(
        kw.line.contains("the tick started and did not complete"),
        "line: {}",
        kw.line
    );
    assert!(kw.line.contains("phase catchup"), "line: {}", kw.line);
    // The CAUSE blames no tier: no "silent" wording survives. The row's
    // own `via=` scheduler label is fact, not blame, and stays.
    assert!(!kw.line.contains("silent"), "line: {}", kw.line);
    std::fs::remove_dir_all(&dir).ok();
}

/// The masked retry: a later project's healthy tick must not
/// erase an earlier project's timed-out select read. The per-project
/// fold keeps it as a retry candidate while the newest row reads clean.

/// An attempt older than twice the interval ages out, and a row whose
/// detail names no project folds under `-`.

/// The measured 2026-09-11 outage: the pr-watcher job unloaded at
/// 10:41Z and at 10:59Z the four launchd arms read 1114s, 1084s, 1123s
/// and 1113s against intervals 900, 600, 600 and 300. Three of the four
/// pass the per-arm rule; the cross-arm verdict must still red them all.
#[test]
fn flip_rows() {
    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    write_rows(
        &journal,
        &[
            tick_envelope(
                "2026-09-11T10:40:26Z",
                "lead_wake",
                SCHED_LAUNCHD,
                0,
                json!(null),
                900,
            ),
            tick_envelope(
                "2026-09-11T10:40:56Z",
                "watchdog",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-11T10:40:17Z",
                "pr_watch_merge",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-11T10:40:27Z",
                "notify_watch",
                SCHED_LAUNCHD,
                0,
                json!(null),
                300,
            ),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-11T10:59:00Z").unwrap();

    let mut rows = read_arms(&[journal], now);
    explain(
        &mut rows,
        &DaemonFacts::Up {
            uptime_s: 40_000,
            drifted: false,
        },
    );
    for arm in ["lead_wake", "watchdog", "pr_watch_merge", "notify_watch"] {
        let row = rows.iter().find(|r| r.arm == arm).unwrap();
        assert!(row.stale, "{arm} must read STALE, line: {}", row.line);
        assert!(row.line.contains("STALE"), "line: {}", row.line);
        assert!(
            row.cause.as_deref().is_some_and(|c| !c.is_empty()),
            "{arm} has no cause"
        );
    }
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    write_rows(
        &journal,
        &[
            tick_envelope(
                "2026-09-11T09:52:20Z",
                "notify_watch",
                SCHED_LAUNCHD,
                0,
                json!(null),
                300,
            ),
            tick_envelope(
                "2026-09-11T10:57:20Z",
                "lead_wake",
                SCHED_LAUNCHD,
                0,
                json!(null),
                900,
            ),
            tick_envelope(
                "2026-09-11T10:57:20Z",
                "watchdog",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-11T10:57:20Z",
                "pr_watch_merge",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-11T10:59:00Z").unwrap();

    let mut rows = read_arms(&[journal], now);
    explain(&mut rows, &DaemonFacts::Unknown);
    let nw = rows.iter().find(|r| r.arm == "notify_watch").unwrap();
    assert!(nw.stale, "notify_watch 4000s against 300 is stale");
    for arm in ["lead_wake", "watchdog", "pr_watch_merge"] {
        let row = rows.iter().find(|r| r.arm == arm).unwrap();
        assert!(!row.stale, "{arm} ticked 100s ago and reads ok");
    }
    std::fs::remove_dir_all(&dir).ok();

    // auto_continue is the only interval-bearing arm on the `session`
    // scheduler. Its silence is judged by its own rule alone - and an
    // empty journal is no silence measurement at all: the row stays
    // UNOBSERVED, which is attention without an invented cause.
    let (guard, journal) = empty_journal();
    let mut rows = read_arms(&[journal], 1_800_000_000);
    explain(&mut rows, &DaemonFacts::Unknown);
    let ac = rows.iter().find(|r| r.arm == "auto_continue").unwrap();
    assert_eq!(ac.producer_evidence, ProducerEvidence::Unobserved);
    assert!(!ac.stale, "unobserved auto_continue never reads stale");
    assert_eq!(ac.cause, None);
    drop(guard);

    let (guard, journal) = empty_journal();
    let mut rows = read_arms(&[journal], 1_800_000_000);
    explain(&mut rows, &DaemonFacts::Unknown);
    let sh = rows.iter().find(|r| r.arm == "stop_hook").unwrap();
    assert_eq!(sh.producer_evidence, ProducerEvidence::Unobserved);
    assert!(!sh.stale, "event-driven arm never reads red from quiet");
    assert_eq!(sh.cause, None, "stop_hook is never explained");
    drop(guard);

    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    // Daemon tier: reap is stale by its own rule (500s > 2x60);
    // active_backlog and retire are fresh-but-silent (400s: past their
    // own 300s run, inside 2x). All three silent together = the daemon
    // job stopped, so the two fresh rows flip and take the new cause.
    write_rows(
        &journal,
        &[
            tick_envelope(
                "2026-09-11T11:51:40Z",
                "reap",
                SCHED_DAEMON,
                0,
                json!(null),
                60,
            ),
            tick_envelope(
                "2026-09-11T11:53:20Z",
                "active_backlog",
                SCHED_DAEMON,
                0,
                json!(null),
                300,
            ),
            tick_envelope(
                "2026-09-11T11:53:20Z",
                "retire",
                SCHED_DAEMON,
                0,
                json!(null),
                300,
            ),
            tick_envelope(
                "2026-09-11T11:58:20Z",
                "pr_watch_merge",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-11T11:58:20Z",
                "lead_wake",
                SCHED_LAUNCHD,
                0,
                json!(null),
                900,
            ),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-11T12:00:00Z").unwrap();

    let mut rows = read_arms(&[journal], now);
    explain(
        &mut rows,
        &DaemonFacts::Up {
            uptime_s: 40_000,
            drifted: false,
        },
    );
    for arm in ["active_backlog", "retire"] {
        let row = rows.iter().find(|r| r.arm == arm).unwrap();
        assert_eq!(
            row.cause.as_deref(),
            Some("scheduler_down"),
            "line: {}",
            row.line
        );
        assert!(
            row.line.contains("the job is not running, the arm is fine"),
            "line: {}",
            row.line
        );
    }
    std::fs::remove_dir_all(&dir).ok();

    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    write_rows(
        &journal,
        &[
            tick_envelope(
                "2026-09-11T10:40:26Z",
                "lead_wake",
                SCHED_LAUNCHD,
                0,
                json!(null),
                900,
            ),
            tick_envelope(
                "2026-09-11T10:40:17Z",
                "pr_watch_merge",
                SCHED_LAUNCHD,
                0,
                json!(null),
                600,
            ),
            json!({
                "ts": "2026-09-11T10:58:00Z",
                "type": "pr_watch_tick_attempt",
                "source": "daemon",
                "data": {"pid": 32078, "phase": "entry"},
            }),
            json!({
                "ts": "2026-09-11T10:58:30Z",
                "type": "pr_watch_tick_end",
                "source": "daemon",
                "data": {"outcome": "error", "why": "self_killed",
                         "phase": "catchup", "duration_s": 30.0, "pid": 32078},
            }),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-11T10:59:00Z").unwrap();

    let mut rows = read_arms(&[journal], now);
    let trace = read_tick_trace(&[dir.join("global.jsonl")], now);
    explain_with_trace(&mut rows, &DaemonFacts::Unknown, &trace);
    let kw = rows.iter().find(|r| r.arm == "lead_wake").unwrap();
    assert!(kw.stale, "line: {}", kw.line);
    assert_eq!(kw.cause.as_deref(), Some("tick_overdue"));
    assert!(
        kw.line.contains("the tick started and did not complete"),
        "line: {}",
        kw.line
    );
    assert_ne!(kw.cause.as_deref(), Some("scheduler_down"));
    std::fs::remove_dir_all(&dir).ok();

    // Three observed-stale daemon arms (900s against intervals 60/300),
    // but the daemon is up 100s - inside reap's first window (2x60).
    // daemon_young un-flips them, and the cross-arm verdict must not
    // survive it. Observed receipts are what make this a staleness
    // question at all; an unobserved row would never enter the ladder.
    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    write_rows(
        &journal,
        &[
            tick_envelope(
                "2026-09-11T11:45:00Z",
                "reap",
                SCHED_DAEMON,
                0,
                json!(null),
                60,
            ),
            tick_envelope(
                "2026-09-11T11:45:00Z",
                "active_backlog",
                SCHED_DAEMON,
                0,
                json!(null),
                300,
            ),
            tick_envelope(
                "2026-09-11T11:45:00Z",
                "retire",
                SCHED_DAEMON,
                0,
                json!(null),
                300,
            ),
        ],
    );
    let mut rows = read_arms(
        &[journal],
        parse_rfc3339_unix("2026-09-11T12:00:00Z").unwrap(),
    );
    explain(
        &mut rows,
        &DaemonFacts::Up {
            uptime_s: 100,
            drifted: false,
        },
    );
    for arm in ["active_backlog", "reap", "retire"] {
        let row = rows.iter().find(|r| r.arm == arm).unwrap();
        assert_eq!(row.producer_evidence, ProducerEvidence::Observed);
        assert!(!row.stale, "{arm} pends inside the young window");
        assert_eq!(row.cause.as_deref(), Some("daemon_young"));
        assert_ne!(row.cause.as_deref(), Some("scheduler_down"));
    }
    std::fs::remove_dir_all(&dir).ok();

    // Measured live at 2026-09-11T11:37Z: the positive control for a
    // false red.
    let dir = temp_dir();
    let journal = dir.join("global.jsonl");
    write_rows(
        &journal,
        &[
            tick_envelope(
                "2026-09-11T10:49:20Z",
                "lead_wake",
                SCHED_LAUNCHD,
                1,
                json!(null),
                900,
            ),
            tick_envelope(
                "2026-09-11T10:52:52Z",
                "watchdog",
                SCHED_LAUNCHD,
                1,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-11T10:47:40Z",
                "pr_watch_merge",
                SCHED_LAUNCHD,
                1,
                json!(null),
                600,
            ),
            tick_envelope(
                "2026-09-11T10:49:51Z",
                "notify_watch",
                SCHED_LAUNCHD,
                1,
                json!(null),
                300,
            ),
        ],
    );
    let now = parse_rfc3339_unix("2026-09-11T10:59:00Z").unwrap();

    let mut rows = read_arms(&[journal], now);
    explain(
        &mut rows,
        &DaemonFacts::Up {
            uptime_s: 40_000,
            drifted: false,
        },
    );
    for arm in ["lead_wake", "watchdog", "pr_watch_merge", "notify_watch"] {
        let row = rows.iter().find(|r| r.arm == arm).unwrap();
        assert!(!row.stale, "{arm} must read ok, line: {}", row.line);
        assert_eq!(row.cause, None);
    }
    std::fs::remove_dir_all(&dir).ok();
}

fn append_envelopes(path: &Path, rows: &[Value]) {
    for row in rows {
        crate::event_store::append_envelope(path, &serde_json::to_string(row).unwrap(), None)
            .unwrap();
    }
}

/// One control-plane tick row the store writer accepts (schema-required
/// fields present) and the folds read.
fn store_tick(ts: &str, arm: &str, acted: u64, skip: Value, detail: Value) -> Value {
    json!({
        "ts": ts,
        "type": EVENT_TYPE,
        "source": "loop",
        "data": {
            "arm": arm,
            "scheduler": SCHED_LAUNCHD,
            "acted": acted,
            "skip_reason": skip,
            "detail": detail,
            "interval_s": 21_600u64,
        }
    })
}

fn arm_row<'a>(rows: &'a [ArmStatus], name: &str) -> &'a ArmStatus {
    rows.iter()
        .find(|r| r.arm == name)
        .unwrap_or_else(|| panic!("no {name} row"))
}

/// The store reduction must fold to the exact verdicts the raw-text fold
/// produces: same newest, same newest-ok, same tie winner, same starved
/// mark, same retry set. This is the contract that lets `fno agent
/// status` answer from the store index instead of parsing seven days of
/// tick rows.
#[test]
fn store_reduced_fold_matches_raw_journal_fold() {
    let dir = temp_dir();
    let store = dir.join("events.jsonl");
    let raw = dir.join("raw-events.jsonl");
    // One clock read: stamp_ago truncates to the second, so a second
    // stamp_ago(1_800) at assert time could land a second later than
    // the ts the row actually carries.
    let heal_ts = stamp_ago(1_800);
    let rows = vec![
        store_tick(&stamp_ago(10_800), "alpha", 0, json!(null), json!(null)),
        store_tick(&stamp_ago(3_600), "alpha", 0, json!("error"), json!(null)),
        store_tick(&stamp_ago(7_200), "beta", 0, json!(null), json!(null)),
        store_tick(&stamp_ago(7_200), "beta", 1, json!(null), json!(null)),
        store_tick(&stamp_ago(36_000), "gamma", 0, json!(null), json!(null)),
        store_tick(&stamp_ago(32_400), "gamma", 0, json!(null), json!(null)),
        store_tick(&stamp_ago(9_000), "heal", 0, json!(null), json!(null)),
        store_tick(
            &stamp_ago(5_400),
            "auto_continue",
            0,
            json!(SELECT_UNMEASURED),
            json!("project=beacon bound=30s: selection timed out"),
        ),
        json!({
            "ts": heal_ts.as_str(),
            "type": HEAL_TICK_TYPE,
            "source": "pr-heal",
            "data": {"seen": 3, "unknown": 0, "dry_run": 0, "rebased": 1},
        }),
    ];
    append_envelopes(&store, &rows);
    write_rows(&raw, &rows);
    let now = parse_rfc3339_unix(&stamp_ago(0)).unwrap();

    let reduced = read_arms_starved(&[store.clone()], now);
    let raw_fold = read_arms_starved(&[raw.clone()], now);
    let reduced_lines: Vec<String> = reduced.iter().map(render_row).collect();
    let raw_lines: Vec<String> = raw_fold.iter().map(render_row).collect();
    assert_eq!(reduced_lines, raw_lines, "store and raw folds disagree");

    // The verdicts the parity must actually exercise, not just echo:
    let alpha = arm_row(&reduced, "alpha");
    assert_eq!(alpha.acted, Some(0), "newest tick's acted wins");
    assert_eq!(alpha.skip_reason.as_deref(), Some("error"));
    assert!(!alpha.starved, "an explaining skip keeps the arm unstarved");
    let beta = arm_row(&reduced, "beta");
    assert_eq!(beta.acted, Some(1), "the later tie row wins");
    let gamma = arm_row(&reduced, "gamma");
    assert!(gamma.starved, "silent zero ticks starve the arm");
    let heal = arm_row(&reduced, "heal");
    assert_eq!(heal.last_ts.as_deref(), Some(heal_ts.as_str()));
    let cont = arm_row(&reduced, "auto_continue");
    assert!(
        !cont.retries.is_empty(),
        "select-unmeasured keeps its retry set"
    );

    // The served-fold parity: the payload the daemon serves over
    // `agent.status` folds to the same rows the store and raw folds
    // produce, so a status client answers from the payload with no
    // store scan of its own.
    let home = crate::paths::AgentsHome::at(dir.clone());
    let journal_list = journals(&home);
    let (state, _last) = seed_arm_fold(&journal_list, now).expect("store-backed home seeds a fold");
    let served = served_from_state(
        &state,
        journal_list
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
    );
    let (served_arms, served_trace) =
        arms_from_served(&served, &home, now).expect("served fold assembles");
    let served_lines: Vec<String> = served_arms.iter().map(render_row).collect();
    assert_eq!(
        served_lines, raw_lines,
        "served fold must fold to the raw text path's rows"
    );
    // The trace facts ride the fold: these rows carry no trace record,
    // so the served trace stays empty.
    assert_eq!(served.trace.attempt_ts_unix, None);
    assert_eq!(served_trace.end_ts_unix, None);
}

/// A served fold naming journals this reader does not fold is refused:
/// a daemon on another home must never answer for this machine's arms.
#[test]
fn served_fold_with_foreign_journals_is_refused() {
    let dir = temp_dir();
    append_envelopes(
        &dir.join("events.jsonl"),
        &[store_tick(
            &stamp_ago(3_600),
            "alpha",
            0,
            json!(null),
            json!(null),
        )],
    );
    let home = crate::paths::AgentsHome::at(dir.clone());
    let now = parse_rfc3339_unix(&stamp_ago(0)).unwrap();
    let journal_list = journals(&home);
    let (state, _last) = seed_arm_fold(&journal_list, now).expect("fold computes");
    let served = served_from_state(
        &state,
        journal_list
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
    );
    let other = crate::paths::AgentsHome::at(dir.join("elsewhere"));
    assert!(
        arms_from_served(&served, &other, now).is_none(),
        "a fold for another home's journals is refused"
    );
}

fn fold_json(state: &ArmFoldState) -> Value {
    serde_json::to_value(state).unwrap()
}

#[test]
fn a_prune_rebuilds_the_fold_from_the_window_and_a_tail_read_skips_other_types() {
    let home = crate::paths::AgentsHome::at(temp_dir().join("agents"));
    let journal_list = journals(&home);
    let journal = &journal_list[0];
    let tick = |ago: u64, arm: &str| store_tick(&stamp_ago(ago), arm, 1, json!(null), json!(null));
    let checkin = json!({"ts": stamp_ago(50), "type": "lead_checkin", "source": "loop",
                         "data": {"scope": "x-aaaa", "change": "noise"}});
    append_envelopes(journal, &[tick(90, "alpha"), checkin.clone()]);
    let now = parse_rfc3339_unix(&stamp_ago(0)).unwrap();
    let (mut state, mut last) = seed_arm_fold(&journal_list, now).expect("a store seeds");

    let store = crate::event_store::store_path(journal);
    let fold_rows = crate::event_store::store_tail_rows(&store, 0, ARM_ROW_TYPES).unwrap();
    assert_eq!(
        fold_rows.len(),
        1,
        "a row of another type is never handed back"
    );

    append_envelopes(journal, &[tick(40, "beta")]);
    assert!(refresh_arm_fold(&mut state, &journal_list, &mut last, now));
    rusqlite::Connection::open(&store)
        .unwrap()
        .execute(
            "INSERT INTO events_meta (key, value) VALUES ('telemetry_pruned_ms', '99')
             ON CONFLICT(key) DO UPDATE SET value = value + 1",
            [],
        )
        .unwrap();
    append_envelopes(journal, &[tick(30, "gamma")]);
    assert!(refresh_arm_fold(&mut state, &journal_list, &mut last, now));
    let (fresh, _) = seed_arm_fold(&journal_list, now).unwrap();
    assert_eq!(fold_json(&state), fold_json(&fresh));
    for arm in ["alpha", "beta", "gamma"] {
        assert!(state.newest.contains_key(arm), "{arm} is folded");
    }
}

#[test]
fn a_tick_on_a_reused_rowid_survives_a_prune_that_dropped_the_top_row() {
    let home = crate::paths::AgentsHome::at(temp_dir().join("agents"));
    let journal_list = journals(&home);
    let journal = &journal_list[0];
    let tick = |ago: u64, arm: &str| store_tick(&stamp_ago(ago), arm, 1, json!(null), json!(null));
    append_envelopes(journal, &[tick(30 * 86_400, "alpha")]);
    let now = parse_rfc3339_unix(&stamp_ago(0)).unwrap();
    let (mut state, mut last) = seed_arm_fold(&journal_list, now).expect("a store seeds");

    let store = crate::event_store::store_path(journal);
    crate::event_store::import_all(journal).unwrap();
    assert_eq!(
        crate::event_store::store_max_seq(&store).unwrap(),
        0,
        "the pass pruned the only row"
    );
    append_envelopes(journal, &[tick(10, "beta")]);
    assert!(refresh_arm_fold(&mut state, &journal_list, &mut last, now));
    assert!(state.newest.contains_key("beta"));
    assert!(state.max_ts.contains_key("beta"));
}
