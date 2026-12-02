use super::*;

fn row(text: &str, ts: &str, is_meta: bool) -> String {
    let mut obj = json!({
        "type": "user",
        "timestamp": ts,
        "message": {"content": [{"type": "text", "text": text}]},
    });
    if is_meta {
        obj["isMeta"] = json!(true);
    }
    obj.to_string()
}

fn notification(id: &str, tokens: u64, ts: &str) -> String {
    row(
            &format!(
                "<task-notification><task-id>{id}</task-id><subagent_tokens>{tokens}</subagent_tokens></task-notification>"
            ),
            ts,
            false,
        )
}

#[test]
fn counts_machine_wakes_typed_turns_and_flags_over() {
    let mut lines = Vec::new();
    for i in 0..7 {
        lines.push(notification(
            &format!("t{i}"),
            1000 + i,
            "2026-09-24T12:00:00Z",
        ));
    }
    for _ in 0..2 {
        lines.push(row(
            "<fno_mail from=\"peer\">hi</fno_mail>",
            "2026-09-24T12:01:00Z",
            false,
        ));
    }
    lines.push(row("lead check-in: beat 4", "2026-09-24T12:02:00Z", true));
    for _ in 0..3 {
        lines.push(row(
            "what moved since the last beat",
            "2026-09-24T12:03:00Z",
            false,
        ));
    }
    let result = wake_meter_text("claude", &lines.join("\n"), None).unwrap();
    assert_eq!(result["machine"], 10);
    assert_eq!(result["user"], 3);
    assert!((result["ratio"].as_f64().unwrap() - 3.333_333).abs() < 1e-5);
    assert_eq!(result["over"], true);
    // The held-park exclusion, same counting contract: a heartbeat turn
    // is neither machine nor user, so a lead whose only turns are
    // heartbeats reads machine 0; only machine-provenance turns skip,
    // so a typed turn quoting the marker still counts as user.
    #[derive(serde::Deserialize, Default)]
    struct MeterView {
        #[serde(default)]
        machine: Option<u64>,
        #[serde(default)]
        user: Option<u64>,
        #[serde(default)]
        over: Option<bool>,
    }
    // A daemon wake reaches the lead over the mail lane, so the
    // transcript rows are fno_mail rows (machine provenance), never
    // meta rows: the heartbeat skips on the marker guard alone.
    let park_lines = vec![
            row(
                "<fno_mail from=\"fno-lead-wake\">Automatic lead-wake from the fno daemon (held-park heartbeat, 1442m since the last beat): every row in scope still waits on a question, so the cadence wake sleeps. Run your check-in to re-stamp the park or start work: fno agent hq checkin.</fno_mail>",
                "2026-09-24T12:06:00Z",
                false,
            ),
            row(
                "<fno_mail from=\"fno-lead-wake\">Automatic lead-wake from the fno daemon: no check-in beat journaled for 51m and the beat is due at 55m. Run your check-in now: fno agent hq checkin.</fno_mail>",
                "2026-09-24T12:07:00Z",
                false,
            ),
        ];
    let view = |result: Value| -> MeterView { serde_json::from_value(result).unwrap_or_default() };
    let parked = view(wake_meter_text("claude", &park_lines.join("\n"), None).unwrap());
    assert_eq!(
        parked.machine,
        Some(1),
        "only the non-heartbeat wake counts"
    );
    assert_eq!(parked.user, Some(0));
    assert_eq!(
        parked.over,
        Some(true),
        "a real wake with no typed turn still flags OVER"
    );
    let mut quoted_lines = park_lines;
    quoted_lines.push(row(
            "The daemon said \"daemon (held-park heartbeat, 1442m since the last beat)\" but a question just landed; taking the beat now.",
            "2026-09-24T12:09:00Z",
            false,
        ));
    let quoted = view(wake_meter_text("claude", &quoted_lines.join("\n"), None).unwrap());
    assert_eq!(
        quoted.machine,
        Some(1),
        "the quoted phrase stays out of machine"
    );
    assert_eq!(
        quoted.user,
        Some(1),
        "the quoted phrase still counts as a typed turn"
    );
    assert_eq!(quoted.over, Some(false));
}
