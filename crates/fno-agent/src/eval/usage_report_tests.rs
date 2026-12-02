use super::*;
use crate::attention_http::PostResult;

fn row(kind: &str, data: Value) -> crate::event_store::EventRow {
    crate::event_store::EventRow {
        seq: 0,
        event_id: "e".into(),
        ts_ms: 0,
        r#type: kind.into(),
        source: "test".into(),
        scope: None,
        retention_class: "normal".into(),
        reject_reason: None,
        line: json!({"ts": "2026-11-10T00:00:00Z", "data": data}).to_string(),
        history_only: false,
        recovery_batch: None,
    }
}

fn facts() -> Facts {
    Facts {
        install_id: "0123456789abcdef0123456789abcdef".into(),
        fno_version: "0.4.9".into(),
        channel: "binary\n".into(),
        os: "macos".into(),
        arch: "aarch64".into(),
    }
}

struct Stub {
    status: Option<u16>,
    bodies: Vec<String>,
}

impl HttpPost for Stub {
    fn post(&mut self, _: &str, _: &[(String, String)], body: &str) -> PostResult {
        self.bodies.push(body.to_string());
        PostResult {
            status: self.status,
            body: String::new(),
            error: None,
        }
    }
}

fn home() -> (tempfile::TempDir, AgentsHome) {
    let tmp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(tmp.path());
    (tmp, home)
}

#[test]
fn each_gate_holds_the_send_in_order() {
    let yes = |schema| {
        Some(Consent {
            answer: Answer::Yes,
            at: "t".into(),
            schema,
        })
    };
    let open = || Inputs {
        forced_off: None,
        ci: false,
        config_enabled: true,
        consent: yes(SCHEMA),
        key: Some("phc_k"),
    };
    assert_eq!(gate(&open()), Ok("phc_k"));
    let cases: Vec<(Inputs, Hold)> = vec![
        (
            Inputs {
                forced_off: Some("DO_NOT_TRACK"),
                ..open()
            },
            Hold::ForcedOff("DO_NOT_TRACK"),
        ),
        (Inputs { ci: true, ..open() }, Hold::Ci),
        (
            Inputs {
                config_enabled: false,
                ..open()
            },
            Hold::ConfigOff,
        ),
        (
            Inputs {
                consent: None,
                ..open()
            },
            Hold::NoConsent,
        ),
        (
            Inputs {
                consent: Some(Consent {
                    answer: Answer::No,
                    at: "t".into(),
                    schema: SCHEMA,
                }),
                ..open()
            },
            Hold::ConsentNo,
        ),
        (
            Inputs {
                consent: yes(SCHEMA - 1),
                ..open()
            },
            Hold::OldSchema(SCHEMA - 1),
        ),
        (
            Inputs {
                key: None,
                ..open()
            },
            Hold::NoKey,
        ),
    ];
    for (inputs, hold) in cases {
        assert_eq!(gate(&inputs), Err(hold));
    }
}

#[test]
fn report_counts_allowlisted_identifiers_only() {
    let rows = vec![
        row(
            "agent_spawned",
            json!({"harness": "claude", "model": "claude-opus-5-5", "machine": "jasons-mbp", "title": "secret"}),
        ),
        row(
            "agent_spawned",
            json!({"harness": "/Users/me/bin/claude", "model": "m".repeat(129)}),
        ),
        row("consult_call", json!({"harness": "codex"})),
        row("not_on_the_list", json!({"harness": "claude"})),
    ];
    let report = build("2026-11-10", &rows, &facts());
    assert_eq!(
        report.events,
        BTreeMap::from([("agent_spawned".into(), 2), ("consult_call".into(), 1)])
    );
    assert_eq!(
        report.harness,
        BTreeMap::from([("claude".into(), 1), ("codex".into(), 1)])
    );
    assert_eq!(
        report.model,
        BTreeMap::from([("claude-opus-5-5".into(), 1)])
    );
    assert_eq!(report.channel, "binary");
    let payload = body("phc_k", &report);
    let parsed: Value = serde_json::from_str(&payload).unwrap();
    let props = parsed
        .pointer("/batch/0/properties")
        .and_then(Value::as_object)
        .expect("one event with properties");
    let mut keys: Vec<&String> = props.keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "$process_person_profile",
            "arch",
            "channel",
            "day",
            "events",
            "fno_version",
            "harness",
            "install_id",
            "model",
            "os",
            "schema"
        ]
    );
    for banned in ["jasons-mbp", "secret", "/Users"] {
        assert!(!payload.contains(banned), "{banned} leaked: {payload}");
    }
}

#[test]
fn transient_failure_retries_and_stamps_nothing() {
    let (_tmp, home) = home();
    let today = NaiveDate::from_ymd_opt(2026, 11, 11).unwrap();
    let make = |day: NaiveDate| build(&day.to_string(), &[], &facts());
    let mut stub = Stub {
        status: Some(503),
        bodies: vec![],
    };
    let held = send_if_due(&home, "phc_k", &mut stub, today, &make);
    assert_eq!((held.acted, held.skip), (0, Some("held")));
    assert!(!sent_path(&home, "2026-11-10").exists());
    let mut ok = Stub {
        status: Some(200),
        bodies: vec![],
    };
    assert_eq!(send_if_due(&home, "phc_k", &mut ok, today, &make).acted, 1);
}
