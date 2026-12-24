//! What fno text reached Claude and Codex sessions, counted from transcripts.
//!
//! `fno doctor --context-audit --delivered` prints it. The audit beside this
//! module measures files on disk; this one measures what a session was shown,
//! and how much of that it had already been shown since its last compaction.
//! Only counts leave this module, never a line of a message.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const DEFAULT_DAYS: i64 = 14;
const WORKERS: usize = 8;
const TASKS: [&str; 4] = ["lead", "target", "review", "blueprint"];
const NOT_MEASURED: [&str; 4] = [
    "cached input and cost",
    "file size on disk (run --context-audit without --delivered)",
    "skill version (a transcript does not record it)",
    "opencode, Cursor, agy and Pi sessions",
];

// ── the window ───────────────────────────────────────────────────────────────

fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The days the report covers. Transcripts stamp UTC in one format, so the
/// bounds compare as text.
#[derive(Debug, Clone, Serialize)]
struct Window {
    since: String,
    until: String,
}

impl Window {
    fn ending(until: DateTime<Utc>, days: i64) -> Option<Self> {
        let since = until.checked_sub_signed(Duration::try_days(days)?)?;
        Some(Window {
            since: stamp(since),
            until: stamp(until),
        })
    }
}

/// The two transcript formats this report reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialect {
    Claude,
    Codex,
}

impl Dialect {
    fn name(self) -> &'static str {
        match self {
            Dialect::Claude => "claude",
            Dialect::Codex => "codex",
        }
    }
}

// ── transcript lines ─────────────────────────────────────────────────────────

/// Any JSON value read for the text in it. A shape with no text reads empty,
/// so one odd block never loses its line.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Text {
    Plain(String),
    Many(Vec<Text>),
    Block(Box<Block>),
    Other(serde::de::IgnoredAny),
}

#[derive(Debug, Deserialize)]
struct Block {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    name: Option<String>,
    tool_use_id: Option<String>,
    input: Option<ToolInput>,
    text: Option<String>,
    content: Option<Text>,
}

#[derive(Debug, Deserialize)]
struct ToolInput {
    file_path: Option<Text>,
    command: Option<Text>,
}

impl Text {
    /// The top-level pieces: the blocks of a list, or the value itself.
    fn pieces(&self) -> &[Text] {
        match self {
            Text::Many(items) => items,
            other => std::slice::from_ref(other),
        }
    }

    fn block(&self) -> Option<&Block> {
        match self {
            Text::Block(block) => Some(block),
            _ => None,
        }
    }

    fn flat(&self) -> String {
        match self {
            Text::Plain(text) => text.clone(),
            Text::Many(items) => items.iter().map(Text::flat).collect(),
            Text::Block(block) => match (&block.text, &block.content) {
                (Some(text), _) => text.clone(),
                (None, Some(content)) => content.flat(),
                (None, None) => String::new(),
            },
            Text::Other(_) => String::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    is_meta: Option<bool>,
    is_compact_summary: Option<bool>,
    attachment: Option<Attachment>,
    message: Option<Message>,
}

#[derive(Debug, Deserialize)]
struct Message {
    content: Option<Text>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attachment {
    #[serde(rename = "type")]
    kind: Option<String>,
    hook_event: Option<String>,
    content: Option<Text>,
    added_lines: Option<Text>,
    prompt: Option<Text>,
}

#[derive(Debug, Deserialize)]
struct CodexLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    payload: Option<CodexPayload>,
}

#[derive(Debug, Deserialize)]
struct CodexPayload {
    #[serde(rename = "type")]
    kind: Option<String>,
    role: Option<String>,
    call_id: Option<String>,
    input: Option<Text>,
    arguments: Option<Text>,
    output: Option<Text>,
    content: Option<Text>,
    source: Option<Text>,
}

/// The lines worth parsing. Most of a transcript is assistant text and hook
/// receipts, and a store holds gigabytes of it.
static CLAUDE_LINE: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    regex::bytes::Regex::new(r#""type":"(user|tool_use|hook_additional_context|skill_listing|agent_listing_delta|queued_command)""#)
        .expect("a literal pattern")
});
static CODEX_LINE: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    regex::bytes::Regex::new(
        r#""type":\s?"(session_meta|compacted|message|(custom_tool|function)_call(_output)?)""#,
    )
    .expect("a literal pattern")
});

// ── one session ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Part {
    Catalog,
    Entry,
    References,
    Rules,
    Mail,
}

const PARTS: [(Part, &str); 5] = [
    (Part::Catalog, "catalog"),
    (Part::Entry, "entry"),
    (Part::References, "references"),
    (Part::Rules, "rules"),
    (Part::Mail, "mail"),
];

/// Characters shown for the first time since a compaction, and shown again.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Tally {
    first: u64,
    repeats: u64,
}

impl Tally {
    fn add(&mut self, chars: u64, again: bool) {
        *(if again {
            &mut self.repeats
        } else {
            &mut self.first
        }) += chars;
    }
}

/// A command or file read that opened skill files.
struct SkillRead {
    /// `(skill, file)` for each reference the call names.
    references: Vec<(String, String)>,
    entry: Option<String>,
    /// Whether it read the installed skill. A read of the repo's own source
    /// is work on the skill, so its text is no delivery.
    installed: bool,
}

#[derive(Default)]
struct Session {
    subagent: bool,
    /// Whether any record falls inside the window.
    active: bool,
    compactions: u64,
    parts: BTreeMap<Part, Tally>,
    /// The `inform` rules on prompts, the ones a session filter may drop.
    /// None where the harness does not say which event carried a rule.
    prompt_inform: Option<Tally>,
    /// What the session loaded and opened up to the end of the window, also
    /// before it began: a lead that runs for weeks is still a lead.
    skills: BTreeSet<String>,
    skill_text: BTreeMap<String, u64>,
    opened: BTreeSet<(String, String)>,
    seen: HashSet<u64>,
    reads: HashMap<String, SkillRead>,
    answered: HashSet<String>,
    in_window: bool,
    /// Past the end of the window.
    over: bool,
}

static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"skills/([a-z0-9-]+)/references/([A-Za-z0-9_.-]+\.md)").expect("a literal pattern")
});
static ENTRY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"skills/([a-z0-9-]+)/SKILL\.md").expect("a literal pattern"));
static READER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(cat|sed|head|tail|rg|grep|awk|less|bat)\b").expect("a literal pattern")
});
static SKILL_BODY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^Base directory for this skill: [^\n]*/skills/([a-z0-9-]+)\s")
        .expect("a literal pattern")
});
static CODEX_SKILL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*<skill>\s*<name>(?:[^<:]*:)?([^<:]+)</name>").expect("a literal pattern")
});
static RULE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^- D\d+ \((\w+)\)").expect("a literal pattern"));

fn captured(re: &Regex, text: &str) -> Option<String> {
    Some(re.captures(text)?.get(1)?.as_str().to_string())
}

impl SkillRead {
    /// The skill files `call` reads, or none. The freshness check on a skill
    /// file names its path and shows none of its text.
    fn of(call: &str) -> Option<Self> {
        if call.contains("doctor plugin-file") {
            return None;
        }
        let references: Vec<(String, String)> = REFERENCE
            .captures_iter(call)
            .filter_map(|c| Some((c.get(1)?.as_str().into(), c.get(2)?.as_str().into())))
            .collect();
        let entry = captured(&ENTRY, call);
        (entry.is_some() || !references.is_empty()).then(|| SkillRead {
            references,
            entry,
            installed: call.contains("/.fno/install/") || call.contains("/plugins/"),
        })
    }
}

impl Session {
    /// Count `chars` for `part`. `key` is what makes two deliveries the same.
    fn add(&mut self, part: Part, key: &str, chars: usize) -> bool {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (part, key).hash(&mut hasher);
        let again = !self.seen.insert(hasher.finish());
        if self.in_window {
            self.parts.entry(part).or_default().add(chars as u64, again);
        }
        again
    }

    /// Step to the record stamped `at`. One with no stamp belongs to the
    /// record before it.
    fn step(&mut self, at: Option<&str>, window: &Window) {
        if let Some(at) = at {
            self.over = at > window.until.as_str();
            self.in_window = !self.over && at >= window.since.as_str();
        }
        self.active |= self.in_window;
    }

    fn compacted(&mut self) {
        self.seen.clear();
        self.compactions += u64::from(self.in_window);
    }

    fn skill_text(&mut self, part: Part, skill: &str, key: &str, chars: usize) {
        self.add(part, key, chars);
        if self.in_window {
            *self.skill_text.entry(skill.to_string()).or_default() += chars as u64;
        }
    }

    fn skill_body(&mut self, skill: String, text: &str) {
        self.skill_text(Part::Entry, &skill, &skill, text.chars().count());
        if !self.over {
            self.skills.insert(skill);
        }
    }

    /// The result of call `id`. A transcript can hold one result twice.
    fn answer(&mut self, id: &str, result: &Text) -> Option<SkillRead> {
        let read = self.reads.remove(id)?;
        if !self.answered.insert(id.to_string()) {
            return None;
        }
        if !self.over {
            self.opened.extend(read.references.iter().cloned());
        }
        if read.installed {
            let chars = result.flat().chars().count();
            if let Some((skill, _)) = read.references.first() {
                let files: Vec<&str> = read.references.iter().map(|(_, f)| f.as_str()).collect();
                let key = format!("{skill}/{}", files.join(" "));
                self.skill_text(Part::References, skill, &key, chars);
            } else if let Some(skill) = &read.entry {
                self.skill_text(Part::Entry, skill, skill, chars);
            }
        }
        Some(read)
    }

    /// The rule lines and the mail reminders in one piece of hook text.
    fn hook_text(&mut self, text: &str, at_prompt: bool) {
        let mut inside = false;
        for line in text.lines() {
            if line.starts_with("## Rules governing") {
                inside = true;
            } else if !inside {
                continue;
            } else if let Some(level) = captured(&RULE, line) {
                let chars = line.chars().count();
                let again = self.add(Part::Rules, line, chars);
                if self.in_window && at_prompt && level == "inform" {
                    if let Some(tally) = &mut self.prompt_inform {
                        tally.add(chars as u64, again);
                    }
                }
            } else if line.starts_with("## ") || line.starts_with('<') {
                inside = false;
            }
        }
        for reminder in text.split("<system-reminder>").skip(1) {
            let body = reminder.split("</system-reminder>").next().unwrap_or("");
            if body.contains("fmail-") || body.contains("fno mail") {
                for line in body.lines() {
                    self.add(Part::Mail, line, line.chars().count());
                }
            }
        }
    }

    /// A whole turn that is one mail: it opens with the envelope or its id.
    fn mail_turn(&mut self, text: &str) {
        let head: String = text.chars().take(400).collect();
        let marked = head.starts_with(['`', '@']) && head.contains("fmail-");
        if marked || head.starts_with("<fno_mail") {
            self.add(Part::Mail, text, text.chars().count());
        }
    }

    fn catalog(&mut self, text: &str) {
        for line in text.lines() {
            if line.trim_start_matches(['-', ' ']).starts_with("fno:") {
                self.add(Part::Catalog, line, line.chars().count());
            }
        }
    }

    fn claude_line(&mut self, line: ClaudeLine) {
        if line.is_compact_summary == Some(true) {
            return self.compacted();
        }
        if let Some(attachment) = &line.attachment {
            return self.claude_attachment(attachment);
        }
        let Some(content) = line.message.and_then(|m| m.content) else {
            return;
        };
        let user = line.kind.as_deref() == Some("user");
        for piece in content.pieces() {
            let block = piece.block();
            match block.and_then(|b| b.kind.as_deref()) {
                Some("tool_use") => {
                    if let Some(block) = block {
                        self.claude_call(block);
                    }
                }
                Some("tool_result") => {
                    if let Some(id) = block.and_then(|b| b.tool_use_id.as_deref()) {
                        self.answer(id, piece);
                    }
                }
                _ if user => {
                    let text = piece.flat();
                    if line.is_meta != Some(true) {
                        self.mail_turn(&text);
                    } else if let Some(skill) = captured(&SKILL_BODY, &text) {
                        self.skill_body(skill, &text);
                    }
                }
                _ => {}
            }
        }
    }

    fn claude_call(&mut self, block: &Block) {
        let (Some(id), Some(input)) = (&block.id, &block.input) else {
            return;
        };
        let (named, reads) = match block.name.as_deref() {
            Some("Read") => (&input.file_path, true),
            Some("Bash") => (&input.command, false),
            _ => return,
        };
        let call = named.as_ref().map(Text::flat).unwrap_or_default();
        if !reads && !READER.is_match(&call) {
            return;
        }
        if let Some(read) = SkillRead::of(&call) {
            self.reads.insert(id.clone(), read);
        }
    }

    fn claude_attachment(&mut self, attachment: &Attachment) {
        let shown = [&attachment.content, &attachment.added_lines];
        match attachment.kind.as_deref() {
            Some("skill_listing" | "agent_listing_delta") => {
                for piece in shown.into_iter().flatten().flat_map(Text::pieces) {
                    self.catalog(&piece.flat());
                }
            }
            Some("hook_additional_context") => {
                let at_prompt = attachment.hook_event.as_deref() == Some("UserPromptSubmit");
                for piece in attachment.content.iter().flat_map(Text::pieces) {
                    self.hook_text(&piece.flat(), at_prompt);
                }
            }
            Some("queued_command") => {
                if let Some(prompt) = &attachment.prompt {
                    self.mail_turn(&prompt.flat());
                }
            }
            _ => {}
        }
    }

    fn codex_line(&mut self, line: CodexLine) {
        let Some(payload) = line.payload else { return };
        match line.kind.as_deref() {
            Some("session_meta") => {
                // A spawned session names its parent in an object here.
                self.subagent |= matches!(payload.source, Some(Text::Block(_)));
            }
            Some("compacted") => self.compacted(),
            Some("response_item") => self.codex_item(&payload),
            _ => {}
        }
    }

    fn codex_item(&mut self, item: &CodexPayload) {
        match (item.kind.as_deref(), &item.call_id) {
            (Some("custom_tool_call" | "function_call"), Some(id)) => {
                let call = item.input.as_ref().or(item.arguments.as_ref());
                let call = call.map(Text::flat).unwrap_or_default();
                if let Some(read) = SkillRead::of(&call).filter(|_| READER.is_match(&call)) {
                    self.reads.insert(id.clone(), read);
                }
            }
            (Some("custom_tool_call_output" | "function_call_output"), Some(id)) => {
                let Some(output) = &item.output else { return };
                // Codex has no skill call: opening the file is the load.
                let entry = self.answer(id, output).filter(|r| r.installed);
                if let Some(skill) = entry.and_then(|r| r.entry).filter(|_| !self.over) {
                    self.skills.insert(skill);
                }
            }
            (Some("message"), _) => {
                let user = item.role.as_deref() == Some("user");
                if !user && item.role.as_deref() != Some("developer") {
                    return;
                }
                for piece in item.content.iter().flat_map(Text::pieces) {
                    let text = piece.flat();
                    if let Some(skill) = captured(&CODEX_SKILL, &text).filter(|_| user) {
                        self.skill_body(skill, &text);
                    } else if text.trim_start().starts_with("<skills_instructions>") {
                        self.catalog(&text);
                    } else {
                        self.hook_text(&text, false);
                        if user {
                            self.mail_turn(&text);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Count one transcript. A line that does not parse is skipped: the last line
/// of a live session is often half written.
fn read_session(
    mut lines: impl BufRead,
    dialect: Dialect,
    window: &Window,
) -> std::io::Result<Session> {
    let codex = dialect == Dialect::Codex;
    let mut session = Session {
        prompt_inform: (!codex).then(Tally::default),
        ..Session::default()
    };
    let wanted = if codex { &CODEX_LINE } else { &CLAUDE_LINE };
    let mut raw = Vec::new();
    loop {
        raw.clear();
        if lines.read_until(b'\n', &mut raw)? == 0 {
            return Ok(session);
        }
        if !wanted.is_match(&raw) {
            continue;
        }
        if codex {
            let Ok(line) = serde_json::from_slice::<CodexLine>(&raw) else {
                continue;
            };
            session.step(line.timestamp.as_deref(), window);
            session.codex_line(line);
        } else {
            let Ok(line) = serde_json::from_slice::<ClaudeLine>(&raw) else {
                continue;
            };
            session.step(line.timestamp.as_deref(), window);
            session.claude_line(line);
        }
    }
}

// ── the store ────────────────────────────────────────────────────────────────

/// The sessions of one harness, and the files that could not be read.
#[derive(Default)]
struct Store {
    sessions: Vec<Session>,
    unreadable: usize,
}

/// Every transcript touched since the window opened. None when the harness
/// keeps no store here.
fn transcripts(dialect: Dialect, window: &Window) -> Option<Vec<PathBuf>> {
    let files: Vec<PathBuf> = if dialect == Dialect::Codex {
        crate::session_backfill::codex_rollouts()
            .into_values()
            .collect()
    } else {
        crate::daemon::index_tree(&crate::claude_drive::claude_projects_dir(), 0)
            .ok()?
            .into_iter()
            .map(|(_, path)| path)
            .collect()
    };
    let fresh = |path: &PathBuf| {
        path.extension().is_some_and(|e| e == "jsonl")
            && std::fs::metadata(path)
                .and_then(|m| m.modified())
                .is_ok_and(|t| stamp(t.into()) >= window.since)
    };
    (!files.is_empty()).then(|| files.into_iter().filter(fresh).collect())
}

fn read_store(files: &[PathBuf], dialect: Dialect, window: &Window) -> Store {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let store = std::sync::Mutex::new(Store::default());
    std::thread::scope(|scope| {
        for _ in 0..WORKERS.min(files.len()) {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(path) = files.get(index) else { break };
                let read = std::fs::File::open(path)
                    .and_then(|f| read_session(std::io::BufReader::new(f), dialect, window));
                let Ok(mut store) = store.lock() else { break };
                match read {
                    Ok(mut session) if session.active => {
                        session.subagent |= path.components().any(|c| c.as_os_str() == "subagents");
                        store.sessions.push(session);
                    }
                    Ok(_) => {}
                    Err(_) => store.unreadable += 1,
                }
            });
        }
    });
    store.into_inner().unwrap_or_default()
}

// ── the report ───────────────────────────────────────────────────────────────

/// Median and p90 of a figure per session. None when no session has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct Spread {
    median: u64,
    p90: u64,
}

fn spread(values: impl Iterator<Item = u64>) -> Option<Spread> {
    let mut values: Vec<u64> = values.collect();
    values.sort_unstable();
    Some(Spread {
        median: *values.get(values.len() / 2)?,
        p90: *values.get(values.len() * 9 / 10)?,
    })
}

#[derive(Debug, Serialize)]
struct PartReport {
    first: u64,
    repeats: u64,
    repeated_percent: Option<u64>,
    per_session: Option<Spread>,
}

impl PartReport {
    fn of(tallies: impl Iterator<Item = Tally> + Clone) -> Self {
        let sum = tallies.clone().fold(Tally::default(), |a, b| Tally {
            first: a.first + b.first,
            repeats: a.repeats + b.repeats,
        });
        let all = sum.first + sum.repeats;
        PartReport {
            first: sum.first,
            repeats: sum.repeats,
            repeated_percent: (all > 0).then(|| (sum.repeats * 100 + all / 2) / all),
            per_session: spread(tallies.map(|t| t.first + t.repeats)),
        }
    }
}

/// The main sessions that loaded one skill. A target session that also loaded
/// review is in both groups.
#[derive(Debug, Serialize)]
struct TaskReport {
    task: &'static str,
    sessions: usize,
    compactions: u64,
    parts: BTreeMap<&'static str, PartReport>,
    /// None is unknown: the harness does not name the event of a rule.
    inform_rules_at_prompts: Option<PartReport>,
    /// The two skill text figures cover sessions that loaded the skill inside
    /// the window and had no compaction.
    sessions_with_whole_text: usize,
    own_skill_text: Option<Spread>,
    all_skill_text: Option<Spread>,
    reached_ship: usize,
    reached_ship_with_no_own_reference: usize,
    /// How many sessions opened each of the task's own references.
    own_references: BTreeMap<String, usize>,
}

impl TaskReport {
    fn of(task: &'static str, sessions: &[&Session]) -> Self {
        let whole = || {
            sessions
                .iter()
                .filter(|s| s.compactions == 0 && s.skill_text.contains_key(task))
        };
        let shipped: Vec<&&Session> = sessions
            .iter()
            .filter(|s| s.skills.contains("ship"))
            .collect();
        let mut own_references = BTreeMap::new();
        for (skill, file) in sessions.iter().flat_map(|s| &s.opened) {
            if skill == task {
                *own_references.entry(file.clone()).or_default() += 1;
            }
        }
        let inform: Option<Vec<Tally>> = sessions.iter().map(|s| s.prompt_inform).collect();
        TaskReport {
            task,
            sessions: sessions.len(),
            compactions: sessions.iter().map(|s| s.compactions).sum(),
            parts: PARTS
                .iter()
                .map(|(part, name)| {
                    let tallies = sessions
                        .iter()
                        .map(|s| s.parts.get(part).copied().unwrap_or_default());
                    (*name, PartReport::of(tallies))
                })
                .collect(),
            inform_rules_at_prompts: inform.map(|t| PartReport::of(t.into_iter())),
            sessions_with_whole_text: whole().count(),
            own_skill_text: spread(
                whole().map(|s| s.skill_text.get(task).copied().unwrap_or_default()),
            ),
            all_skill_text: spread(whole().map(|s| s.skill_text.values().sum::<u64>())),
            reached_ship: shipped.len(),
            reached_ship_with_no_own_reference: shipped
                .iter()
                .filter(|s| !s.opened.iter().any(|(skill, _)| skill == task))
                .count(),
            own_references,
        }
    }
}

#[derive(Debug, Serialize)]
struct HarnessReport {
    harness: &'static str,
    main_sessions: usize,
    subagent_sessions: usize,
    unreadable_files: usize,
    tasks: Vec<TaskReport>,
}

#[derive(Debug, Serialize)]
struct Report {
    schema_version: u32,
    unit: &'static str,
    window: Window,
    fno_version: &'static str,
    fno_revision: &'static str,
    harnesses: Vec<HarnessReport>,
    /// Harnesses with no readable transcript store on this machine.
    no_store: Vec<&'static str>,
    /// Reference files under `--source` that no session opened. None when the
    /// source holds no skills.
    references_never_opened: Option<Vec<String>>,
    references_on_disk: Option<usize>,
    not_measured: [&'static str; 4],
}

fn harness_report(harness: &'static str, store: &Store) -> HarnessReport {
    let main: Vec<&Session> = store.sessions.iter().filter(|s| !s.subagent).collect();
    let tasks = TASKS.into_iter().map(|task| {
        let of_task: Vec<&Session> = main
            .iter()
            .filter(|s| s.skills.contains(task))
            // A lead that starts work itself is still a lead session.
            .filter(|s| task != "target" || !s.skills.contains("lead"))
            .copied()
            .collect();
        TaskReport::of(task, &of_task)
    });
    HarnessReport {
        harness,
        main_sessions: main.len(),
        subagent_sessions: store.sessions.len() - main.len(),
        unreadable_files: store.unreadable,
        tasks: tasks.collect(),
    }
}

/// `skill/file` for each reference in the plugin at `source`.
fn references_on_disk(source: &Path) -> Option<BTreeSet<(String, String)>> {
    let mut found = BTreeSet::new();
    for skill in std::fs::read_dir(source.join("skills")).ok()?.flatten() {
        // Most skills keep no references folder.
        let Ok(files) = std::fs::read_dir(skill.path().join("references")) else {
            continue;
        };
        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            if name.ends_with(".md") {
                found.insert((skill.file_name().to_string_lossy().into_owned(), name));
            }
        }
    }
    Some(found)
}

fn build_report(
    window: Window,
    source: &Path,
    stores: Vec<(&'static str, Option<Store>)>,
) -> Report {
    let opened: BTreeSet<&(String, String)> = stores
        .iter()
        .filter_map(|(_, store)| store.as_ref())
        .flat_map(|store| store.sessions.iter().flat_map(|s| &s.opened))
        .collect();
    let disk = references_on_disk(source);
    Report {
        schema_version: 1,
        unit: "characters",
        window,
        fno_version: env!("CARGO_PKG_VERSION"),
        fno_revision: env!("FNO_AGENT_GIT_REV"),
        references_on_disk: disk.as_ref().map(BTreeSet::len),
        references_never_opened: disk.map(|disk| {
            disk.iter()
                .filter(|reference| !opened.contains(reference))
                .map(|(skill, file)| format!("{skill}/{file}"))
                .collect()
        }),
        no_store: stores
            .iter()
            .filter(|(_, store)| store.is_none())
            .map(|(harness, _)| *harness)
            .collect(),
        harnesses: stores
            .iter()
            .filter_map(|(harness, store)| Some(harness_report(*harness, store.as_ref()?)))
            .collect(),
        not_measured: NOT_MEASURED,
    }
}

// ── the text form ────────────────────────────────────────────────────────────

fn or_unknown(value: Option<impl std::fmt::Display>) -> String {
    value.map_or_else(|| "unknown".to_string(), |v| v.to_string())
}

fn part_line(name: &str, part: &PartReport) -> String {
    format!(
        "    {name:<18} {:>10} {:>10} {:>8} {:>9} {:>9}",
        part.first,
        part.repeats,
        or_unknown(part.repeated_percent.map(|p| format!("{p}%"))),
        or_unknown(part.per_session.map(|s| s.median)),
        or_unknown(part.per_session.map(|s| s.p90)),
    )
}

fn task_lines(task: &TaskReport) -> Vec<String> {
    let name = task.task;
    let head = format!(
        "  {name}: {} session(s), {} compaction(s)",
        task.sessions, task.compactions
    );
    if task.sessions == 0 {
        return vec![head];
    }
    let mut lines = vec![
        head,
        format!(
            "    {:<18} {:>10} {:>10} {:>8} {:>9} {:>9}",
            "part", "first", "repeats", "repeated", "median", "p90"
        ),
    ];
    lines.extend(PARTS.iter().filter_map(|(_, part)| {
        let report = task.parts.get(part)?;
        Some(part_line(part, report))
    }));
    lines.push(match &task.inform_rules_at_prompts {
        Some(inform) => part_line("inform at prompts", inform),
        None => format!("    {:<18} unknown", "inform at prompts"),
    });
    for (label, text) in [("own", task.own_skill_text), ("all", task.all_skill_text)] {
        lines.push(format!(
            "    {label} skill text, {} session(s) that loaded it here with no compaction: median {}, p90 {}",
            task.sessions_with_whole_text,
            or_unknown(text.map(|t| t.median)),
            or_unknown(text.map(|t| t.p90)),
        ));
    }
    lines.push(format!(
        "    {} reached ship, {} of them opened no {name} reference",
        task.reached_ship, task.reached_ship_with_no_own_reference
    ));
    lines
}

fn text_lines(report: &Report) -> Vec<String> {
    let mut lines = vec![
        "fno doctor --context-audit --delivered".to_string(),
        format!(
            "  {} to {}, in {}, fno {} ({})",
            report.window.since,
            report.window.until,
            report.unit,
            report.fno_version,
            report.fno_revision
        ),
    ];
    for harness in &report.harnesses {
        lines.push(format!(
            "{}: {} main and {} subagent session(s), {} unreadable file(s)",
            harness.harness,
            harness.main_sessions,
            harness.subagent_sessions,
            harness.unreadable_files
        ));
        lines.extend(harness.tasks.iter().flat_map(task_lines));
    }
    for harness in &report.no_store {
        lines.push(format!("{harness}: unknown, no readable transcript store"));
    }
    lines.push(format!(
        "references no session opened: {} of {} (the list is in --json)",
        or_unknown(report.references_never_opened.as_ref().map(Vec::len)),
        or_unknown(report.references_on_disk),
    ));
    lines.push(format!("not measured: {}", report.not_measured.join("; ")));
    lines
}

// ── the command ──────────────────────────────────────────────────────────────

struct Args {
    window: Window,
    source: PathBuf,
    json: bool,
}

/// None for a flag this report does not take, or a value it cannot read.
fn parse(args: &[String]) -> Option<Args> {
    let (mut days, mut until) = (DEFAULT_DAYS, Utc::now());
    let (mut source, mut json) = (PathBuf::from("."), false);
    let mut rest = args.iter();
    while let Some(word) = rest.next() {
        match word.as_str() {
            "--delivered" => {}
            "--json" | "-J" => json = true,
            "--source" => source = rest.next()?.into(),
            "--days" => days = rest.next()?.parse::<i64>().ok().filter(|d| *d > 0)?,
            "--until" => {
                until = DateTime::parse_from_rfc3339(rest.next()?)
                    .ok()?
                    .with_timezone(&Utc)
            }
            _ => return None,
        }
    }
    Some(Args {
        window: Window::ending(until, days)?,
        source,
        json,
    })
}

pub fn run(args: &[String]) -> i32 {
    let Some(args) = parse(args) else {
        eprintln!(
            "usage: fno doctor --context-audit --delivered [--days <n>] \
[--until <2026-12-24T00:00:00Z>] [--source <plugin-root>] [--json]"
        );
        return 2;
    };
    let stores = [Dialect::Claude, Dialect::Codex]
        .into_iter()
        .map(|dialect| {
            let files = transcripts(dialect, &args.window);
            let store = files.map(|files| read_store(&files, dialect, &args.window));
            (dialect.name(), store)
        })
        .collect();
    let report = build_report(args.window, &args.source, stores);
    if args.json {
        println!("{}", serde_json::json!(report));
    } else {
        println!("{}", text_lines(&report).join("\n"));
    }
    0
}

#[cfg(test)]
#[path = "context_delivered_tests.rs"]
mod tests;
