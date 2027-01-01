use super::*;
use serde_json::json;

/// A claude user row: the shape every fixture below rides.
fn user_row(text: &str) -> Value {
    json!({"type": "user", "uuid": "u1", "timestamp": "2026-09-16T12:00:00.000Z",
               "message": {"role": "user", "content": text}})
}

fn bus_index(rows: Value) -> BusIndex {
    // Unique per call: cargo test runs this module's tests on parallel
    // threads of one process, and a shared path lets one fixture read
    // another's rows.
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "fno-provenance-test-{}-{n}-bus.jsonl",
        std::process::id()
    ));
    let body = match rows {
        Value::Array(rows) => rows
            .iter()
            .map(|r| r.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    };
    std::fs::write(&path, body + "\n").unwrap();
    let index = BusIndex::load(&path);
    let _ = std::fs::remove_file(&path);
    index
}

#[test]
fn harness_rows_fno_relays_and_pasted_mail_are_not_operator_words() {
    let hook = "<hook_prompt hook_run_id=\"stop:77:/h/codex-hooks.json\">continue working; no completion signal.</hook_prompt>";
    assert_eq!(classify(hook), Err("stop_hook"));
    let skill = "<skill>\n<name>fno:target</name>\n<path>/p/SKILL.md</path>\nbody\n</skill>";
    assert_eq!(classify(skill), Err("skill_body"));
    assert_eq!(
        classify("<user_shell_command>\n<command>ls</command>\n</user_shell_command>"),
        Err("bash_echo")
    );
    assert_eq!(
        kind_from_reason("skill_body"),
        Provenance::Harness(HarnessKind::SkillBody)
    );
    // A person naming the tag mid-sentence is still the person.
    assert!(classify("why did the <hook_prompt> row show up as my ask?").is_ok());
    // fno's own rows typed into a pane, measured on the requests board
    // 2026-12-27: daemon notices and retries, `control:` relays, and pasted
    // mail the mux cut at its paste cap.
    let notice = "Automatic notice from the fno daemon burn-watch arm, not a person. Commit what the work produced.";
    let retry =
        "Automatic retry from the fno daemon pr-nudge arm, not a person. A hold outranks it.";
    let control =
        "control: The previous worker stopped with unfinished work. Continue the assigned node.";
    for relay in [notice, retry, control] {
        assert_eq!(classify(relay), Err("relay_envelope"), "{relay}");
    }
    let cut = "<pasted_content id=\"6d8f\">\n<cross-session-message from-name=\"fno/pr-nudge\">\nAutomatic retry from the fno daemon pr-nudge arm\n</pasted_content id=\"6d8f\">\n\nessage>";
    assert_eq!(classify(cut), Err("pasted_mail"));
    assert_eq!(
        classify("<pasted_content id=\"0539\">"),
        Err("no_user_text")
    );
    // Words the user typed around a paste stay, mail or not.
    let asked = "what is this nudge about?\n<pasted_content id=\"6d8f\">\n<cross-session-message from-name=\"fno/pr-nudge\">\nretry\n</cross-session-message>\n</pasted_content id=\"6d8f\">";
    assert!(classify(asked).is_ok());
    assert!(classify("<pasted_content id=\"6ae1\">\n#643 opened\n</pasted_content id=\"6ae1\">\nwhat are we doing about these PRs?").is_ok());
    assert!(classify("Automatic retries keep failing, from the fno daemon logs?").is_ok());
}

#[test]
fn a_pasted_block_of_mail_is_injected_but_quoted_mail_is_operator() {
    // The whole composer body is one pasted mail: the header sits behind
    // the wrapper, so it must be unwrapped before the header check.
    let pasted =
        "<pasted_content>\n`@folio · fmail-abc123def456 · hi`\nthe body\n</pasted_content>";
    assert_eq!(classify(pasted), Err("pasted_mail"));
    let cross = "<pasted_content>\n<cross-session-message from=\"x\">hi</cross-session-message>\n</pasted_content>";
    assert_eq!(classify(cross), Err("pasted_mail"));
    // The operator's own words around a quoted mail still count.
    let own = "what does this mean?\n<pasted_content>\n`@folio · fmail-abc123def456 · hi`\nthe body\n</pasted_content>";
    assert!(
        classify(own).is_ok(),
        "operator words around a paste are operator"
    );
    // A paste that is not mail is operator text.
    assert!(classify("<pasted_content>\nplain notes\n</pasted_content>").is_ok());
}

#[test]
fn a_header_mail_split_across_pastes_is_injected_but_other_tails_stay() {
    let head = "<pasted_content id=\"03af\">\n`@folio · fmail-abc123def456 · hi`\nfirst part\n</pasted_content id=\"03af\">";
    let more = "<pasted_content id=\"03af\">\nsecond part\n</pasted_content id=\"03af\">";
    let reply = "last part\nreply: fno mail reply --to fmail-abc123def456";
    assert_eq!(
        classify(&format!("{head}\n\n{more}\n\n{reply}")),
        Err("pasted_mail")
    );
    // Another id, another mail id, or a typed word anywhere keeps the turn.
    let other = more.replace("03af", "99ff");
    assert!(classify(&format!("{head}\n\n{other}\n\n{reply}")).is_ok());
    let wrong = reply.replace("abc123def456", "000000000000");
    assert!(classify(&format!("{head}\n\n{more}\n\n{wrong}")).is_ok());
    assert!(classify(&format!("{head}\n\nthanks\n\n{more}\n\n{reply}")).is_ok());
    assert!(classify(&format!("{head}\n\n{more}\n\n{reply}\nand also do X")).is_ok());
    // One paste is enough, and the cut can fall inside the reply line.
    assert_eq!(
        classify(&format!("{head}\n\n{reply}")),
        Err("pasted_mail")
    );
    let cut_head = head.replace("first part", "first part\nreply: fno mail re");
    assert_eq!(
        classify(&format!("{cut_head}\n\nply --to fmail-abc123def456")),
        Err("pasted_mail")
    );
}

#[test]
fn a_turn_matching_a_bus_row_addressed_here_is_relay() {
    let bus = bus_index(json!([{
        "v": 1, "id": "msg-1", "ts": "2026-09-16T11:00:00Z",
        "from_session": "aaaa-bbbb", "meta": {"to_session": "cccc-dddd"},
        "word_count": 3, "body": "status on x-1 now"
    }]));
    let row = user_row("status on x-1 now");
    assert_eq!(
        classify_turn(&row, &bus, "cccc-dddd"),
        Provenance::Relay(RelayKind::BusRow)
    );
    // Same body, different recipient: unshaped, so unknown until the
    // witness join binds a submit to it.
    assert_eq!(classify_turn(&row, &bus, "eeee-ffff"), Provenance::Unknown);
    // No bus at all: unshaped reads unknown, never operator.
    assert_eq!(
        classify_turn(&row, &BusIndex { rows: Vec::new() }, "cccc-dddd"),
        Provenance::Unknown
    );
}

fn write_session_file(dir: &Path, slug: &str, sid: &str, cwd: &str) {
    let rows = serde_json::json!({
        "cwd": cwd, "type": "user", "timestamp": "2026-09-16T12:00:00.000Z",
        "message": {"role": "user", "content": "drive the fold"}
    })
    .to_string();
    let path = dir.join(slug).join(format!("{sid}.jsonl"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, rows + "\n").unwrap();
}

#[test]
fn claude_roots_keep_project_and_worktrees_drop_sibling_slug() {
    let base = std::env::temp_dir().join(format!("fno-prov-roots-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let p = Path::new("/fixture/project");
    let w1 = Path::new("/fixture/project/worktrees/w1");
    let web = Path::new("/fixture/project-web");
    for cwd_path in [p, w1, web] {
        let slug = crate::claude_ask::claude_cwd_slug(cwd_path);
        let sid = format!("sid-{}", slug.trim_start_matches('-'));
        write_session_file(&base, &slug, &sid, cwd_path.to_str().unwrap());
    }
    let source = ClaudeSource {
        projects_dir: base.clone(),
        roots: Some(vec![p.to_path_buf()]),
    };
    let ids: Vec<String> = source
        .sessions(0)
        .into_iter()
        .map(|s| s.session_id)
        .collect();
    assert_eq!(ids.len(), 2, "project + its worktree, not project-web");
    let web_slug = crate::claude_ask::claude_cwd_slug(web);
    assert!(
        ids.iter()
            .all(|id| !id.contains("project-web") && !id.contains(web_slug.as_str())),
        "sibling slug dropped: {ids:?}"
    );
    let _ = std::fs::remove_dir_all(&base);
}
