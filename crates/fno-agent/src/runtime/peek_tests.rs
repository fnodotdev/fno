use super::*;

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("peek-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn an_empty_short_id_never_claims_other_workers_status() {
    let dir = tmp("status");
    let events = dir.join("events.jsonl");
    std::fs::write(
        &events,
        concat!(
            r#"{"kind":"task_done","source":"worker:abcd1234"}"#,
            "\n",
            r#"{"type":"blocked","data":{"short_id":"ffff0000"}}"#,
            "\n",
        ),
    )
    .unwrap();
    assert!(status_events(Some(&events), "", "").is_empty());
    assert_eq!(
        status_events(Some(&events), "abcd1234", "sid"),
        vec!["  [task_done] worker:abcd1234".to_string()]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_delivered_mail_turn_reads_as_peer() {
    let records = vec![
        TruthRecord {
            role: "user".into(),
            text: "<cross-session-message from-name=\"lead\">\nhi\n</cross-session-message>".into(),
            timestamp: None,
        },
        TruthRecord {
            role: "user".into(),
            text: "plain prompt".into(),
            timestamp: None,
        },
    ];
    let roles: Vec<String> = resolve_peer_roles(records)
        .into_iter()
        .map(|r| r.role)
        .collect();
    assert_eq!(roles, vec!["peer", "user"]);
}

fn rec(role: &str, text: &str) -> TruthRecord {
    TruthRecord {
        role: role.into(),
        text: text.into(),
        timestamp: None,
    }
}

#[test]
fn chat_text_strips_wrapper_tags_and_machinery() {
    let hook = rec(
        "user",
        "<hook_prompt hook_run_id=\"x\">keep going</hook_prompt>",
    );
    assert_eq!(chat_text(&hook).as_deref(), Some("keep going"));
    let cite = rec(
        "assistant",
        "done\n<oai-mem-citation>\nsrc\n</oai-mem-citation>",
    );
    assert_eq!(chat_text(&cite).as_deref(), Some("done"));
    let ctx = rec("user", "<EXTREMELY_IMPORTANT>rules</EXTREMELY_IMPORTANT>");
    assert_eq!(chat_text(&ctx), None);
    assert_eq!(chat_text(&rec("developer", "be nice")), None);
    assert_eq!(chat_text(&rec("user", "<environment_context>x")), None);
    assert_eq!(
        chat_text(&rec("user", "plain prompt")).as_deref(),
        Some("plain prompt")
    );
}
