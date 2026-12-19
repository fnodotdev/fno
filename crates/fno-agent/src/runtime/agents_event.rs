use serde_json::{Map, Value};
use std::path::Path;

/// Commit one event row to the agents journal's store with the Python-agents
/// envelope (`{ts, type, source, data}`, the unified shape
/// `agents.events.emit` writes). Best-effort: on a store refusal it warns to
/// stderr and returns, mirroring `agents.events.emit` so a failed telemetry
/// write never blocks the primary command (AC1-FR).
///
/// Deliberately a free function (not a `.emit()` method) so the crate's
/// production-emit-kind scanner (which keys on `.emit(`/`.emit_fields(`) does
/// not treat these Python-side audit kinds as Rust daemon event kinds.
pub(crate) fn append_agents_event(events_path: &Path, kind: &str, fields: &[(&str, Value)]) {
    let mut data = Map::new();
    for (key, value) in fields {
        data.insert((*key).to_string(), value.clone());
    }
    if matches!(std::env::var("FNO_CALLER_KIND").as_deref(), Ok("mux"))
        && !data.contains_key("caller_kind")
    {
        data.insert("caller_kind".into(), Value::String("mux".into()));
    }
    let event = serde_json::json!({
        "ts": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        "type": kind,
        "source": "agents",
        "data": Value::Object(data),
    });
    if let Err(exc) = crate::event_store::append_envelope(events_path, &event.to_string(), None) {
        eprintln!(
            "fno agent: warning: events.emit('{kind}') to {}: {exc}",
            events_path.display()
        );
    }
}

#[cfg(test)]
#[path = "agents_event_tests.rs"]
mod tests;
