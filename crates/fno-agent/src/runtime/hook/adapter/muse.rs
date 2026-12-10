//! The muse plugin-hook payload: claude-shaped JSON on stdin with
//! `session_id` (the id `muse resume` takes) and `hook_event_name`. The
//! turn-end `Stop` event names nothing else the session-state job needs.

use super::{str_field, HookEvent};
use serde_json::Value;

pub(crate) fn normalize(event: &str, payload: &Value) -> HookEvent {
    HookEvent {
        harness: "muse".into(),
        event: event.into(),
        session_id: str_field(payload, "session_id"),
        ..Default::default()
    }
}
