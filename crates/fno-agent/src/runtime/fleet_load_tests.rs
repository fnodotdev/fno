use super::*;
use chrono::TimeZone;
use std::path::Path;
use std::sync::Mutex;

static ENV_LOCK: std::sync::LazyLock<&'static Mutex<()>> =
    std::sync::LazyLock::new(crate::claims::test_env_lock);

/// Pins FNO_AGENT_HOME for one AgentsHome::from_env() read.
fn pinned_home(dir: &Path) -> AgentsHome {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: single-threaded relative to other env reads via ENV_LOCK.
    std::env::set_var("FNO_AGENT_HOME", dir.join("fno").join("agents"));
    AgentsHome::from_env()
}

fn tmp_dir(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("fno-fleet-load-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn tick(ts: &str, load: &str) -> String {
    format!(
            "{{\"ts\":\"{ts}\",\"type\":\"control_plane_tick\",\"source\":\"loop\",\"data\":{{\"arm\":\"machine_watch\",\"scheduler\":\"daemon\",\"acted\":1,\"interval_s\":300,\"skip_reason\":null,\"detail\":\"machine 50.0% of band 90% (6.0 of 12.00 cores) -> calm; load_15m {load}, 4 runnable of 662 processes\"}}}}\n"
        )
}

fn write_lines(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
}

fn roots(dir: &Path) -> Roots {
    Roots {
        claude_projects: dir.join("projects"),
        codex_sessions: Some(dir.join("codex")),
        bus_log: dir.join("bus/messages.jsonl"),
    }
}

fn stamp(hour: u32, minute: u32) -> String {
    let base = Utc.with_ymd_and_hms(2026, 8, 30, 0, 0, 0).unwrap();
    let dt = base + chrono::Duration::hours(hour as i64) + chrono::Duration::minutes(minute as i64);
    dt.format("%Y-%m-%dT%H:%M:00Z").to_string()
}

fn claude_user(ts: &str, text: &str) -> String {
    format!("{{\"type\":\"user\",\"timestamp\":\"{ts}\",\"message\":{{\"content\":\"{text}\"}}}}\n")
}

/// The curve corpus: 30 hours. Hours 0-9 hold 5 active sessions at load
/// 50, hours 10-19 hold 15 at 100, hours 20-29 hold 25 at 250, plus two
/// slowdown turns whose nearest readings read 240 and 260. One extra
/// tick sits in the current hour when the test's `now` reads 2026-09-02,
/// and never enters a bucket.
fn build_curve_fixture(tag: &str) -> PathBuf {
    let dir = tmp_dir(tag);
    let home = dir.join("fno").join("agents");
    let mut journal = String::new();
    for h in 0..30u32 {
        let load = match h {
            0..=9 => "50.0",
            10..=19 => "100.0",
            _ => "250.0",
        };
        journal.push_str(&tick(&stamp(h, 5), load));
    }
    // Two ticks that make the slowdown nearest-readings read 240/260,
    // and one in the never-bucketed current hour (2026-09-02T00).
    journal.push_str(&tick(&stamp(2, 10), "240.0"));
    journal.push_str(&tick(&stamp(12, 15), "260.0"));
    journal.push_str(&tick(&stamp(72, 5), "900.0"));
    // Two operator slowdown turns.
    journal.push_str(&format!(
        "{{\"ts\":\"{}\",\"kind\":\"spawn_gate_refused\",\"data\":{{}}}}\n",
        stamp(5, 20)
    ));
    write_lines(&home.join("events.jsonl"), &journal);
    // Transcripts: 5, 15 and 25 claude files, one active hour per group.
    let projects = dir.join("projects").join("-proj");
    for g in 0..3u32 {
        for f in 0..(5 + g * 10) {
            let mut lines = String::new();
            for h in (g * 10)..(g * 10 + 10) {
                lines.push_str(&claude_user(&stamp(h, 15), &format!("hello {f}")));
            }
            write_lines(
                &projects.join(format!("{:02}-g{f}.jsonl", g * 10 + f)),
                &lines,
            );
        }
    }
    // One transcript carrying both slowdown turns.
    write_lines(
        &projects.join("99-slow.jsonl"),
        &format!(
            "{}{}",
            claude_user(&stamp(2, 30), "everything is so slow"),
            claude_user(&stamp(12, 35), "everything is so slow")
        ),
    );
    dir
}

fn inputs(dir: &Path, home: AgentsHome, budget: Option<u64>) -> Inputs {
    Inputs {
        home,
        state_dir: dir.join("fno"),
        roots: roots(dir),
        now: Utc.with_ymd_and_hms(2026, 9, 2, 0, 0, 0).unwrap(),
        window_days: 30,
        budget,
    }
}

#[test]
fn ac5_threshold_curve_cap_from_slowdowns() {
    let dir = build_curve_fixture("ac5");
    let home = pinned_home(&dir);
    let report = analyze(&inputs(&dir, home, None));
    assert_eq!(report.threshold, Some(240.0));
    let buckets = report.curve.as_ref().expect("curve computed");
    let b_2029 = buckets.iter().find(|b| b.label == "20-29").unwrap();
    let b_1019 = buckets.iter().find(|b| b.label == "10-19").unwrap();
    assert_eq!(b_2029.hours, 10);
    assert_eq!(b_1019.hours, 10);
    assert_eq!(b_2029.load_15m_median, Some(250.0));
    assert_eq!(b_1019.load_15m_median, Some(100.0));
    assert_eq!(report.cap, Some(19));
    assert!(
        report
            .cap_reason
            .contains("the 10-19 bucket's median load stays under the threshold"),
        "cap reason names the under bucket: {}",
        report.cap_reason
    );
    let text = render_text(&report);
    assert!(text.contains("suggested cap: 19 sessions active"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_events_excludes_rows_older_than_the_window() {
    let dir = tmp_dir("since");
    let home_dir = dir.join("home");
    // Relative to the clock: a store sync prunes ephemeral rows past the TTL,
    // so a fixed past date would vanish before the window ever applied.
    let secs = chrono::SecondsFormat::Secs;
    let old = (Utc::now() - chrono::Duration::days(10)).to_rfc3339_opts(secs, true);
    let recent_dt = Utc::now() - chrono::Duration::hours(1);
    write_lines(
        &home_dir.join("events.jsonl"),
        &format!(
            "{}{}",
            tick(&old, "70.0"),
            tick(&recent_dt.to_rfc3339_opts(secs, true), "80.0")
        ),
    );
    let home = AgentsHome::at(&home_dir);
    crate::event_store::sync(&home.events_jsonl()).unwrap();
    let floor = Utc::now() - chrono::Duration::days(5);
    let pass = read_events(&home, floor.timestamp_millis());
    let kept: Vec<i64> = pass.readings.iter().map(|r| r.ts_ms / 1000).collect();
    assert_eq!(kept, vec![recent_dt.timestamp()]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ac7_reworded_detail_counts_unrecognized_never_zero() {
    let dir = tmp_dir("ac7");
    let home_dir = dir.join("fno").join("agents");
    write_lines(
            &home_dir.join("events.jsonl"),
            &format!(
                "{{\"ts\":\"{}\",\"type\":\"control_plane_tick\",\"source\":\"loop\",\"data\":{{\"arm\":\"machine_watch\",\"scheduler\":\"daemon\",\"acted\":1,\"interval_s\":300,\"skip_reason\":null,\"detail\":\"machine heavy above band 90%; load_15m high, plenty runnable of many processes\"}}}}\n",
                stamp(0, 5)
            ),
        );
    let home = pinned_home(&dir);
    let report = analyze(&inputs(&dir, home, None));
    assert_eq!(report.coverage.unrecognized, 1);
    assert!(
        report.hours.iter().all(|h| h.load_15m_median.is_none()),
        "a reworded sentence never plots a zero"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
