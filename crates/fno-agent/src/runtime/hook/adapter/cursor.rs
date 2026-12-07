//! The cursor-agent hook payload (cursor.com/docs/hooks): every event
//! carries the conversation's id as `conversation_id`; the sessionStart
//! payload spells the same id `session_id`. The turn-end `stop` event names
//! no tool, message or model the session-state job needs, so only the id is
//! read.

use super::{str_field, HookEvent};
use serde_json::Value;

pub(crate) fn normalize(event: &str, payload: &Value) -> HookEvent {
    let id = str_field(payload, "conversation_id");
    HookEvent {
        harness: "cursor-agent".into(),
        event: event.into(),
        session_id: if id.is_empty() {
            str_field(payload, "session_id")
        } else {
            id
        },
        ..Default::default()
    }
}
