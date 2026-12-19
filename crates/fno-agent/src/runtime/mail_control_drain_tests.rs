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
    let hosted = vec![
        json!({"id":"one", "from":"lead", "to":name, "kind":"send", "body":"repeat"}),
        json!({"id":"one", "from":"lead", "to":name, "delivery":"hosted"}),
    ];
    let (_dir, fresh_bus) = bus_fixture("hosted-reading");
    assert!(crate::lead_wake_triggers::has_wake_mail(
        &fresh_bus,
        &hosted[..1],
        name
    ));
    assert!(!crate::lead_wake_triggers::has_wake_mail(
        &fresh_bus, &hosted, name
    ));
    assert!(unread_messages(&fresh_bus, &hosted, name).is_empty());
    assert_eq!(unconfirmed_messages(&fresh_bus, &hosted, name).len(), 1);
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
    assert!(flag_path(&bus, "ffffabcd1234").exists());
    assert_eq!(read_cursor(&bus, "ffffabcd1234"), None);
    assert_eq!(drain(&bus, "ffffabcd1234").unwrap().ids, vec![id]);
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
        let _projects =
            crate::claims::EnvVarGuard::set("FNO_CLAUDE_PROJECTS_DIR", projects.to_str().unwrap());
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

        let (_d, fallback) = bus_fixture("control-no-transcript");
        append(&fallback, "lead", session, "control: fallback");
        flag(&fallback, session);
        assert!(run(&fallback, false).contains("control: fallback"));
        assert!(!flag_path(&fallback, session).exists());
        assert_eq!(run(&fallback, false), "");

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
    let present = present_mail_ids(&projects, session).expect("transcript readable");
    assert!(present.contains("tag-raw"), "raw tag missed");
    assert!(present.contains("tag-escaped"), "escaped tag missed");
    // A transcript that cannot be resolved claims nothing: print-everything.
    assert_eq!(
        present_mail_ids(&projects, "0000ffff-1111-2222-3333-444455556666"),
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
    let present = present_mail_ids(&projects, session).expect("transcript readable");
    assert!(present.contains("msg-typed-header"), "typed header missed");
}
