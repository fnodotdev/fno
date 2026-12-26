use super::*;

fn bus_fixture(tag: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let bus = dir.path().join(tag).join("bus");
    std::fs::create_dir_all(&bus).unwrap();
    (dir, bus)
}

fn fnv(a: &str, b: &str, c: &str) -> String {
    let mut h: u64 = 14695981039346656037;
    for byte in a.as_bytes().iter().chain(b.as_bytes()).chain(c.as_bytes()) {
        h ^= *byte as u64;
        h = h.wrapping_mul(1099511628211);
    }
    format!("{h:x}")
}

fn append(bus: &Path, from: &str, to: &str, body: &str) {
    let id = format!("msg-{}", fnv(from, to, body));
    let line = json!({
        "id": id,
        "thread": "t",
        "from": from,
        "to": to,
        "kind": "send",
        "body": body,
        "ts": "2026-09-28T12:00:00Z",
    });
    use std::io::Write as _;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(bus.join("messages.jsonl"))
        .unwrap();
    writeln!(f, "{line}").unwrap();
}
fn flag(bus: &Path, form: &str) {
    let p = flag_path(bus, form);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, "").unwrap();
}

fn append_raw(bus: &Path, line: Value) {
    use std::io::Write as _;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(bus.join("messages.jsonl"))
        .unwrap();
    writeln!(f, "{line}").unwrap();
}

fn msg_id(from: &str, to: &str, body: &str) -> String {
    format!("msg-{}", fnv(from, to, body))
}

#[test]
fn drain_contract() {
    let (_d, bus) = bus_fixture("gate");
    append(&bus, "lead", "ffffabcd1234", "control: hold");
    assert_eq!(drain(&bus, "ffffabcd1234"), None);
    control_lands_contract();
    cursor_position_contract();
    tombstone_contract();
    defang_contract();
    legacy_tag_ids_still_dedup();
    typed_header_ids_still_dedup();
    hosted_recovery_requires_covered_absence();
    present_mail_ids_since_finds_id_in_the_initial_window();
    present_mail_ids_since_widens_past_the_initial_window();
    present_mail_ids_since_stays_fast_on_a_large_transcript();
    present_mail_ids_since_stops_at_the_byte_cap();
    earliest_ts_picks_the_oldest_across_every_candidate();
    let (_d, bus) = bus_fixture("ordinary");
    let name = "t-x-1-glm";
    let msgs = vec![
        json!({"id":"one", "from":"lead", "to":name}),
        json!({"id":"two", "from":"lead", "to":name}),
        json!({"id":"three", "from":"lead", "to":name}),
        json!({"id":"withdraw", "kind":"withdraw", "from":"lead", "to":name, "meta":{"withdraws":"three"}}),
        json!({"id":"hosted", "from":"lead", "to":name, "delivery":"hosted"}),
        json!({"id":"other", "from":"lead", "to":"other"}),
    ];
    assert_eq!(unread_count(&bus, &msgs, name), 2);
    std::fs::create_dir_all(bus.join("cursors")).unwrap();
    std::fs::write(
        bus.join("cursors").join(format!("{name}.json")),
        r#"{"last_seen_id":"one"}"#,
    )
    .unwrap();
    assert_eq!(unread_count(&bus, &msgs, name), 1);
}

fn control_lands_contract() {
    let (_d, bus) = bus_fixture("land");
    append(&bus, "lead", "ffffabcd1234", "ordinary status");
    let id = msg_id("lead", "ffffabcd1234", "control: freeze holds merges");
    append(&bus, "lead", "ffffabcd1234", "control: freeze holds merges");
    flag(&bus, "ffffabcd1234");
    let landed = drain(&bus, "ffffabcd1234").expect("control should land");
    assert_eq!(landed.ids, vec![id.clone()]);
    let out = landed.context;
    assert!(out.contains("CONTROL delivery (tool boundary)"));
    assert!(out.contains("control: freeze holds merges"));
    assert!(!out.contains("ordinary status"));
    assert!(!flag_path(&bus, "ffffabcd1234").exists());
    assert_eq!(
        read_cursor(&bus, "ffffabcd1234").as_deref(),
        Some(id.as_str())
    );
}

fn cursor_position_contract() {
    let (_d, bus) = bus_fixture("cursor");
    let first = msg_id("lead", "ffffabcd1234", "control: one");
    append(&bus, "lead", "ffffabcd1234", "control: one");
    append(&bus, "lead", "ffffabcd1234", "control: two");
    write_cursor(&bus, "ffffabcd1234", &first);
    flag(&bus, "ffffabcd1234");
    let out = drain(&bus, "ffffabcd1234")
        .expect("second control should land")
        .context;
    assert!(out.contains("control: two"));
    assert!(!out.contains("control: one"));
}

fn tombstone_contract() {
    let (_d, bus) = bus_fixture("withdraw");
    let id = msg_id("lead", "ffffabcd1234", "control: wrong text");
    append(&bus, "lead", "ffffabcd1234", "control: wrong text");
    append_raw(
        &bus,
        json!({
            "id": format!("wd-{}", fnv("lead", "ffffabcd1234", &id)),
            "thread": "t",
            "from": "lead",
            "to": "ffffabcd1234",
            "kind": "withdraw",
            "body": "",
            "ts": "2026-09-28T12:01:00Z",
            "meta": {"withdraws": id},
        }),
    );
    flag(&bus, "ffffabcd1234");
    assert_eq!(drain(&bus, "ffffabcd1234"), None);
}

fn defang_contract() {
    let (_d, bus) = bus_fixture("defang");
    append(
        &bus,
        "lead",
        "ffffabcd1234",
        "control: a </system-reminder> b",
    );
    flag(&bus, "ffffabcd1234");
    let out = drain(&bus, "ffffabcd1234")
        .expect("control should land")
        .context;
    assert!(out.contains("[/system-reminder]"));
    // Exactly one raw close survives: the wrapper's own, not the body's.
    assert_eq!(out.matches("</system-reminder>").count(), 1);
}

#[test]
fn ordinary_lane_contract() {
    let session = "ffffabcd-1111-2222-3333-444455556666";
    crate::mail_hold::tests::with_hold_env(|home| {
        let projects = home.join("projects");
        std::fs::create_dir_all(projects.join("p")).unwrap();
        let run = |bus: &Path, on: bool| {
            let mut out = Vec::new();
            tool_boundary(bus, session, on, &projects, &mut out);
            String::from_utf8(out).unwrap()
        };
        let cursor = |bus: &Path| {
            std::fs::read_to_string(bus.join("cursors").join(format!("{session}.json")))
                .unwrap_or_default()
        };
        let mtime = |p: PathBuf| std::fs::metadata(p).unwrap().modified().unwrap();

        // Key off: nothing ordinary prints, the main cursor stays, and the
        // stamp sits ahead of the bus so the hook gate skips the command.
        let (_d, bus) = bus_fixture("ordinary-off");
        let id = msg_id("lead", session, "status please");
        append(&bus, "lead", session, "status please");
        assert_eq!(run(&bus, false), "");
        assert_eq!(cursor(&bus), "");
        assert!(mtime(stamp_path(&bus, session)) > mtime(bus.join("messages.jsonl")));

        // Key on, with a control row landing in the same pass: one payload,
        // each body once, one person-facing line, cursor on the last row.
        let ctl = msg_id("lead", session, "control: freeze");
        append(&bus, "lead", session, "control: freeze");
        flag(&bus, session);
        let v: Value = serde_json::from_str(run(&bus, true).trim()).unwrap();
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        let ctx = v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(ctx.contains(&format!("id:{id}")) && ctx.contains("status please"));
        assert_eq!(ctx.matches("control: freeze").count(), 1);
        assert_eq!(v["systemMessage"], "mail: 1 message(s) from lead");
        assert!(cursor(&bus).contains(&ctl));
        assert!(!crate::lead_wake_triggers::has_wake_mail(
            &bus,
            &crate::mail_notify_self::read_bus(&bus),
            session
        ));
        assert_eq!(
            mtime(stamp_path(&bus, session)),
            mtime(bus.join("messages.jsonl"))
        );

        // An id the transcript already holds, inside a hook attachment's
        // escaped JSON string, prints nothing and still moves the cursor.
        let (_d, bus) = bus_fixture("ordinary-dup");
        let dup = msg_id("lead", session, "seen already");
        append(&bus, "lead", session, "seen already");
        let record = json!({"type":"attachment", "attachment": {"type": "hook_additional_context",
                "content": [format!("<system-reminder>\n--- from lead (t)  id:{dup} ---\nseen already")]}});
        std::fs::write(
            projects.join("p").join(format!("{session}.jsonl")),
            format!("{record}\n"),
        )
        .unwrap();
        assert_eq!(run(&bus, true), "");
        assert!(cursor(&bus).contains(&dup));

        // The header prints the short number; the transcript read maps it
        // back to the hash, so a delivered mail never shows twice.
        let (_d, bus) = bus_fixture("ordinary-dup-short");
        let short = msg_id("lead", session, "seen by number");
        append(&bus, "lead", session, "seen by number");
        let token = crate::numbers::mail_token(&short);
        let record = json!({"type":"attachment", "attachment": {"type": "hook_additional_context",
                "content": [format!("<system-reminder>\n--- from lead (t)  id:{token} ---\nseen by number")]}});
        std::fs::write(
            projects.join("p").join(format!("{session}.jsonl")),
            format!("{record}\n"),
        )
        .unwrap();
        assert_eq!(run(&bus, true), "");
    });
}

fn hosted_recovery_requires_covered_absence() {
    let session = "ffffabcd-1111-2222-3333-444455556666";
    let (_dir, bus) = bus_fixture("hosted-recovery");
    let projects = bus.join("projects");
    std::fs::create_dir_all(projects.join("p")).unwrap();
    std::fs::create_dir_all(bus.join("cursors")).unwrap();
    std::fs::write(
        bus.join("cursors")
            .join(format!("{session}.hosted-recovery-start")),
        "2026-01-01T00:00:00Z",
    )
    .unwrap();
    let records = [
        json!({"type":"user", "timestamp":"2026-06-01T00:00:00Z"}),
        json!({"type":"response_item", "timestamp":"2026-06-03T00:00:00Z", "payload":{"type":"message", "role":"developer", "content":[{"type":"input_text", "text":"--- from lead (t)  id:msg-developer ---"}]}}),
        json!({"type":"attachment", "timestamp":"2026-06-03T00:00:00Z", "attachment":{"type":"queued_command", "prompt":"`@lead · msg-queued`\nbody"}}),
        json!({"type":"queue-operation", "timestamp":"2026-06-03T00:00:00Z", "message":"`@lead · msg-absent`"}),
    ];
    std::fs::write(
        projects.join("p").join(format!("{session}.jsonl")),
        records.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();
    let mut rows = Vec::new();
    for (id, ts) in [
        ("msg-developer", "2026-06-02T00:00:00Z"),
        ("msg-queued", "2026-06-02T00:00:00Z"),
        ("msg-absent", "2026-06-02T00:00:00Z"),
        ("msg-uncovered", "2026-05-01T00:00:00Z"),
        ("msg-old", "2025-12-01T00:00:00Z"),
    ] {
        rows.push(json!({"id":id, "to":session, "from":"lead", "kind":"send", "ts":ts}));
        rows.push(json!({"id":id, "to":session, "delivery":"hosted"}));
    }
    rows.push(json!({"id":"by-name", "to":"worker", "from":"lead", "kind":"send", "ts":"2026-06-02T00:00:00Z"}));
    rows.push(
        json!({"id":"by-name", "to":"worker", "delivery":"hosted", "meta":{"to_session":session}}),
    );
    let recent = (chrono::Utc::now() - chrono::Duration::minutes(9)).to_rfc3339();
    rows.push(json!({"id":"msg-recent", "to":session, "from":"lead", "kind":"send", "ts":recent}));
    rows.push(json!({"id":"msg-recent", "to":session, "delivery":"hosted"}));
    let recovered = recoverable_hosted(&bus, &rows, session, &projects);
    assert_eq!(
        recovered
            .iter()
            .map(|m| crate::bus_read::str_field(m, "id"))
            .collect::<Vec<_>>(),
        vec!["msg-absent", "by-name"]
    );
    let (_dir, first_run) = bus_fixture("hosted-first-run");
    assert!(recoverable_hosted(&first_run, &rows, session, &projects).is_empty());
}

/// The legacy `<fno_mail id="...">` receipt tags still dedup, raw or
/// JSON-escaped; a bare id in prose is no marker and never dedups.
fn legacy_tag_ids_still_dedup() {
    let session = "ffffabcd-1111-2222-3333-444455556666";
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("projects");
    std::fs::create_dir_all(projects.join("p")).unwrap();
    let raw = "<fno_mail id=\"tag-raw\" from=\"lead\">body</fno_mail>";
    let escaped = "<fno_mail id=\"tag-escaped\" from=\"lead\">";
    std::fs::write(
        projects.join("p").join(format!("{session}.jsonl")),
        format!(
            "{}\n{}\n",
            json!({"type":"user", "content":raw}),
            json!({"type":"user", "content":escaped})
        ),
    )
    .unwrap();
    let present = present_mail_ids_since(&projects, session, None).expect("transcript readable");
    assert!(present.contains("tag-raw"), "raw tag missed");
    assert!(present.contains("tag-escaped"), "escaped tag missed");
    // A transcript that cannot be resolved claims nothing: print-everything.
    assert_eq!(
        present_mail_ids_since(&projects, "0000ffff-1111-2222-3333-444455556666", None),
        None
    );
}

/// A typed law header (`` `@sender · id` ``) inside a JSON-escaped
/// transcript record dedups its id: the live lane laid the body down,
/// and a staged row without its receipt must not re-render.
fn typed_header_ids_still_dedup() {
    let session = "ffffabcd-1111-2222-3333-444455556666";
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("projects");
    std::fs::create_dir_all(projects.join("p")).unwrap();
    let record =
        "{\"type\":\"user\",\"prompt\":\"`@lead · msg-typed-header`\\nbody the lane typed\"}";
    std::fs::write(
        projects.join("p").join(format!("{session}.jsonl")),
        format!("{record}\n"),
    )
    .unwrap();
    let present = present_mail_ids_since(&projects, session, None).expect("transcript readable");
    assert!(present.contains("msg-typed-header"), "typed header missed");
}

/// One filler transcript line of roughly 2 KiB, timestamped `ts`, matching
/// none of the non-strict scan's patterns: padding bulk without polluting
/// the id set.
fn filler_line(ts: &str) -> String {
    let pad = "x".repeat(2000);
    format!(
        "{}\n",
        json!({"type": "user", "timestamp": ts, "content": pad})
    )
}

/// `present_mail_ids_since` must find an id within its initial tail window
/// with no widening needed: the common case, a small transcript with a
/// recent delivery.
fn present_mail_ids_since_finds_id_in_the_initial_window() {
    let session = "ffffabcd-1111-2222-3333-444455556666";
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("projects");
    std::fs::create_dir_all(projects.join("p")).unwrap();
    let tag = "<fno_mail id=\"near-eof\" from=\"lead\">body</fno_mail>";
    std::fs::write(
        projects.join("p").join(format!("{session}.jsonl")),
        format!(
            "{}\n",
            json!({"type": "user", "timestamp": "2026-06-01T00:00:00Z", "content": tag})
        ),
    )
    .unwrap();
    let present = present_mail_ids_since(&projects, session, Some("2026-05-01T00:00:00Z"))
        .expect("transcript readable");
    assert!(present.contains("near-eof"));
}

/// A delivery that sits further back than the initial tail window must
/// still be found: the loop widens until its window's earliest line is at
/// or before `since`, never giving up after one try.
fn present_mail_ids_since_widens_past_the_initial_window() {
    let session = "ffffabcd-1111-2222-3333-444455556666";
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("projects");
    std::fs::create_dir_all(projects.join("p")).unwrap();
    let mut text = String::new();
    // ~6 MiB of ancient filler: past the initial 2 MiB tail and past one
    // doubling to 4 MiB, so only a second doubling (8 MiB) reaches it.
    for _ in 0..3_000 {
        text.push_str(&filler_line("2000-01-01T00:00:00Z"));
    }
    let tag = "<fno_mail id=\"deep-target\" from=\"lead\">body</fno_mail>";
    text.push_str(&format!(
        "{}\n",
        json!({"type": "user", "timestamp": "2023-06-01T00:00:00Z", "content": tag})
    ));
    // ~2 MiB of filler newer than the target but older than `since`, so the
    // initial 2 MiB tail alone (which lands inside this block) must not
    // already read as covered.
    for _ in 0..1_000 {
        text.push_str(&filler_line("2025-01-01T00:00:00Z"));
    }
    std::fs::write(projects.join("p").join(format!("{session}.jsonl")), &text).unwrap();
    let present = present_mail_ids_since(&projects, session, Some("2023-06-01T00:00:00Z"))
        .expect("transcript readable");
    assert!(
        present.contains("deep-target"),
        "a widened scan must still find a delivery past the initial window"
    );
}

/// The regression this bounds: on a transcript many times larger than the
/// initial tail window, a recent delivery resolves fast, not by reading
/// the whole file. A 483 MB transcript (the reported case) is impractical
/// for a unit test; this uses a smaller multiple of the tail window and
/// asserts the bounded path, not real-world timing.
fn present_mail_ids_since_stays_fast_on_a_large_transcript() {
    let session = "ffffabcd-1111-2222-3333-444455556666";
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("projects");
    std::fs::create_dir_all(projects.join("p")).unwrap();
    let mut text = String::new();
    // ~20 MiB of old filler, ten times the initial tail window.
    for _ in 0..10_000 {
        text.push_str(&filler_line("2020-01-01T00:00:00Z"));
    }
    let tag = "<fno_mail id=\"recent-in-big-file\" from=\"lead\">body</fno_mail>";
    text.push_str(&format!(
        "{}\n",
        json!({"type": "user", "timestamp": "2026-06-01T00:00:00Z", "content": tag})
    ));
    std::fs::write(projects.join("p").join(format!("{session}.jsonl")), &text).unwrap();
    let start = std::time::Instant::now();
    let present = present_mail_ids_since(&projects, session, Some("2026-05-01T00:00:00Z"))
        .expect("transcript readable");
    assert!(present.contains("recent-in-big-file"));
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "a recent delivery on a large transcript must resolve from a bounded tail, \
         not a whole-file scan: took {:?}",
        start.elapsed()
    );
}

/// A `since` so old the window would have to widen past the byte cap must
/// stop there rather than fall back to a whole-file scan: the cap is the
/// fix for an oldest-unread mail days old on a huge transcript, which used
/// to force exactly the unbounded read this function exists to avoid. The
/// capped window is best-effort: an id past the cap reads as not-yet-seen
/// (a safe false negative -- it may render again, never get lost).
fn present_mail_ids_since_stops_at_the_byte_cap() {
    let session = "ffffabcd-1111-2222-3333-444455556666";
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("projects");
    std::fs::create_dir_all(projects.join("p")).unwrap();
    let mut text = String::new();
    // ~40 MiB of ancient filler, past the 32 MiB cap: the id that follows
    // sits beyond any window the cap allows, so it must not be found.
    for _ in 0..20_000 {
        text.push_str(&filler_line("2000-01-01T00:00:00Z"));
    }
    let tag = "<fno_mail id=\"past-the-cap\" from=\"lead\">body</fno_mail>";
    text.push_str(&format!(
        "{}\n",
        json!({"type": "user", "timestamp": "2000-06-01T00:00:00Z", "content": tag})
    ));
    // ~2 MiB of filler newer than the target but older than `since`.
    for _ in 0..1_000 {
        text.push_str(&filler_line("2025-01-01T00:00:00Z"));
    }
    std::fs::write(projects.join("p").join(format!("{session}.jsonl")), &text).unwrap();
    let start = std::time::Instant::now();
    let present = present_mail_ids_since(&projects, session, Some("2000-06-01T00:00:00Z"))
        .expect("transcript readable");
    assert!(
        !present.contains("past-the-cap"),
        "a delivery past the byte cap must read as not-yet-seen, never as fully covered"
    );
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "the capped widening must not degrade into a whole-file scan: took {:?}",
        start.elapsed()
    );
}

/// The shared bound both `drain()` and `drain-self` compute before calling
/// `present_mail_ids_since`: the earliest `ts` across every candidate, so
/// the scan is bounded by the oldest one, not an arbitrary single form.
fn earliest_ts_picks_the_oldest_across_every_candidate() {
    let later = json!({"id": "later", "ts": "2026-06-01T00:00:00Z"});
    let earlier = json!({"id": "earlier", "ts": "2026-01-01T00:00:00Z"});
    let unparseable = json!({"id": "no-ts"});
    assert_eq!(
        crate::mail_control_drain::earliest_ts([&later, &earlier, &unparseable]),
        Some("2026-01-01T00:00:00Z".to_string())
    );
    assert_eq!(
        crate::mail_control_drain::earliest_ts(std::iter::empty::<&Value>()),
        None
    );
}
