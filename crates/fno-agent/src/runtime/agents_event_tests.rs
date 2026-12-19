use super::*;
use std::sync::MutexGuard;

struct CallerKindEnv {
    previous: Option<std::ffi::OsString>,
    _lock: MutexGuard<'static, ()>,
}

impl CallerKindEnv {
    fn set(value: Option<&str>) -> Self {
        let lock = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var_os("FNO_CALLER_KIND");
        match value {
            Some(value) => std::env::set_var("FNO_CALLER_KIND", value),
            None => std::env::remove_var("FNO_CALLER_KIND"),
        }
        Self {
            previous,
            _lock: lock,
        }
    }
}

impl Drop for CallerKindEnv {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var("FNO_CALLER_KIND", value),
            None => std::env::remove_var("FNO_CALLER_KIND"),
        }
    }
}

fn event_line(fields: &[(&str, Value)]) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let events = dir.path().join("events.jsonl");
    append_agents_event(&events, "agent_resumed", fields);
    let rows = crate::event_store::query_events(
        &events,
        &crate::event_store::EventQuery::of_types(&["agent_resumed"]),
    )
    .expect("the store beside the journal opened");
    (
        dir,
        rows.into_iter().next().expect("the row committed").line,
    )
}

#[test]
fn append_agents_event_stamps_mux_caller_kind_without_overwriting_fields() {
    let _env = CallerKindEnv::set(Some("mux"));
    let fields = [
        ("name", Value::String("worker-A".into())),
        ("provider", Value::String("codex".into())),
    ];
    let (_dir, content) = event_line(&fields);
    let line = content.trim_end();
    let parsed: Value = serde_json::from_str(line).expect("valid JSON line");
    assert_eq!(parsed["data"]["caller_kind"], "mux");
    assert_eq!(line.matches("\"caller_kind\":").count(), 1);

    let (_dir, explicit_content) = event_line(&[("caller_kind", Value::String("explicit".into()))]);
    let explicit_line = explicit_content.trim_end();
    let explicit: Value = serde_json::from_str(explicit_line).expect("valid JSON line");
    assert_eq!(explicit["data"]["caller_kind"], "explicit");
    assert_eq!(explicit_line.matches("\"caller_kind\":").count(), 1);
}
