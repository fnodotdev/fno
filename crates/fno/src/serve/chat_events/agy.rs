//! Antigravity CLI (`agy`) transcripts as chat events. agy appends one JSON
//! step per line to
//! `brain/<conversation>/.system_generated/logs/transcript_full.jsonl`. The
//! `transcript.jsonl` sibling cuts long content, so it is never read.
//!
//! A `PLANNER_RESPONSE` with N `tool_calls` is followed by N result steps in
//! call order. A result's type is not the tool's name and a failed call is
//! `ERROR_MESSAGE`, so results pair by position. The file is append-only: a
//! `RUNNING` result is never rewritten and still closes its call.

use super::{iso_ms, Mapped, RowMapper};
use crate::proto::chat_event::{ChatBody, ContentPart, ToolInput, TurnOutcome, UserOrigin};
use serde::Deserialize;
use serde_json::Value;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

const LOG: &str = ".system_generated/logs/transcript_full.jsonl";

/// Where agy keeps one directory per conversation.
pub(super) fn host_brain() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".gemini/antigravity-cli/brain"))
}

/// The transcript of conversation `id` under the first root that holds one.
pub(super) fn transcript(roots: &[PathBuf], id: &str) -> Option<PathBuf> {
    // The id lands in a path join, so only the uuid shape is accepted.
    if !crate::transcript_tail::transcript_uuid_shaped(id) {
        return None;
    }
    roots
        .iter()
        .map(|root| root.join(id).join(LOG))
        .find(|path| path.is_file())
}

/// The conversation under `brain` whose transcript was created most recently.
/// agy locks `presence/<id>.lock` for a top-level conversation only, so a
/// locked one beats a later sub-agent's.
pub(super) fn newest(brain: &Path) -> Option<String> {
    std::fs::read_dir(brain)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let id = entry.file_name().into_string().ok()?;
            let meta = std::fs::metadata(transcript(&[brain.to_path_buf()], &id)?).ok()?;
            let born = meta.created().or_else(|_| meta.modified()).ok()?;
            let lock = brain.parent()?.join("presence").join(format!("{id}.lock"));
            Some((lock.is_file(), born, id))
        })
        .max()
        .map(|(_, _, id)| id)
}

#[derive(Deserialize)]
struct Step {
    #[serde(rename = "type")]
    kind: String,
    created_at: Option<String>,
    #[serde(default)]
    content: String,
    #[serde(default)]
    thinking: String,
    #[serde(default)]
    tool_calls: Vec<Call>,
    exit_code: Option<i64>,
}

#[derive(Deserialize)]
struct Call {
    name: String,
    #[serde(default)]
    args: Value,
}

/// `text` between the first `<tag>` and the last `</tag>`.
fn inside<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(open)?;
    let (body, _) = rest.rsplit_once(close)?;
    Some(body.trim())
}

/// What the person typed: agy wraps it in `<USER_REQUEST>` and appends
/// metadata blocks to every prompt.
fn user_text(content: &str) -> &str {
    inside(content, "<USER_REQUEST>", "</USER_REQUEST>").unwrap_or_else(|| content.trim())
}

/// A result step's output without the clock lines every one opens with.
fn result_text(content: &str) -> &str {
    let mut body = content;
    for label in ["Created At: ", "Completed At: "] {
        if body.starts_with(label) {
            body = body.split_once('\n').map_or("", |(_, rest)| rest);
        }
    }
    body.trim()
}

/// agy's argument names, copied onto the names a tool row reads.
fn input(mut args: Value) -> ToolInput {
    if let Value::Object(map) = &mut args {
        for (theirs, ours) in [
            ("CommandLine", "command"),
            ("AbsolutePath", "file_path"),
            ("TargetFile", "file_path"),
            ("DirectoryPath", "path"),
            ("Query", "pattern"),
        ] {
            if let Some(value) = map.get(theirs).cloned() {
                map.entry(ours).or_insert(value);
            }
        }
    }
    ToolInput::from_value(args)
}

/// `{{ CHECKPOINT 0 }}` opens every conversation and compacts nothing. Only a
/// higher number is a compaction.
fn compacts(content: &str) -> bool {
    content
        .split_once("{{ CHECKPOINT ")
        .and_then(|(_, rest)| rest.split_once(' '))
        .and_then(|(number, _)| number.parse::<u64>().ok())
        .is_some_and(|number| number > 0)
}

fn finished(call_id: String, ok: bool, text: &str) -> ChatBody {
    ChatBody::ToolFinished {
        call_id,
        ok,
        output: vec![ContentPart::Text {
            text: text.to_string(),
        }],
    }
}

#[derive(Default)]
pub struct AgyMapper {
    /// Lines mapped so far. Ids come from it, so a replay repeats them.
    row: u64,
    /// Calls still waiting for their result step, oldest first.
    pending: VecDeque<String>,
}

impl AgyMapper {
    /// A new prompt or response ends the wait for any result still missing.
    fn drop_pending(&mut self) -> impl Iterator<Item = ChatBody> + '_ {
        self.pending
            .drain(..)
            .map(|call_id| finished(call_id, false, "No result was recorded."))
    }

    fn step(&mut self, step: Step, line: &str) -> Vec<ChatBody> {
        let row = self.row;
        let mut out = Vec::new();
        match step.kind.as_str() {
            "USER_INPUT" => {
                out.extend(self.drop_pending());
                out.push(ChatBody::UserMessage {
                    id: format!("agy-{row}"),
                    origin: UserOrigin::Typed,
                    parts: vec![ContentPart::Text {
                        text: user_text(&step.content).to_string(),
                    }],
                });
            }
            "PLANNER_RESPONSE" => {
                out.extend(self.drop_pending());
                if !step.thinking.is_empty() {
                    let part = format!("agy-{row}:thinking");
                    out.extend([
                        ChatBody::ThinkingStarted {
                            part: part.clone(),
                            redacted: false,
                        },
                        ChatBody::ThinkingDelta {
                            part: part.clone(),
                            text: step.thinking,
                        },
                        ChatBody::ThinkingEnded { part },
                    ]);
                }
                let text = step.content.trim();
                if !text.is_empty() {
                    let part = format!("agy-{row}:text");
                    out.extend([
                        ChatBody::TextStarted { part: part.clone() },
                        ChatBody::TextDelta {
                            part: part.clone(),
                            text: text.to_string(),
                        },
                        ChatBody::TextEnded { part },
                    ]);
                }
                for (index, call) in step.tool_calls.into_iter().enumerate() {
                    let call_id = format!("agy-{row}:{index}");
                    self.pending.push_back(call_id.clone());
                    out.push(ChatBody::ToolCalled {
                        call_id,
                        name: call.name,
                        input: input(call.args),
                    });
                }
            }
            "CONVERSATION_HISTORY" => {}
            "CHECKPOINT" => {
                if compacts(&step.content) {
                    out.push(ChatBody::Compacted {
                        summary: None,
                        redacted: true,
                    });
                }
            }
            // A sub-agent reporting back to its parent.
            "SYSTEM_MESSAGE" => {
                let text = inside(&step.content, "\n<SYSTEM_MESSAGE>", "</SYSTEM_MESSAGE>")
                    .unwrap_or(&step.content);
                out.push(ChatBody::UserMessage {
                    id: format!("agy-{row}"),
                    origin: UserOrigin::Meta,
                    parts: vec![ContentPart::Text {
                        text: text.to_string(),
                    }],
                });
            }
            kind => match self.pending.pop_front() {
                Some(call_id) => {
                    let ok = kind != "ERROR_MESSAGE" && step.exit_code.unwrap_or(0) == 0;
                    out.push(finished(call_id, ok, result_text(&step.content)));
                }
                None if kind == "ERROR_MESSAGE" => out.push(ChatBody::TurnEnded {
                    turn_id: None,
                    outcome: TurnOutcome::Error {
                        message: result_text(&step.content).to_string(),
                    },
                }),
                None => out.push(unknown(kind, line)),
            },
        }
        out
    }
}

/// A line this build cannot read as a known step stays visible.
fn unknown(name: &str, line: &str) -> ChatBody {
    ChatBody::Unknown {
        name: name.to_string(),
        raw: serde_json::from_str(line).unwrap_or_else(|_| Value::String(line.to_string())),
    }
}

impl RowMapper for AgyMapper {
    fn map(&mut self, line: &str, _more: bool) -> Option<Vec<Mapped>> {
        self.row += 1;
        let (at, bodies) = match serde_json::from_str::<Step>(line) {
            Ok(step) => (iso_ms(step.created_at.as_deref()), self.step(step, line)),
            Err(_) => (None, vec![unknown("agy/unreadable_step", line)]),
        };
        Some(bodies.into_iter().map(|b| Mapped::new(at, b)).collect())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use super::*;
    use crate::chat_events::{ChatReadError, ChatRoots, SessionReader};
    use crate::proto::chat_event::SessionKey;
    use std::io::Write;

    const ID: &str = "0192f3a0-0000-7000-8000-000000000009";

    /// Invented rows in the step shape OpenHarness records for agy.
    const ROWS: [&str; 10] = [
        r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-08-18T09:43:26Z","content":"<USER_REQUEST>\nrun pwd\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\ntime\n</ADDITIONAL_METADATA>"}"#,
        r#"{"step_index":1,"type":"CONVERSATION_HISTORY"}"#,
        r#"{"step_index":2,"type":"CHECKPOINT","content":"{{ CHECKPOINT 0 }}\n truncated"}"#,
        r#"{"step_index":3,"type":"PLANNER_RESPONSE","thinking":"two calls","content":"Running both.","tool_calls":[{"name":"run_command","args":{"CommandLine":"pwd"}},{"name":"list_dir","args":{"DirectoryPath":"/x"}}]}"#,
        r#"{"step_index":4,"type":"RUN_COMMAND","status":"RUNNING","exit_code":0,"content":"Created At: a\nCompleted At: b\n\n/x\n"}"#,
        r#"{"step_index":5,"type":"ERROR_MESSAGE","content":"Created At: a\nCompleted At: b\nno such directory"}"#,
        r#"{"step_index":6,"type":"CHECKPOINT","content":"{{ CHECKPOINT 1 }}\n truncated"}"#,
        r#"{"step_index":7,"type":"SOMETHING_NEW","content":"?"}"#,
        r#"{"step_index":8,"type":"ERROR_MESSAGE","content":"model overloaded"}"#,
        r#"{"step_index":9,"type":"PLANNER_RESPONSE","content":"Done."}"#,
    ];

    fn key() -> SessionKey {
        SessionKey {
            harness: "agy".into(),
            session_id: ID.into(),
            subagent: None,
        }
    }

    fn roots(brain: &Path) -> ChatRoots {
        ChatRoots {
            transcripts: vec![brain.to_path_buf()],
            opencode_stores: Vec::new(),
        }
    }

    #[test]
    fn chat_events_agy_maps_steps_and_pairs_results_by_position() {
        let brain = tempfile::tempdir().unwrap();
        let path = brain.path().join(ID).join(LOG);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, ROWS[..4].join("\n") + "\n").unwrap();
        assert_eq!(newest(brain.path()).as_deref(), Some(ID));

        let mut reader = SessionReader::open(&key(), &roots(brain.path()), 0).unwrap();
        let mut events = reader.poll().unwrap();
        // The results arrive on a later poll and still find their calls.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all((ROWS[4..].join("\n") + "\n").as_bytes())
            .unwrap();
        events.extend(reader.poll().unwrap());
        let bodies: Vec<ChatBody> = events.into_iter().map(|e| e.body).collect();

        assert_eq!(bodies.len(), 17, "{bodies:#?}");
        assert!(matches!(&bodies[0], ChatBody::UserMessage { parts, .. }
            if *parts == vec![ContentPart::Text { text: "run pwd".into() }]));
        assert!(matches!(&bodies[2], ChatBody::ThinkingDelta { text, .. } if text == "two calls"));
        assert!(matches!(&bodies[5], ChatBody::TextDelta { text, .. } if text == "Running both."));
        assert!(
            matches!(&bodies[7], ChatBody::ToolCalled { input: ToolInput::Object(m), .. }
            if m.contains_key("command"))
        );
        // Calls sit at rows 4, index 0 and 1; `list_dir` fails as ERROR_MESSAGE.
        assert_eq!(bodies[9], finished("agy-4:0".into(), true, "/x"));
        assert_eq!(
            bodies[10],
            finished("agy-4:1".into(), false, "no such directory")
        );
        assert!(matches!(bodies[11], ChatBody::Compacted { .. }));
        assert!(matches!(&bodies[12], ChatBody::Unknown { name, .. } if name == "SOMETHING_NEW"));
        assert!(
            matches!(&bodies[13], ChatBody::TurnEnded { outcome: TurnOutcome::Error { message }, .. }
            if message == "model overloaded")
        );
    }

    #[test]
    fn chat_events_agy_without_a_transcript_says_so() {
        let brain = tempfile::tempdir().unwrap();
        // Only the short sibling, which is never read.
        let logs = brain.path().join(ID).join(".system_generated/logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("transcript.jsonl"), ROWS[0]).unwrap();
        let refused = SessionReader::open(&key(), &roots(brain.path()), 0)
            .err()
            .unwrap();
        assert!(matches!(refused, ChatReadError::NoAgyTranscript));
        assert_eq!(refused.to_string(), crate::chat_events::NO_AGY_TRANSCRIPT);
    }
}
