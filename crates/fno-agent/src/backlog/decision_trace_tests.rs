use super::*;

#[test]
fn mail_record_leaf_writes_origin_row_ask_span_and_route_parent() {
    let lock = crate::claims::test_env_lock();
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    // The wire the Python caller sends parses: paired flag/value tokens.
    let wire = parse_mail_record_args(&[
        "--origin".into(),
        "peer".into(),
        "--lane".into(),
        "reply".into(),
        "--sender".into(),
        "w-1".into(),
        "--reply-to".into(),
        "m-1".into(),
    ])
    .expect("the caller wire parses");
    assert_eq!(wire.origin, "peer");
    assert_eq!(wire.lane, "reply");
    assert_eq!(wire.sender.as_deref(), Some("w-1"));
    assert_eq!(wire.reply_to.as_deref(), Some("m-1"));
    let td = tempfile::TempDir::new().unwrap();
    let home = td.path().join("agents-home");
    let prev_home = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", &home);
    let lifecycle = home.join("events.jsonl");
    let journal = td.path().join("journal").join("events.jsonl");
    let body = "Approval: Problem X. Options Y/Z. Recommend Z because A. Your call?\nbody";
    let ask_args = MailRecordArgs {
        origin: "peer".into(),
        lane: "project".into(),
        sender: Some("w-1a2b3c4d".into()),
        target_session: Some("lead-9f8e7d6c".to_string()),
        reply_to: Some("m-1".to_string()),
        node: Some("x-node1".into()),
    };
    // reply_to names a bus row that does not exist, so the route leg
    // skips: one ask span, no route.
    assert_eq!(
        run_mail_record_with(&journal, &lifecycle, &ask_args, body),
        0
    );
    let spans = crate::event_store::query_events(
        &journal,
        &crate::event_store::EventQuery::of_types(&["decision_span"]),
    )
    .unwrap();
    assert_eq!(spans.len(), 1, "one ask span, no route without a bus row");
    let ask = serde_json::from_str::<Value>(&spans[0].line).unwrap();
    let ask_data = ask["data"].as_object().unwrap();
    assert_eq!(ask_data["span_kind"], "ask");
    let ask_key = ask_data["ask_key"].as_str().unwrap().to_string();
    assert_eq!(ask_key.len(), 12);
    assert_eq!(ask_data["trace"]["trace_id"], "x-node1");
    assert_eq!(ask_data["trace"]["actor_session"], "w-1a2b3c4d");
    // The origin row lands in the lifecycle store beside the journal's.
    let origin_rows = crate::event_store::query_events(
        &lifecycle,
        &crate::event_store::EventQuery::of_types(&["mail_origin_classified"]),
    )
    .unwrap();
    assert_eq!(origin_rows.len(), 1, "origin row survives the port");
    let origin = serde_json::from_str::<Value>(&origin_rows[0].line).unwrap();
    assert_eq!(origin["data"]["origin"], "peer");
    assert_eq!(origin["data"]["presumed_human"], false);
    // The route leg: a bus row whose body opens with the ask template
    // routes self, parented at the ask span its ask_key names.
    let bus_dir = td.path().join("bus");
    std::fs::create_dir_all(&bus_dir).unwrap();
    let bus_row = serde_json::json!({
        "id": "m-1",
        "from": "w-1a2b3c4d",
        "to": "lead-9f8e7d6c",
        "body": body,
    });
    std::fs::write(bus_dir.join("messages.jsonl"), format!("{bus_row}\n")).unwrap();
    assert_eq!(
        run_mail_record_with(&journal, &lifecycle, &ask_args, body),
        0
    );
    let spans2 = crate::event_store::query_events(
        &journal,
        &crate::event_store::EventQuery::of_types(&["decision_span"]),
    )
    .unwrap();
    assert_eq!(spans2.len(), 2, "route span joins the ask span");
    let route = serde_json::from_str::<Value>(&spans2[1].line).unwrap();
    assert_eq!(route["data"]["span_kind"], "route");
    assert_eq!(route["data"]["route"], "self");
    assert_eq!(route["data"]["class"], "none");
    assert_eq!(route["data"]["msg_id"], "m-1");
    assert_eq!(
        route["data"]["trace"]["parent_span_id"], ask_data["trace"]["span_id"],
        "route parent is the ask span"
    );
    // The intake resolver: a span id passes through verbatim, the ask's
    // bus message id re-derives the same span, an unknown row is None.
    let span_id = ask_data["trace"]["span_id"].as_str().unwrap();
    assert_eq!(
        resolve_ask_span(&journal, span_id).as_deref(),
        Some(span_id)
    );
    assert_eq!(resolve_ask_span(&journal, "m-1").as_deref(), Some(span_id));
    assert_eq!(resolve_ask_span(&journal, "m-missing"), None);
    // A plain body writes the origin row and nothing else (AC4).
    let plain = MailRecordArgs {
        origin: "operator".into(),
        lane: "lead".into(),
        sender: None,
        target_session: None,
        reply_to: None,
        node: None,
    };
    assert_eq!(
        run_mail_record_with(&journal, &lifecycle, &plain, "fyi: status update"),
        0
    );
    let spans3 = crate::event_store::query_events(
        &journal,
        &crate::event_store::EventQuery::of_types(&["decision_span"]),
    )
    .unwrap();
    assert_eq!(spans3.len(), 2, "plain body adds no span");
    // A sweep-origin send replays the template without asking: the
    // origin row lands, the ask span does not.
    let replay = MailRecordArgs {
        origin: "scheduler".into(),
        lane: "raw".into(),
        sender: None,
        target_session: None,
        reply_to: None,
        node: None,
    };
    assert_eq!(run_mail_record_with(&journal, &lifecycle, &replay, body), 0);
    let spans4 = crate::event_store::query_events(
        &journal,
        &crate::event_store::EventQuery::of_types(&["decision_span"]),
    )
    .unwrap();
    assert_eq!(spans4.len(), 2, "sweep origin adds no ask span");
    match prev_home {
        Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
}
