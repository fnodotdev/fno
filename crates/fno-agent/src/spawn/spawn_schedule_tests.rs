use super::*;

fn now_utc() -> DateTime<Utc> {
    // Between the two sample instants below: 21:00Z stays today,
    // 18:00Z rolls to tomorrow.
    Utc.with_ymd_and_hms(2026, 11, 4, 19, 0, 0).unwrap()
}

fn now_local_fixed() -> DateTime<Local> {
    // A fixed-offset local so the bare-time tests do not depend on the
    // machine zone: UTC+1, 2026-11-04 21:00 local.
    Local.with_ymd_and_hms(2026, 11, 4, 21, 0, 0).unwrap()
}

fn parse(input: &str) -> Result<DateTime<Utc>, WhenParseError> {
    parse_when(input, now_utc(), now_local_fixed())
}

#[test]
fn rfc3339_parses_to_utc() {
    let t = parse("2026-11-05T06:00:00Z").unwrap();
    assert_eq!(t, Utc.with_ymd_and_hms(2026, 11, 5, 6, 0, 0).unwrap());
}

#[test]
fn utc_suffix_parses_and_rolls_past_times_to_tomorrow() {
    // 21:00Z is one hour in the future: stays today.
    let t = parse("21:00Z").unwrap();
    assert_eq!(t, Utc.with_ymd_and_hms(2026, 11, 4, 21, 0, 0).unwrap());
    // 18:00Z is one hour past: rolls to tomorrow.
    let t = parse("18:00Z").unwrap();
    assert_eq!(t, Utc.with_ymd_and_hms(2026, 11, 5, 18, 0, 0).unwrap());
}

#[test]
fn iana_zone_resolves_through_its_offset() {
    // 12:00 PT on 2026-11-04 is 20:00 UTC (PST, UTC-8).
    let t = parse("12:00 America/Los_Angeles").unwrap();
    assert_eq!(t, Utc.with_ymd_and_hms(2026, 11, 4, 20, 0, 0).unwrap());
}

#[test]
fn abbreviation_maps_to_iana() {
    let t = parse("12:00 PT").unwrap();
    assert_eq!(t, Utc.with_ymd_and_hms(2026, 11, 4, 20, 0, 0).unwrap());
}

#[test]
fn bare_time_resolves_in_the_machine_zone() {
    // The machine zone decides the instant, so the test pins the shape,
    // not the absolute time: a bare time lands at that wall clock on the
    // local date, today or rolled to tomorrow when already past.
    let t = parse("12:00").unwrap();
    let local = t.with_timezone(&Local);
    assert_eq!(local.format("%H:%M").to_string(), "12:00");
    let today_or_tomorrow = now_local_fixed().date_naive();
    assert!(
        local.date_naive() == today_or_tomorrow
            || local.date_naive() == today_or_tomorrow.succ_opt().unwrap(),
        "bare time landed on {local}, not today or tomorrow"
    );
}

#[test]
fn fall_back_ambiguity_refuses_naming_both_instants() {
    // America/New_York fell back on 2026-11-01 at 02:00 local; 01:30
    // happens twice. The plan pins 2026-11-04, so resolve on the real
    // fall-back date through a custom now.
    let now = Utc.with_ymd_and_hms(2026, 11, 1, 5, 0, 0).unwrap();
    let local = Local.with_ymd_and_hms(2026, 11, 1, 1, 0, 0).unwrap();
    let err = parse_when("01:30 America/New_York", now, local).unwrap_err();
    let text = err.to_string();
    assert!(text.contains("ambiguous"), "got: {text}");
    assert!(
        text.contains("05:30") && text.contains("06:30"),
        "got: {text}"
    );
}

#[test]
fn dst_gap_refuses_naming_the_next_valid_time() {
    // America/New_York sprang forward 2027-03-14 at 02:00 local; 02:30
    // does not exist. Pin the date through the local argument.
    let now = Utc.with_ymd_and_hms(2027, 3, 14, 6, 0, 0).unwrap();
    let local = Local.with_ymd_and_hms(2027, 3, 14, 2, 0, 0).unwrap();
    let err = parse_when("02:30 America/New_York", now, local).unwrap_err();
    let text = err.to_string();
    assert!(text.contains("DST gap"), "got: {text}");
    assert!(text.contains("03:"), "got: {text}");
}

#[test]
fn malformed_time_refuses() {
    assert!(parse("25:00").is_err());
    assert!(parse("abc").is_err());
    assert!(parse("12:00 Nowhere/None").is_err());
}

#[test]
fn intervals_accept_words_and_durations_and_refuse_junk() {
    assert_eq!(parse_interval("weekly").unwrap(), 7 * 24 * 3600);
    assert_eq!(parse_interval("daily").unwrap(), 24 * 3600);
    assert_eq!(parse_interval("2h").unwrap(), 7200);
    assert!(parse_interval("fortnight").is_err());
    assert!(parse_interval("0m").is_err());
}

#[test]
fn tomorrow_note_fires_only_on_the_next_local_date() {
    let now_local = now_local_fixed();
    let fire_tomorrow = Utc.with_ymd_and_hms(2026, 11, 5, 12, 0, 0).unwrap();
    let fire_later = Utc.with_ymd_and_hms(2026, 11, 9, 12, 0, 0).unwrap();
    assert_eq!(tomorrow_note(fire_tomorrow, now_local), Some("tomorrow"));
    assert_eq!(tomorrow_note(fire_later, now_local), None);
}

#[test]
fn store_round_trips_a_row_in_a_sandbox_home() {
    let home = AgentsHome::at(
        std::env::temp_dir().join(format!("x5b38-sched-test-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(home.root());
    std::fs::create_dir_all(home.root()).unwrap();
    let mut row = ScheduledSpawn {
        id: String::new(),
        fire_at_utc: Some(now_utc() + chrono::Duration::hours(2)),
        trigger: Trigger::Every {
            interval_secs: 3600,
        },
        grace_secs: DEFAULT_GRACE_SECS,
        force: true,
        node: Some("demo-node".into()),
        argv: vec![
            "w1".into(),
            "/fno:target demo-node".into(),
            "--at".into(),
            "3".into(),
        ],
        cwd: PathBuf::from("/tmp/proj"),
        scheduler_session: "t-scheduler".into(),
        state: RowState::Pending,
        last_gate_reading: None,
        created_at_utc: now_utc(),
        last_attempt_utc: None,
    };
    insert(&home, &mut row).unwrap();
    assert!(row.id.starts_with("ss-"));

    let listed = list(&home).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed.first(), Some(&row));

    let due_rows = due(&home, now_utc()).unwrap();
    assert!(due_rows.is_empty());
    let due_rows = due(&home, now_utc() + chrono::Duration::hours(3)).unwrap();
    assert_eq!(due_rows.len(), 1);

    record_attempt(&home, &row.id, Some("seat cap full"), now_utc()).unwrap();
    let after = get(&home, &row.id).unwrap();
    assert_eq!(after.last_gate_reading.as_deref(), Some("seat cap full"));
    assert_eq!(after.state, RowState::Pending);

    requeue(&home, &row.id, now_utc() + chrono::Duration::hours(5)).unwrap();
    let requeued = get(&home, &row.id).unwrap();
    assert_eq!(requeued.state, RowState::Pending);
    // requeue refuses a non-every row
    let mut at_row = row.clone();
    at_row.id = String::new();
    at_row.trigger = Trigger::At;
    insert(&home, &mut at_row).unwrap();
    assert!(requeue(&home, &at_row.id, now_utc()).is_err());

    let cancelled = cancel(&home, &row.id).unwrap();
    assert_eq!(cancelled.state, RowState::Pending);
    assert_eq!(get(&home, &row.id).unwrap().state, RowState::Cancelled);
    let _ = std::fs::remove_dir_all(home.root());
}

#[test]
fn scan_records_schedule_flags_before_the_name_and_strip_keeps_the_tail() {
    let args: Vec<String> = [
        "--harness",
        "claude",
        "--when",
        "20:00Z",
        "--force",
        "w1",
        "/fno:target demo-node",
        "--argv",
        "--",
        "claude",
        "--when=never",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let (req, name_index, name_flag) = scan_spawn_argv(&args);
    assert_eq!(req.when.as_deref(), Some("20:00Z"));
    assert!(req.trigger);
    assert!(req.grace.is_none());
    assert_eq!(name_flag, None);
    assert_eq!(args.get(name_index).map(String::as_str), Some("w1"));
    let stripped = strip_schedule_flags(&args);
    // The schedule flags and the force bit drop; the harness passthrough
    // after --argv keeps even a --when spelling verbatim.
    assert!(!stripped.contains(&"--when".to_string()));
    assert!(!stripped.contains(&"--force".to_string()));
    assert!(stripped.contains(&"--when=never".to_string()));
    assert!(stripped.contains(&"claude".to_string()));
}

#[test]
fn a_plain_spawn_carries_no_schedule_request() {
    let args: Vec<String> = ["w1", "/fno:target demo-node", "--at", "3"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (req, name_index, name_flag) = scan_spawn_argv(&args);
    assert!(!req.trigger);
    assert!(!req.list);
    assert!(req.cancel.is_none());
    assert_eq!(name_index, 0);
    assert_eq!(name_flag, None);
}

#[test]
fn cancel_unknown_id_names_the_list_command() {
    let home = AgentsHome::at(
        std::env::temp_dir().join(format!("x5b38-sched-miss-{}", std::process::id())),
    );
    std::fs::create_dir_all(home.root()).unwrap();
    let err = cancel(&home, "ss-absent").unwrap_err();
    let text = err.to_string();
    assert!(text.contains("ss-absent"), "got: {text}");
    assert!(text.contains("--list-scheduled"), "got: {text}");
    let _ = std::fs::remove_dir_all(home.root());
}
