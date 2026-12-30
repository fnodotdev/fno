//! Footnote's exported session record (v1), read without opening its store.
//! Tool calls come from `tool_call`, not the model's duplicate tool blocks.

use super::{iso_ms, Mapped, RowMapper};
use crate::proto::chat_event::{
    ChatBody, ContentPart, SessionKey, ToolInput, TurnOutcome, UserOrigin,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

#[derive(Deserialize)]
struct Row {
    v: u64,
    id: String,
    ts: Option<String>,
    #[serde(flatten)]
    record: Record,
}

#[derive(Deserialize)]
#[serde(tag = "type", content = "data")]
enum Record {
    #[serde(rename = "user_input")]
    User { text: String, origin: String },
    #[serde(rename = "model_response")]
    Model { content: Vec<Value> },
    #[serde(rename = "tool_call")]
    Call {
        tool_call_uid: String,
        name: String,
        input: Value,
        raw_input: Option<String>,
    },
    #[serde(rename = "tool_result")]
    Result {
        tool_call_uid: String,
        is_error: bool,
        model_text: String,
    },
    #[serde(rename = "compaction")]
    Compaction { summary: Option<String> },
    #[serde(rename = "turn_context")]
    Turn { turn: u64 },
    #[serde(rename = "terminal")]
    Terminal {
        state: String,
        #[serde(default)]
        reason: String,
    },
    #[serde(rename = "child_session")]
    Child {
        tool_call_uid: String,
        child_session_id: String,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum Block {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "thinking")]
    Thinking { thinking: String },
    #[serde(rename = "redacted_thinking")]
    Redacted,
    #[serde(rename = "tool_use")]
    Tool,
}

#[derive(Deserialize)]
struct Head {
    v: Option<u64>,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Default)]
pub(super) struct FootnoteMapper {
    asks: HashSet<String>,
}

impl RowMapper for FootnoteMapper {
    fn map(&mut self, line: &str, _more: bool) -> Option<Vec<Mapped>> {
        let raw =
            serde_json::from_str::<Value>(line).unwrap_or_else(|_| Value::String(line.into()));
        let Ok(head) = Head::deserialize(&raw) else {
            return Some(vec![Mapped::new(None, unknown(raw))]);
        };
        let mapped = matches!(
            head.kind.as_str(),
            "user_input"
                | "model_response"
                | "tool_call"
                | "tool_result"
                | "compaction"
                | "turn_context"
                | "terminal"
                | "child_session"
        );
        if head.v == Some(crate::footnote_transcript::SCHEMA_V)
            && !mapped
            && (crate::footnote_transcript::KNOWN_TYPES.contains(&head.kind.as_str())
                || crate::footnote_transcript::LOG_TYPES.contains(&head.kind.as_str()))
        {
            return Some(Vec::new());
        }
        let Ok(row) = Row::deserialize(&raw) else {
            return Some(vec![Mapped::new(None, unknown(raw))]);
        };
        let at = iso_ms(row.ts.as_deref());
        if row.v != crate::footnote_transcript::SCHEMA_V {
            return Some(vec![Mapped::new(at, unknown(raw))]);
        }
        Some(
            self.bodies(row)
                .into_iter()
                .map(|body| Mapped::new(at, body))
                .collect(),
        )
    }
}

impl FootnoteMapper {
    fn bodies(&mut self, row: Row) -> Vec<ChatBody> {
        match row.record {
            Record::User { text, origin } => vec![ChatBody::UserMessage {
                id: row.id,
                origin: match super::typed_or_mail(&text) {
                    UserOrigin::Typed if origin != "operator" => UserOrigin::Meta,
                    read => read,
                },
                parts: vec![ContentPart::Text { text }],
            }],
            Record::Model { content } => model(&row.id, content),
            Record::Call {
                tool_call_uid,
                name,
                input,
                raw_input,
            } => {
                if name == "AskUserQuestion" {
                    self.asks.insert(tool_call_uid.clone());
                    vec![ChatBody::QuestionAsked {
                        call_id: tool_call_uid,
                        prompt: input,
                    }]
                } else {
                    vec![ChatBody::ToolCalled {
                        call_id: tool_call_uid,
                        name,
                        input: ToolInput::from_value(if input.is_null() {
                            Value::String(raw_input.unwrap_or_default())
                        } else {
                            input
                        }),
                    }]
                }
            }
            Record::Result {
                tool_call_uid,
                is_error,
                model_text,
            } => {
                if self.asks.remove(&tool_call_uid) {
                    vec![ChatBody::QuestionAnswered {
                        call_id: tool_call_uid,
                        answer: Value::String(model_text),
                    }]
                } else {
                    vec![ChatBody::ToolFinished {
                        call_id: tool_call_uid,
                        ok: !is_error,
                        output: vec![ContentPart::Text { text: model_text }],
                    }]
                }
            }
            Record::Compaction { summary } => vec![ChatBody::Compacted {
                redacted: summary.as_ref().is_none_or(String::is_empty),
                summary,
            }],
            Record::Turn { turn } => vec![ChatBody::TurnStarted {
                turn_id: Some(turn.to_string()),
            }],
            Record::Terminal { state, reason } => vec![ChatBody::TurnEnded {
                turn_id: None,
                outcome: match state.as_str() {
                    "done" => TurnOutcome::Done,
                    "error" | "refused" => TurnOutcome::Error { message: reason },
                    _ => TurnOutcome::Aborted,
                },
            }],
            Record::Child {
                tool_call_uid,
                child_session_id,
            } => vec![ChatBody::SubagentStarted {
                call_id: tool_call_uid,
                child: SessionKey {
                    harness: "footnote".into(),
                    session_id: child_session_id,
                    subagent: None,
                },
                task: None,
            }],
        }
    }
}

fn unknown(raw: Value) -> ChatBody {
    ChatBody::Unknown {
        name: Head::deserialize(&raw)
            .map(|r| r.kind)
            .unwrap_or_else(|_| "footnote_record".into()),
        raw,
    }
}

fn model(id: &str, content: Vec<Value>) -> Vec<ChatBody> {
    let mut out = Vec::new();
    for (index, raw) in content.into_iter().enumerate() {
        let part = format!("{id}:{index}");
        match Block::deserialize(&raw) {
            Ok(Block::Text { text }) => out.extend([
                ChatBody::TextStarted { part: part.clone() },
                ChatBody::TextDelta {
                    part: part.clone(),
                    text,
                },
                ChatBody::TextEnded { part },
            ]),
            Ok(Block::Thinking { thinking }) => out.extend([
                ChatBody::ThinkingStarted {
                    part: part.clone(),
                    redacted: thinking.is_empty(),
                },
                ChatBody::ThinkingDelta {
                    part: part.clone(),
                    text: thinking,
                },
                ChatBody::ThinkingEnded { part },
            ]),
            Ok(Block::Redacted) => out.extend([
                ChatBody::ThinkingStarted {
                    part: part.clone(),
                    redacted: true,
                },
                ChatBody::ThinkingEnded { part },
            ]),
            Ok(Block::Tool) => {}
            Err(_) => out.push(ChatBody::Unknown {
                name: "footnote_model_block".into(),
                raw,
            }),
        }
    }
    out
}
