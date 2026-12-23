//! Antigravity's typed-input history, using the runtime's parser. The
//! per-conversation protobuf bodies have no decoded schema here.

use super::{injected_text, Mapped, RowMapper};
use crate::proto::chat_event::{ChatBody, ContentPart, UserOrigin};
use fno_agent::agy_transcript::history_turn;
use std::path::PathBuf;

pub(super) fn history(roots: &[PathBuf], session_id: &str) -> Option<PathBuf> {
    roots
        .iter()
        .map(|root| root.join("history.jsonl"))
        .find(|path| {
            // A missing history is normal on a host without agy. Only a matching
            // conversation admits the stream; another session's log does not.
            std::fs::read_to_string(path).is_ok_and(|raw| {
                raw.lines()
                    .any(|line| history_turn(line, session_id).is_some())
            })
        })
}

pub(super) struct AgyMapper {
    session_id: String,
    next: u64,
}

impl AgyMapper {
    pub(super) fn new(session_id: &str) -> Self {
        Self {
            session_id: session_id.into(),
            next: 0,
        }
    }
}

impl RowMapper for AgyMapper {
    fn map(&mut self, line: &str, _more: bool) -> Option<Vec<Mapped>> {
        let Some((at, text)) = history_turn(line, &self.session_id) else {
            return Some(Vec::new());
        };
        let mut out = Vec::new();
        if self.next == 0 {
            out.push(Mapped::new(
                None,
                ChatBody::Unknown {
                    name: "agy_history_only".into(),
                    raw: serde_json::Value::String(
                        "Only your messages are shown. fno cannot read agy's replies yet.".into(),
                    ),
                },
            ));
        }
        out.push(Mapped::new(
            Some(at),
            ChatBody::UserMessage {
                id: format!("{}:{}", self.session_id, self.next),
                origin: if injected_text(&text) {
                    UserOrigin::Meta
                } else {
                    UserOrigin::Typed
                },
                parts: vec![ContentPart::Text { text }],
            },
        ));
        self.next += 1;
        Some(out)
    }
}
