//! The conversation one chat stream folds into: rows the view draws, each
//! with its parsed markdown cached until the row's text grows.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Image, ImageFormat};

use super::markdown::{blocks, Block};
use serde::Deserialize;

use fno::proto::chat_event::{
    decode_base64, ChatBody, ChatEvent, ContentPart, ImageRef, ToolInput, TurnOutcome, UserOrigin,
};

/// An image a row draws: decoded once, when its event arrives.
#[derive(Debug, Clone)]
pub enum Picture {
    Bytes(Arc<Image>),
    Path(PathBuf),
    Url(String),
    /// Too big to ride the stream, or bytes that did not decode.
    Missing {
        bytes_len: u64,
    },
}

impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bytes(a), Self::Bytes(b)) => Arc::ptr_eq(a, b),
            (Self::Path(a), Self::Path(b)) => a == b,
            (Self::Url(a), Self::Url(b)) => a == b,
            (Self::Missing { bytes_len: a }, Self::Missing { bytes_len: b }) => a == b,
            _ => false,
        }
    }
}

fn picture(image: &ImageRef) -> Picture {
    match image {
        ImageRef::Inline {
            media_type,
            bytes_len,
            data,
            ..
        } => {
            let format = match media_type.as_str() {
                "image/png" => Some(ImageFormat::Png),
                "image/jpeg" | "image/jpg" => Some(ImageFormat::Jpeg),
                "image/webp" => Some(ImageFormat::Webp),
                "image/gif" => Some(ImageFormat::Gif),
                "image/svg+xml" => Some(ImageFormat::Svg),
                _ => None,
            };
            match (format, data.as_deref().and_then(decode_base64)) {
                (Some(f), Some(bytes)) => Picture::Bytes(Arc::new(Image::from_bytes(f, bytes))),
                _ => Picture::Missing {
                    bytes_len: *bytes_len,
                },
            }
        }
        ImageRef::Path { path } => Picture::Path(path.into()),
        ImageRef::Url { url } => Picture::Url(url.clone()),
    }
}

/// Text and images from content parts. A file part reads as its path.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Content {
    pub text: String,
    pub pictures: Vec<Picture>,
}

impl Content {
    fn of(parts: &[ContentPart]) -> Self {
        let mut out = Content::default();
        let mut texts = Vec::new();
        for p in parts {
            match p {
                ContentPart::Text { text } => texts.push(text.clone()),
                ContentPart::File { path } => texts.push(format!("[file {path}]")),
                ContentPart::Image { image } => out.pictures.push(picture(image)),
            }
        }
        out.text = texts.join("\n");
        out
    }
}

/// One option of a question the agent asked.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub label: String,
    pub detail: String,
    pub recommended: bool,
}

/// A single-choice question, parsed from the prompt every harness carries as
/// `questions[0]` with `question`, `header` and `options` of `label` and
/// `description`. A harness may mark its pick with a "(Recommended)" label.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub header: String,
    pub prompt: String,
    pub choices: Vec<Choice>,
}

/// The prompt as the harnesses send it: `questions` at the top, or under
/// `input` for a harness that wraps the call.
#[derive(serde::Deserialize, Default)]
struct RawAsk {
    #[serde(default)]
    questions: Vec<RawQuestion>,
    #[serde(default)]
    input: Option<Box<RawAsk>>,
}

#[derive(serde::Deserialize, Default)]
struct RawQuestion {
    #[serde(default)]
    header: String,
    #[serde(default)]
    question: String,
    #[serde(default, rename = "multiSelect")]
    multi_select: bool,
    #[serde(default)]
    options: Vec<RawOption>,
}

/// An option is a bare string or an object with a label and a description.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum RawOption {
    Text(String),
    Full {
        #[serde(default)]
        label: String,
        #[serde(default)]
        description: String,
    },
}

impl Ask {
    /// `None` for a shape the strip cannot answer by one pick: no options,
    /// or a multi-select.
    pub fn parse(prompt: &serde_json::Value) -> Option<Ask> {
        let raw = RawAsk::deserialize(prompt).ok()?;
        let questions = match raw.input {
            Some(inner) if !inner.questions.is_empty() => inner.questions,
            _ => raw.questions,
        };
        let q = questions.into_iter().next()?;
        if q.multi_select {
            return None;
        }
        let choices: Vec<Choice> = q
            .options
            .into_iter()
            .map(|o| {
                let (text, detail) = match o {
                    RawOption::Text(label) => (label, String::new()),
                    RawOption::Full { label, description } => (label, description),
                };
                let text = text.trim();
                let (label, recommended) = match text.strip_suffix("(Recommended)") {
                    Some(rest) => (rest.trim_end().to_string(), true),
                    None => (text.to_string(), false),
                };
                Choice {
                    label,
                    detail: detail.trim().to_string(),
                    recommended,
                }
            })
            .filter(|c| !c.label.is_empty())
            .collect();
        let prompt = q.question.trim().to_string();
        (!choices.is_empty() && !prompt.is_empty()).then(|| Ask {
            header: q.header.trim().to_string(),
            prompt,
            choices,
        })
    }
}

/// One delivered mail turn the stream classified: the sender and msg id
/// ride the origin, the body rides the content.
#[derive(Debug, Clone, PartialEq)]
pub struct MailTurn {
    pub sender: String,
    pub id: String,
    pub content: Content,
    /// When the turn landed, for the open card's header line.
    pub at_ms: Option<i64>,
}

/// One held-mail release: its own row id, the count its framing line
/// declares, and the send window it names.
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    pub key: String,
    pub count: usize,
    pub window: String,
}

impl Held {
    fn of(row_id: &str) -> Option<Held> {
        let (count, window, key) = fno_mail::delivered::parse_held_row_id(row_id)?;
        Some(Held {
            key: key.to_string(),
            count,
            window: window.to_string(),
        })
    }

    /// The release's one group line.
    pub fn line(&self) -> String {
        format!(
            "{} mails held during Do Not Disturb · {} · released",
            self.count, self.window
        )
    }
}

/// The mail body without its delivered header: the open card's body and the
/// summary cut read past the header, never paint it. Some harnesses take the
/// whole turn on one line, so the body can start on the header's own line. A
/// mail with only a subject reads as that subject.
pub(crate) fn body_without_header(text: &str) -> &str {
    use fno_mail::delivered::{header_fields, is_header_line, split_header_span};
    let text = text.trim();
    let first = text.lines().next().unwrap_or("").trim_end();
    if !is_header_line(first) {
        return text;
    }
    let Some((inner, tail)) = split_header_span(first) else {
        return text;
    };
    let after = text.get(first.len() - tail.len()..).unwrap_or("");
    let body = after.trim_start().trim_start_matches('⏎').trim_start();
    if body.is_empty() {
        return header_fields(inner).and_then(|f| f.2).unwrap_or("");
    }
    body
}

/// The first words of a mail body, for its folded one-line card. Bodies are
/// capped by the sender, so the open state never needs scrolling.
pub(crate) fn first_words(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let cut: String = line.chars().take(64).collect();
    cut.trim_end().to_string()
}

/// The band's closed line, the mux You thread wording: "12 messages from workers:
/// atticus 5, t-board 4, +2 more". Two senders named, the rest counted.
pub fn band_line(turns: &[MailTurn]) -> String {
    let mut senders: Vec<(String, usize)> = Vec::new();
    for t in turns {
        match senders.iter_mut().find(|(s, _)| *s == t.sender) {
            Some((_, n)) => *n += 1,
            None => senders.push((t.sender.clone(), 1)),
        }
    }
    let mails: usize = senders.iter().map(|(_, n)| n).sum();
    let mails_word = if mails == 1 { "message" } else { "messages" };
    senders.sort_by(|a, b| b.1.cmp(&a.1));
    let named: Vec<String> = senders
        .iter()
        .take(2)
        .map(|(s, n)| format!("{s} {n}"))
        .collect();
    let mut line = format!("{mails} {mails_word} from workers");
    if !named.is_empty() {
        line.push_str(&format!(": {}", named.join(", ")));
        if senders.len() > 2 {
            line.push_str(&format!(", +{} more", senders.len() - 2));
        }
    }
    line
}

/// One row of the conversation.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// A question the agent asked. It stands open until its answer event.
    Question {
        call_id: String,
        ask: Ask,
        answer: Option<String>,
    },
    User {
        content: Content,
        meta: bool,
    },
    /// Runs of delivered mail turns between typed turns fold into one band,
    /// the same shape the mux You thread ships. A run of one renders as the
    /// card alone.
    MailBand {
        turns: Vec<MailTurn>,
        /// Set when the band is one held-mail release.
        held: Option<Held>,
    },
    Text {
        part: String,
        text: String,
        md: OnceCell<Vec<Block>>,
    },
    Thinking {
        part: String,
        text: String,
        md: OnceCell<Vec<Block>>,
        /// A redacted block: the harness never sends its text.
        redacted: bool,
    },
    Tool {
        call_id: String,
        name: String,
        /// The one field that names the call, for its row.
        summary: String,
        /// The whole input, for its sheet.
        input: String,
        result: Option<(bool, Content)>,
    },
    /// A kind with no richer view, an unknown one included: one plain line.
    Line(String),
}

impl Item {
    /// The row's markdown, parsed on first draw and kept until it grows.
    pub fn blocks(&self) -> Option<&[Block]> {
        match self {
            Item::Text { text, md, .. } | Item::Thinking { text, md, .. } => {
                Some(md.get_or_init(|| blocks(text)))
            }
            _ => None,
        }
    }

    /// System-injected rows fold to a caret head instead of printing raw.
    pub fn folds_notice(&self) -> bool {
        matches!(self, Item::User { meta: true, .. })
    }
}

fn text_item(part: String, text: String, thinking: bool, redacted: bool) -> Item {
    let md = OnceCell::new();
    if thinking {
        Item::Thinking {
            part,
            text,
            md,
            redacted,
        }
    } else {
        Item::Text { part, text, md }
    }
}

/// The one input field that names the call, else the whole input.
fn summary(input: &ToolInput) -> String {
    match input {
        ToolInput::Raw(text) => text.clone(),
        ToolInput::Object(map) => ["command", "file_path", "path", "pattern", "description"]
            .iter()
            .find_map(|k| map.get(*k).and_then(|v| v.as_str()).map(str::to_string))
            .unwrap_or_else(|| serde_json::Value::Object(map.clone()).to_string()),
    }
}

fn whole(input: &ToolInput) -> String {
    match input {
        ToolInput::Raw(text) => text.clone(),
        ToolInput::Object(map) => serde_json::to_string_pretty(map).unwrap_or_default(),
    }
}

/// One session's rows and the view state that belongs to them.
#[derive(Debug, Default)]
pub struct Conversation {
    pub items: Vec<Item>,
    /// Events folded so far: the stream's next `seq`, so a reopen resumes.
    pub events: u64,
    /// Thinking rows the user opened, by index.
    pub expanded: HashSet<usize>,
    /// Mail bands the user expanded, by row index.
    pub band_open: HashSet<usize>,
    /// Mail bodies the user opened, by (band row, turn position).
    pub mail_open: HashSet<(usize, usize)>,
    /// When each row began, in unix ms, for rows whose first event said.
    pub began: HashMap<usize, i64>,
}

impl Conversation {
    /// The path of every Write call, oldest first: the session panel's
    /// Outputs card reads it.
    pub fn written(&self) -> Vec<&str> {
        self.items
            .iter()
            .filter_map(|i| match i {
                Item::Tool { name, summary, .. } if name == "Write" => Some(summary.as_str()),
                _ => None,
            })
            .collect()
    }

    /// The newest question still waiting on its answer, with its row.
    pub fn open_question(&self) -> Option<(usize, &Ask)> {
        self.items
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, it)| match it {
                Item::Question {
                    ask, answer: None, ..
                } => Some((i, ask)),
                _ => None,
            })
    }

    /// Record the answer on the newest question with this call id.
    fn answer_question(&mut self, call_id: &str, said: String) -> Option<usize> {
        let (i, slot) = self
            .items
            .iter_mut()
            .enumerate()
            .rev()
            .find_map(|(i, it)| match it {
                Item::Question {
                    call_id: id,
                    answer,
                    ..
                } if id.as_str() == call_id => Some((i, answer)),
                _ => None,
            })?;
        *slot = Some(said);
        Some(i)
    }

    /// Fold a mail turn into the trailing band, opening a new one when the
    /// previous row is not a band: any non-mail row between two mails splits
    /// the band, the same gap rule the mux You thread folds by.
    fn mail_band_push(&mut self, turn: MailTurn, release: Option<Held>) -> usize {
        if let Some(Item::MailBand { turns, held }) = self.items.last_mut() {
            // A release keeps its own band: it never absorbs other mail.
            if *held == release {
                turns.push(turn);
                return self.items.len() - 1;
            }
        }
        self.items.push(Item::MailBand {
            turns: vec![turn],
            held: release,
        });
        self.items.len() - 1
    }

    /// Fold one event. Returns the index of the row it added or changed.
    pub fn push(&mut self, event: ChatEvent) -> Option<usize> {
        let at = event.at_ms;
        let closed = self.close_stale(&event.body);
        let row = self.fold(event);
        if let (Some(i), Some(at)) = (row, at) {
            self.began.entry(i).or_insert(at);
        }
        match (closed, row) {
            (Some(c), Some(r)) => Some(c.min(r)),
            (c, r) => c.or(r),
        }
    }

    /// An agent blocked on a question emits nothing until it is answered, so
    /// any later turn, text or call means the question is over, and so does
    /// its own failed result. A harness that never records an answer (codex)
    /// or records a denial as a plain tool result (opencode) would otherwise
    /// keep the strip in the composer's place for good.
    fn close_stale(&mut self, body: &ChatBody) -> Option<usize> {
        let call = match body {
            ChatBody::ToolFinished { call_id, .. } => Some(call_id.as_str()),
            ChatBody::UserMessage { .. }
            | ChatBody::TurnStarted { .. }
            | ChatBody::TurnEnded { .. }
            | ChatBody::TextStarted { .. }
            | ChatBody::ThinkingStarted { .. }
            | ChatBody::ToolCalled { .. } => None,
            _ => return None,
        };
        let (i, slot) = self
            .items
            .iter_mut()
            .enumerate()
            .rev()
            .find_map(|(i, it)| match it {
                Item::Question {
                    call_id, answer, ..
                } if answer.is_none() && call.is_none_or(|c| c == call_id.as_str()) => {
                    Some((i, answer))
                }
                _ => None,
            })?;
        *slot = Some("no answer recorded".into());
        Some(i)
    }

    /// The row a user turn adds. A mail turn folds into the trailing band
    /// instead and answers `Err` with that band's index.
    fn user_item(
        &mut self,
        row_id: &str,
        origin: UserOrigin,
        content: Content,
        at_ms: Option<i64>,
    ) -> Result<Item, usize> {
        match origin {
            UserOrigin::Mail { sender, id } => Err(self.mail_band_push(
                MailTurn {
                    sender,
                    id,
                    content,
                    at_ms,
                },
                Held::of(row_id),
            )),
            UserOrigin::Meta => Ok(Item::User {
                content,
                meta: true,
            }),
            UserOrigin::Typed => Ok(Item::User {
                content,
                meta: false,
            }),
        }
    }

    fn fold(&mut self, event: ChatEvent) -> Option<usize> {
        self.events = event.seq + 1;
        let at_ms = event.at_ms;
        let item = match event.body {
            ChatBody::UserMessage { id, origin, parts } => {
                match self.user_item(&id, origin, Content::of(&parts), at_ms) {
                    Ok(item) => item,
                    Err(row) => return Some(row),
                }
            }
            ChatBody::TextStarted { part } => text_item(part, String::new(), false, false),
            ChatBody::ThinkingStarted { part, redacted } => {
                text_item(part, String::new(), true, redacted)
            }
            ChatBody::TextDelta { part, text } => return Some(self.append(part, text, false)),
            ChatBody::ThinkingDelta { part, text } => return Some(self.append(part, text, true)),
            ChatBody::TextEnded { .. }
            | ChatBody::ThinkingEnded { .. }
            | ChatBody::TurnStarted { .. }
            | ChatBody::TurnEnded {
                outcome: TurnOutcome::Done,
                ..
            } => return None,
            ChatBody::ToolCalled {
                call_id,
                name,
                input,
            } => Item::Tool {
                call_id,
                name,
                summary: summary(&input),
                input: whole(&input),
                result: None,
            },
            ChatBody::ToolFinished {
                call_id,
                ok,
                output,
            } => {
                let call = self
                    .items
                    .iter_mut()
                    .enumerate()
                    .rev()
                    .find_map(|(i, it)| match it {
                        Item::Tool {
                            call_id: id,
                            result,
                            ..
                        } if *id == call_id => Some((i, result)),
                        _ => None,
                    });
                if let Some((i, result)) = call {
                    *result = Some((ok, Content::of(&output)));
                    return Some(i);
                }
                Item::Line(format!("result of an unseen call {call_id}"))
            }
            ChatBody::QuestionAsked { call_id, prompt } => match Ask::parse(&prompt) {
                Some(ask) => Item::Question {
                    call_id,
                    ask,
                    answer: None,
                },
                None => Item::Line(format!("asked: {prompt}")),
            },
            ChatBody::QuestionAnswered { call_id, answer } => {
                let said = match &answer {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                match self.answer_question(&call_id, said.clone()) {
                    Some(i) => return Some(i),
                    None => Item::Line(format!("answered: {said}")),
                }
            }
            ChatBody::SubagentStarted { task, .. } => Item::Line(format!(
                "subagent started: {}",
                task.unwrap_or_else(|| "no task given".into())
            )),
            ChatBody::Compacted { .. } => Item::Line("context compacted".into()),
            ChatBody::TurnEnded {
                outcome: TurnOutcome::Aborted,
                ..
            } => Item::Line("turn aborted".into()),
            ChatBody::TurnEnded {
                outcome: TurnOutcome::Error { message },
                ..
            } => Item::Line(format!("turn failed: {message}")),
            ChatBody::Unknown { name, raw } => Item::Line(format!("{name}: {raw}")),
        };
        self.items.push(item);
        Some(self.items.len() - 1)
    }

    /// A delta joins the newest row of its part and drops that row's parsed
    /// markdown. A delta with no start (a stream opened mid-part) starts the
    /// row itself.
    fn append(&mut self, part: String, delta: String, thinking: bool) -> usize {
        let open = self
            .items
            .iter_mut()
            .enumerate()
            .rev()
            .find_map(|(i, it)| match it {
                Item::Text { part: p, text, md } if !thinking && *p == part => Some((i, text, md)),
                Item::Thinking {
                    part: p, text, md, ..
                } if thinking && *p == part => Some((i, text, md)),
                _ => None,
            });
        if let Some((i, text, md)) = open {
            text.push_str(&delta);
            md.take();
            return i;
        }
        self.items.push(text_item(part, delta, thinking, false));
        self.items.len() - 1
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use super::*;
    use serde_json::json;

    #[test]
    fn mail_runs_fold_into_one_band_and_a_typed_turn_splits_it() {
        let mail = |id: &str, sender: &str, body: &str| json!({"kind": "user_message", "id": format!("u-{id}"), "origin": {"mail": {"sender": sender, "id": id}}, "parts": [{"type": "text", "text": body}]});
        let typed = |text: &str| json!({"kind": "user_message", "id": format!("u-{text}"), "origin": "typed", "parts": [{"type": "text", "text": text}]});
        let bodies = [
            mail(
                "fmail-1a2b3c4d5e6f",
                "zenobia",
                "`@zenobia · fmail-1a2b3c4d5e6f`\nline one\nline two",
            ),
            mail("fmail-2b3c4d5e6f7a", "zenobia", "second"),
            mail("fmail-3c4d5e6f7a8b", "candor", "third"),
            typed("thanks, on it"),
            mail("fmail-4d5e6f7a8b9c", "zenobia", "after the typed turn"),
        ];
        let mut conv = Conversation::default();
        for (seq, body) in bodies.into_iter().enumerate() {
            let line =
                json!({"seq": seq as u64, "source": {"type": "line", "offset": seq}, "body": body});
            conv.push(serde_json::from_value(line).unwrap());
        }
        assert_eq!(conv.items.len(), 3);
        let Item::MailBand { turns, .. } = &conv.items[0] else {
            panic!("first row must be a band");
        };
        assert_eq!(turns.len(), 3);
        assert_eq!(
            band_line(turns),
            "3 messages from workers: zenobia 2, candor 1"
        );
        assert_eq!(first_words("line one\nline two"), "line one");
        for (turn, body) in [
            ("`@z · fmail-1a2b3c4d5e6f`\none\ntwo", "one\ntwo"),
            ("`@z · fmail-1a2b3c4d5e6f` one two", "one two"),
            ("`z · msg-9 · held` ⏎ one\ntwo", "one\ntwo"),
            ("`@z · msg-9 · held ping`", "held ping"),
            ("no header\nhere", "no header\nhere"),
        ] {
            assert_eq!(body_without_header(turn), body, "{turn:?}");
        }
        assert!(matches!(&conv.items[1], Item::User { meta: false, .. }));
        assert!(matches!(&conv.items[2], Item::MailBand { turns, .. } if turns.len() == 1));

        let held_id =
            |n| fno_mail::delivered::held_row_id(2, "sent 1:00 to 2:00 · held 9m", "r", n);
        for (seq, n) in [(5u64, 0), (6, 1)] {
            let body = json!({"kind": "user_message", "id": held_id(n), "origin": {"mail": {"sender": "a", "id": ""}}, "parts": [{"type": "text", "text": "x"}]});
            let line = json!({"seq": seq, "source": {"type": "line", "offset": seq}, "body": body});
            conv.push(serde_json::from_value(line).unwrap());
        }
        let Item::MailBand {
            turns,
            held: Some(held),
        } = &conv.items[3]
        else {
            panic!("a release is its own band");
        };
        assert_eq!(turns.len(), 2);
        assert_eq!(
            held.line(),
            "2 mails held during Do Not Disturb · sent 1:00 to 2:00 · held 9m · released"
        );
    }

    #[test]
    fn a_meta_user_row_folds_as_a_notice() {
        let mut conv = Conversation::default();
        let notice = json!({"seq": 0, "source": {"type": "line", "offset": 0}, "body": {"kind": "user_message", "id": "n1", "origin": "meta", "parts": [{"type": "text", "text": "<task-notification>\n<task-id>bhd3bt724</task-id>\n<output-file>/tmp/out</output-file>\n</task-notification>"}]}});
        let row = conv.push(serde_json::from_value(notice).unwrap());
        assert_eq!(row, Some(0));
        assert!(matches!(conv.items[0], Item::User { meta: true, .. }));
        assert!(conv.items[0].folds_notice());
        let typed = json!({"seq": 1, "source": {"type": "line", "offset": 1}, "body": {"kind": "user_message", "id": "u1", "origin": "typed", "parts": [{"type": "text", "text": "hello"}]}});
        conv.push(serde_json::from_value(typed).unwrap());
        assert!(!conv.items[1].folds_notice());
    }

    #[test]
    fn a_question_opens_then_closes_in_place() {
        let asked = json!({"kind": "question_asked", "call_id": "q", "prompt": {"questions": [{"question": "Where?", "header": "Land", "options": [{"label": "Hook (Recommended)", "description": "d1"}, {"label": "Feed"}]}]}});
        let answered = json!({"kind": "question_answered", "call_id": "q", "answer": "Hook"});
        let mut conv = Conversation::default();
        for (seq, body) in [asked, answered].into_iter().enumerate() {
            let line = json!({"seq": seq, "source": {"type": "line", "offset": seq}, "body": body});
            let row = conv.push(serde_json::from_value(line).unwrap());
            assert_eq!(row, Some(0));
            if seq == 0 {
                let (ix, ask) = conv.open_question().unwrap();
                assert_eq!(ix, 0);
                assert!(ask.choices[0].recommended);
                assert_eq!(ask.choices[0].label, "Hook");
                assert_eq!(ask.choices[0].detail, "d1");
            }
        }
        assert!(conv.open_question().is_none());
        assert!(matches!(&conv.items[0], Item::Question { answer: Some(a), .. } if a == "Hook"));
        // A harness that never records an answer: the next turn closes it,
        // and a multi-select never opens a strip.
        let mut conv = Conversation::default();
        let rows = [
            json!({"kind": "question_asked", "call_id": "q", "prompt": {"questions": [{"question": "Q", "options": [{"label": "a"}]}]}}),
            json!({"kind": "question_asked", "call_id": "m", "prompt": {"questions": [{"question": "Q", "multiSelect": true, "options": [{"label": "a"}]}]}}),
            json!({"kind": "turn_started", "turn_id": "t2"}),
        ];
        let mut touched = Vec::new();
        for (seq, body) in rows.into_iter().enumerate() {
            let line = json!({"seq": seq, "source": {"type": "line", "offset": seq}, "body": body});
            touched.push(conv.push(serde_json::from_value(line).unwrap()));
        }
        assert!(matches!(&conv.items[1], Item::Line(_)));
        assert_eq!(touched[2], Some(0));
        assert!(conv.open_question().is_none());
    }

    #[test]
    fn chat_folds_turns_tools_and_unknown_kinds_in_order() {
        let bodies = [
            json!({"kind": "user_message", "id": "u1", "origin": "typed", "parts": [{"type": "text", "text": "hi"}]}),
            json!({"kind": "text_started", "part": "p1"}),
            json!({"kind": "text_delta", "part": "p1", "text": "**hello** "}),
            json!({"kind": "text_delta", "part": "p1", "text": "there"}),
            json!({"kind": "tool_called", "call_id": "t1", "name": "Bash", "input": {"command": "ls"}}),
            json!({"kind": "from_a_newer_server"}),
            json!({"kind": "tool_finished", "call_id": "t1", "ok": true, "output": [{"type": "text", "text": "a.txt"}]}),
            json!({"kind": "turn_ended", "outcome": {"type": "done"}}),
        ];
        let mut conv = Conversation::default();
        let mut touched = Vec::new();
        for (seq, body) in bodies.into_iter().enumerate() {
            let line = json!({"seq": seq, "source": {"type": "line", "offset": seq}, "body": body});
            touched.push(conv.push(serde_json::from_value(line).unwrap()));
        }
        assert_eq!(conv.events, 8);
        // The second delta and the result change rows in place.
        assert_eq!(
            touched,
            [
                Some(0),
                Some(1),
                Some(1),
                Some(1),
                Some(2),
                Some(3),
                Some(2),
                None
            ]
        );
        let user = Item::User {
            content: Content {
                text: "hi".into(),
                pictures: vec![],
            },
            meta: false,
        };
        assert_eq!(conv.items[0], user);
        assert!(matches!(&conv.items[1], Item::Text { text, .. } if text == "**hello** there"));
        let Item::Tool {
            summary, result, ..
        } = &conv.items[2]
        else {
            panic!("row 2 is {:?}", conv.items[2]);
        };
        assert_eq!(summary, "ls");
        assert_eq!(
            result.as_ref().map(|(ok, c)| (*ok, c.text.as_str())),
            Some((true, "a.txt"))
        );
        assert!(matches!(&conv.items[3], Item::Line(l) if l.starts_with("from_a_newer_server: ")));
        assert_eq!(conv.items.len(), 4);
    }

    #[test]
    fn thinking_started_keeps_its_redacted_flag() {
        let line = |seq: u64, body: serde_json::Value| json!({"seq": seq, "source": {"type": "line", "offset": seq}, "body": body});
        let push = |conv: &mut Conversation, seq: u64, body: serde_json::Value| {
            conv.push(serde_json::from_value(line(seq, body)).unwrap())
                .unwrap();
        };
        let mut conv = Conversation::default();
        push(
            &mut conv,
            0,
            json!({"kind": "thinking_started", "part": "p", "redacted": true}),
        );
        assert!(matches!(
            &conv.items[0],
            Item::Thinking { redacted: true, text, .. } if text.is_empty()
        ));
        push(
            &mut conv,
            1,
            json!({"kind": "thinking_started", "part": "q", "redacted": false}),
        );
        assert!(matches!(
            &conv.items[1],
            Item::Thinking { redacted: false, text, .. } if text.is_empty()
        ));
    }
}
