//! The stop hook's lead-turn gate: the checks on the turn a lead ends.
//!
//! 1. A waiting-on-you line goes back to the lead when this turn read no
//!    live state behind it. An ask is said once and re-raised only on a
//!    state change, and only a fresh read tells the two apart (a lead once
//!    re-sent "the rc waits for your approval" hours after the user approved
//!    it and the run published).
//! 2. A waiting-on-you line that two earlier replies already carried goes
//!    back to be filed on the question board once. The board renders the
//!    footer; a typed one repeats the ask until the user stops reading it.
//! 3. A waiting-on-you line goes back when the reply does not carry the
//!    number of its open question. The user answers by number, and a PR
//!    number alone finds nothing.
//! 4. A node the lead filed from a user request goes back when it
//!    leaves the turn as a bare idea: neither dispatched (a claim on it, or a
//!    status past the idea rungs) nor parked with a named reason (a deferral,
//!    which always carries one, or a blocker).
//!
//! Checks 1 to 3 read only a line that names work: a sentence that names none
//! can ask for nothing. A PR, a node and a worker are work. For checks 1 and 2
//! a release version and a question number are work too.
//!
//! A turn is every row after the previous end-of-turn reply, so a beat woken
//! by a loop, mail or hook row is its own turn whatever shape the wake takes.
//! Claude transcripts only: a codex rollout carries no claude assistant row,
//! so the gate passes it.

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::Path;

use serde::Deserialize;

use crate::outstanding::Question;
use crate::question_lookup::{asked_on, names_worker, Board, BoardUnread, Subject};
use crate::repeated_asks::{same_ask, waiting_asks, waiting_asks_in};

/// The transcript tail the gate reads. A lead transcript grows for days; the
/// current turn sits at the end.
const TAIL_BYTES: u64 = 8 * 1024 * 1024;
/// How far back the filing check reaches past the turn start (an SQLite
/// date modifier), so a node filed before a blocked stop is still read on
/// the next one.
const FILING_LOOKBACK: &str = "-2 hours";
/// Shell commands that read live state an ask can rest on. The check-in is
/// not one: a lead runs it every beat, so it would clear every stale ask.
const LIVE_READS: &[&str] = &[
    "gh run ",
    "gh pr ",
    "gh api ",
    "gh release ",
    "fno inbox ",
    "fno do pr ",
    "fno backlog get ",
];
/// How many earlier replies must already carry an ask before the same line
/// in this reply counts as a repeat to file: the third statement, so an ask
/// said twice never reaches a fourth.
const REPEAT_PRIOR: usize = 2;
/// How many earlier end-of-turn replies the repeat check reads.
const PRIOR_WINDOW: usize = 20;
/// The door that files an ask on the question board.
const FILING_DOOR: &str = "fno inbox outstanding ask";
/// The statuses a bare filing holds: nothing has picked the node up.
const UNDISPATCHED: &[&str] = &["idea", "intake", "triage", "design"];

#[derive(Debug, Default)]
pub(super) struct Turn {
    /// The timestamp of the first row after the previous end-of-turn reply.
    started_at: Option<String>,
    /// Every shell command the lead ran in this turn.
    commands: Vec<String>,
    /// The text of the last end-of-turn replies before this turn, oldest first.
    prior_replies: Vec<String>,
}

/// What the gate decided on the ending turn.
#[derive(Debug, PartialEq)]
pub(super) enum Verdict {
    Pass,
    Block(String),
    /// The turn ends, and the person reads why a check did not run.
    Unchecked(String),
}

pub(super) fn gate(transcript: &Path, session_ids: &[&str], message: &str) -> Verdict {
    let Some(turn) = read_tail(transcript).and_then(|raw| parse_turn(&raw, message)) else {
        return Verdict::Pass;
    };
    let graph = crate::backlog::database_path(&crate::graph_get::default_graph_path());
    let facts = LiveFacts::new(&graph, session_ids);
    if let Some(reason) =
        unread_ask(message, &turn, &facts).or_else(|| repeated_ask(message, &turn, &facts))
    {
        return Verdict::Block(reason);
    }
    let numbered = unnumbered_ask(message, &turn, &facts);
    if matches!(numbered, Verdict::Block(_)) {
        return numbered;
    }
    let nodes = turn
        .started_at
        .as_deref()
        .map(|since| undispatched_operator_nodes(&graph, session_ids, since, FILING_LOOKBACK));
    match nodes.filter(|nodes| !nodes.is_empty()) {
        Some(nodes) => Verdict::Block(undispatched_reason(&nodes, lead_level(session_ids))),
        None => numbered,
    }
}

/// What the question-number check reads outside the reply.
trait Facts {
    /// The workers a reply can name.
    fn workers(&self) -> Vec<Subject>;
    /// The id of the node `word` names, if one exists.
    fn node(&self, word: &str) -> Option<String>;
    /// Whether the PR is merged or closed, or the node is done.
    fn settled(&self, subject: &Subject) -> bool;
    fn board(&self) -> Result<Board, BoardUnread>;
}

struct LiveFacts<'a> {
    graph: &'a Path,
    session_ids: &'a [&'a str],
}

impl<'a> LiveFacts<'a> {
    fn new(graph: &'a Path, session_ids: &'a [&'a str]) -> Self {
        Self { graph, session_ids }
    }
}

impl Facts for LiveFacts<'_> {
    fn workers(&self) -> Vec<Subject> {
        let path = crate::paths::AgentsHome::from_env().registry_json();
        let rows = crate::state::load_registry(&path)
            .map(|registry| registry.entries)
            .unwrap_or_default();
        rows.into_iter()
            .filter(|row| !crate::lead_state::is_terminal(row))
            .filter(|row| {
                // A lead's own name in its own reply is not a waiting worker.
                let own = row.harness_session_id.as_deref();
                row.name.len() > 3 && !own.is_some_and(|id| self.session_ids.contains(&id))
            })
            .map(|row| Subject::Worker {
                name: row.name,
                session: row.harness_session_id,
            })
            .collect()
    }

    fn node(&self, word: &str) -> Option<String> {
        crate::numbers::resolve_node_ref(word)
    }

    fn settled(&self, subject: &Subject) -> bool {
        settled_in(self.graph, subject)
    }

    fn board(&self) -> Result<Board, BoardUnread> {
        Board::read(&std::env::current_dir().unwrap_or_default())
    }
}

/// The graph's word on a PR or a node. Two repos can hold one PR number, so
/// the newest row under it decides. An unreadable graph settles nothing.
fn settled_in(graph: &Path, subject: &Subject) -> bool {
    let (sql, key) = match subject {
        Subject::Pr(pr) => (
            "SELECT 1 FROM (SELECT merge_status FROM pull_requests WHERE number = ?1 \
             ORDER BY julianday(created_at) DESC LIMIT 1) \
             WHERE merge_status IN ('merged', 'closed')",
            pr.to_string(),
        ),
        Subject::Node(id) => (
            "SELECT 1 FROM nodes WHERE id = ?1 AND status IN ('done', 'superseded')",
            id.clone(),
        ),
        _ => return false,
    };
    crate::store_conn::open_read(graph).is_ok_and(|db| db.query_row(sql, [key], |_| Ok(())).is_ok())
}

/// Whether the reply itself says PR `pr` merged or closed. One unclear
/// statement, such as `not merged PR 1990`, leaves it open: an extra turn
/// costs less than an ask with no number.
fn said_closed(message: &str, pr: u64) -> bool {
    let ended = "(?:merged|closed|landed)";
    let pattern = format!(
        r"(?i)\b{ended}\s+(?:PR\s*)?#?{pr}\b|\b{pr}\b[\s:(]+(?:(?:is|was|has|got|been|now|already|just)\s+)*{ended}\b"
    );
    let Ok(re) = regex::Regex::new(&pattern) else {
        return false;
    };
    let mut said = re.find_iter(message).peekable();
    said.peek().is_some()
        && said.all(|found| {
            let before = message.get(..found.start()).unwrap_or_default();
            let clause = before.rsplit(['.', ':', ';', '!', '?', '\n']).next();
            let after = message.get(found.end()..).unwrap_or_default().trim_start();
            !unclear_regex().is_match(clause.unwrap_or_default())
                && !after.starts_with('?')
                && !words(after).next().is_some_and(is_condition)
        })
}

/// A word before `merged` that makes it a negation, a condition or a wish.
fn unclear_regex() -> &'static regex::Regex {
    static UNCLEAR: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    UNCLEAR.get_or_init(|| {
        regex::Regex::new(
            r"(?i)\b(?:not|never|no|nothing|cannot|without|if|when|once|until|unless|before|after|will|would|could|should|can|may|to|want|need|get)\b|n['\u{2019}]t\b",
        )
        .expect("unclear regex is valid")
    })
}

/// A word right after `merged` that says when, not that.
fn is_condition(word: &str) -> bool {
    ["if", "when", "once", "until", "unless", "after", "pending"]
        .iter()
        .any(|condition| word.eq_ignore_ascii_case(condition))
}

/// The PRs, nodes and workers `text` names.
fn subjects_in(text: &str, workers: &[Subject], facts: &dyn Facts) -> Vec<Subject> {
    let text = text.replace("PRs ", "PR ");
    let spelled = crate::needs::named_prs(&text, false);
    let mut out: Vec<Subject> = crate::needs::named_prs(&text, true)
        .into_iter()
        // A bare `#2` can be an option, so a short number needs the word PR.
        .filter(|pr| *pr >= 100 || spelled.contains(pr))
        .map(Subject::Pr)
        .collect();
    out.extend(
        words(&text)
            .map(str::to_lowercase)
            .filter(|word| crate::backlog::node_ref::is_wellformed_node_id(word))
            .filter_map(|word| facts.node(&word))
            .map(Subject::Node),
    );
    let named =
        |w: &&Subject| matches!(w, Subject::Worker { name, .. } if names_worker(&text, name));
    out.extend(workers.iter().filter(named).cloned());
    out
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '-'))
        .filter(|word| !word.is_empty())
}

/// What can stand between a joined PR and the next: `(D12)` or `D12`.
const PR_NOTE: &str = r"(?:[,:]?\s*\([^()]*\)|[,:]?\s+D\d+\b)";

/// The PRs `text` joins, as in `PR 1990 and PR 2004` or `PRs 1990, 2004 or
/// 2010`, and the text around them. A number below 100 can be a count.
fn joined_prs(text: &str) -> Option<(Vec<Subject>, String)> {
    static JOINED: std::sync::OnceLock<(regex::Regex, regex::Regex)> = std::sync::OnceLock::new();
    let (joined, note) = JOINED.get_or_init(|| {
        let next = r"(?:\s*,\s*(?:(?:and|or)\s+)?|\s+(?:and|or)\s+|\s*[/&+]\s*)";
        let pr = r"(?:\bPR[\s#:/-]*|#)\d+\b";
        let run = format!(
            r"(?i)\bPRs\s+#?\d+\b{PR_NOTE}?(?:{next}(?:PR\s*)?#?\d+\b{PR_NOTE}?)+|{pr}{PR_NOTE}?(?:{next}{pr}{PR_NOTE}?)+"
        );
        (
            regex::Regex::new(&run).expect("joined regex is valid"),
            regex::Regex::new(&format!("(?i){PR_NOTE}")).expect("note regex is valid"),
        )
    });
    let text = text.replace(['*', '`'], "");
    let run = joined.find(&text)?;
    let prs: Vec<Subject> = note
        .replace_all(run.as_str(), " ")
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|digits| digits.parse::<u64>().ok())
        .filter(|pr| *pr >= 100)
        .map(Subject::Pr)
        .collect();
    let around = format!("{} {}", text.get(..run.start())?, text.get(run.end()..)?);
    (prs.len() > 1).then_some((prs, around))
}

/// The question numbers `text` names, each as its stored id.
fn numbers_in(text: &str) -> Vec<Subject> {
    words(text)
        .filter(|word| crate::numbers::reads_as_number(word))
        .map(|word| {
            let id = crate::numbers::resolve('q', word);
            Subject::Question(id.unwrap_or_else(|| word.to_ascii_uppercase()))
        })
        .collect()
}

/// Whether `text` names a release version: `v0.0.26`, `0.0.26`, `0.0.26rc1`.
fn names_release(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        let word = word.trim_start_matches(|c: char| !c.is_alphanumeric());
        let mut parts = word.trim_start_matches(['v', 'V']).splitn(3, '.');
        let whole = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        parts.next().is_some_and(whole)
            && parts.next().is_some_and(whole)
            && parts
                .next()
                .is_some_and(|patch| patch.starts_with(|c: char| c.is_ascii_digit()))
    })
}

/// The first ask of `message` that names work and that `held` holds: in its
/// sentence, in the one before it, or in its list. Work is a PR, a node, a
/// worker, a release version or a question number.
fn ask_on_work(message: &str, facts: &dyn Facts, held: impl Fn(&str) -> bool) -> Option<String> {
    let mut asks = waiting_asks(message);
    asks.retain(|waiting| held(&waiting.ask));
    if asks.is_empty() {
        return None;
    }
    let workers = facts.workers();
    let named = |text: &str| {
        names_release(text)
            || words(text).any(crate::numbers::reads_as_number)
            || !subjects_in(text, &workers, facts).is_empty()
    };
    asks.into_iter()
        .find(|waiting| {
            named(waiting.sentence)
                || (waiting.items.is_empty() && named(waiting.before))
                || waiting.items.iter().any(|item| named(item))
        })
        .map(|waiting| waiting.ask)
}

/// Work an ask names, and the line its number belongs in.
struct Owed<'a> {
    ask: &'a str,
    subjects: Vec<Subject>,
    near: &'a str,
    /// The PRs of a joined ask, each owed on its own.
    joined: Vec<Subject>,
}

/// Block when an ask names a PR, a node or a worker and the reply does not
/// carry the number of its open question. An ask that names none of them, and
/// one about a merged or closed PR or a done node, passes. One number clears
/// all the work of an ask, unless joined PRs are the only work it names: then
/// each PR needs its own. Another PR beside other work can be context.
fn unnumbered_ask(message: &str, turn: &Turn, facts: &dyn Facts) -> Verdict {
    let asks = waiting_asks(message);
    if asks.is_empty() {
        return Verdict::Pass;
    }
    let workers = facts.workers();
    let is_open = |subject: &Subject| {
        let said = matches!(subject, Subject::Pr(pr) if said_closed(message, *pr));
        !said && !facts.settled(subject)
    };
    let open_work = |text: &str| -> Vec<Subject> {
        let mut found = subjects_in(text, &workers, facts);
        found.retain(is_open);
        found
    };
    // Each ask, the text that names its work, and the line of its number.
    let mut named: Vec<(&str, &str, &str)> = Vec::new();
    for waiting in &asks {
        let alone = waiting.items.is_empty() && open_work(waiting.sentence).is_empty();
        let text = if alone {
            waiting.before
        } else {
            waiting.sentence
        };
        named.push((waiting.ask.as_str(), text, waiting.line));
        named.extend(waiting.items.iter().map(|item| (item.trim(), *item, *item)));
    }
    let mut owed: Vec<Owed> = Vec::new();
    for (ask, text, near) in named {
        let joined = joined_prs(text).filter(|(_, around)| open_work(around).is_empty());
        let (joined, _) = joined.unwrap_or_default();
        let groups = if joined.is_empty() {
            vec![open_work(text)]
        } else {
            let open = joined.iter().filter(|pr| is_open(pr));
            open.map(|pr| vec![pr.clone()]).collect()
        };
        let groups = groups.into_iter().filter(|subjects| !subjects.is_empty());
        owed.extend(groups.map(|subjects| Owed {
            ask,
            subjects,
            near,
            joined: joined.clone(),
        }));
    }
    let Some(first) = owed.first() else {
        return Verdict::Pass;
    };
    let board = match facts.board() {
        Ok(board) => board,
        Err(BoardUnread(e)) => {
            return Verdict::Unchecked(format!(
                "The question board could not be read ({e}), so this turn ended without the check \
that {} carries its question number.",
                join(&first.subjects)
            ))
        }
    };
    let said = numbers_in(message);
    let mut unchecked = Verdict::Pass;
    for Owed {
        ask,
        subjects,
        near,
        joined,
    } in &owed
    {
        let of_work = |q: &&Question| subjects.iter().any(|s| s.covers(q));
        let open: Vec<&Question> = board.questions.iter().filter(of_work).collect();
        let mut beside = numbers_in(near);
        // The number of another joined PR is not this one's.
        let of_other = |q: &Question| joined.iter().any(|pr| pr.covers(q));
        let numbered = open.iter().any(|q| said.iter().any(|n| n.covers(q)))
            || board
                .questions
                .iter()
                .any(|q| !of_other(q) && beside.iter().any(|n| n.covers(q)));
        if numbered {
            continue;
        }
        let work = join(subjects);
        if !open.is_empty() {
            return Verdict::Block(unnumbered_reason(ask, &work, &open));
        }
        // An ask filed in this turn can still wait for its number.
        if turn.commands.iter().any(|c| c.contains(FILING_DOOR)) {
            continue;
        }
        if let Some(lag) = &board.lag {
            unchecked = Verdict::Unchecked(format!(
                "No open question for {work} is on this machine, and it can be on another one. {lag}"
            ));
            continue;
        }
        beside.retain(|n| !board.questions.iter().any(|q| n.covers(q)));
        return Verdict::Block(unfiled_reason(ask, &work, &beside));
    }
    unchecked
}

fn join(subjects: &[Subject]) -> String {
    let names: Vec<String> = subjects.iter().map(Subject::to_string).collect();
    names.join(", ")
}

fn unnumbered_reason(ask: &str, work: &str, open: &[&Question]) -> String {
    let list: Vec<String> = open
        .iter()
        .map(|q| {
            format!(
                "{} (asked on {}): \"{}\"",
                crate::numbers::display(&q.id),
                asked_on(q),
                crate::outstanding::one_line(&q.question, 160).0
            )
        })
        .collect();
    format!(
        "This reply says {work} waits on the user (\"{ask}\") and does not name the question. The \
user answers by number. Open for {work}: {}. Put the number beside {work} in the reply.",
        list.join("; ")
    )
}

fn unfiled_reason(ask: &str, work: &str, beside: &[Subject]) -> String {
    let closed = if beside.is_empty() {
        String::new()
    } else {
        format!(" {} is not an open question.", join(beside))
    };
    format!(
        "This reply says {work} waits on the user (\"{ask}\"), and no question is open for it.\
{closed} File it: {FILING_DOOR} --question-file q.md --node <node>. Then put its D number beside \
{work} in the reply. If nothing waits on the user, drop the line."
    )
}

/// The role level the registry holds for the first of these sessions that
/// carries one. An unreadable registry or an unpromoted session reads as
/// none, which keeps the dispatch wording.
fn lead_level(session_ids: &[&str]) -> Option<i64> {
    let registry =
        crate::state::load_registry(&crate::paths::AgentsHome::from_env().registry_json()).ok()?;
    registry
        .entries
        .iter()
        .filter(|row| {
            row.harness_session_id
                .as_deref()
                .is_some_and(|id| !id.is_empty() && session_ids.contains(&id))
        })
        .find_map(|row| row.role_level.map(i64::from))
}

fn read_tail(transcript: &Path) -> Option<String> {
    let mut file = std::fs::File::open(transcript).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    // A cut first line is half a row; drop it.
    Some(if start > 0 {
        text.split_once('\n')
            .map(|(_, rest)| rest.to_string())
            .unwrap_or_default()
    } else {
        text
    })
}

/// One transcript row, parsed once. Only the fields the gate reads.
#[derive(Deserialize)]
struct Row {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(rename = "isSidechain", default)]
    is_sidechain: bool,
    timestamp: Option<String>,
    message: Option<Message>,
}

#[derive(Deserialize)]
struct Message {
    id: Option<String>,
    stop_reason: Option<String>,
    content: Option<Content>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Blocks(Vec<Block>),
}

#[derive(Deserialize)]
struct Block {
    #[serde(rename = "type", default)]
    kind: String,
    name: Option<String>,
    text: Option<String>,
    input: Option<BlockInput>,
}

#[derive(Deserialize)]
struct BlockInput {
    // Another tool's input can carry a non-string `command`; that must not
    // drop the row and the Bash calls beside it.
    command: Option<serde_json::Value>,
}

impl Row {
    fn is_assistant(&self) -> bool {
        self.kind == "assistant"
    }

    fn is_end_turn_reply(&self) -> bool {
        self.is_assistant()
            && self.message.as_ref().and_then(|m| m.stop_reason.as_deref()) == Some("end_turn")
    }

    fn blocks(&self) -> &[Block] {
        match self.message.as_ref().and_then(|m| m.content.as_ref()) {
            Some(Content::Blocks(blocks)) => blocks,
            _ => &[],
        }
    }

    /// The reply text, joined the way the loop-check reader joins it.
    fn text(&self) -> String {
        match self.message.as_ref().and_then(|m| m.content.as_ref()) {
            Some(Content::Text(text)) => text.clone(),
            Some(Content::Blocks(blocks)) => blocks
                .iter()
                .filter(|b| b.kind == "text")
                .filter_map(|b| b.text.as_deref())
                .collect::<Vec<_>>()
                .join(" "),
            None => String::new(),
        }
    }
}

/// The turn that `message` ends. When the harness already wrote `message`
/// as the newest end-of-turn row, the boundary is the end-of-turn row of the
/// reply before it. One reply can land as several rows, its thinking and then
/// its text, each stamped `end_turn` under one message id. None for a
/// transcript with no claude assistant row, such as a codex rollout, whose
/// commands this parser cannot see.
fn parse_turn(raw: &str, message: &str) -> Option<Turn> {
    let rows: Vec<Row> = raw
        .lines()
        .filter_map(|line| serde_json::from_str::<Row>(line).ok())
        .filter(|row| !row.is_sidechain)
        .collect();
    if !rows.iter().any(Row::is_assistant) {
        return None;
    }
    let mut ends = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.is_end_turn_reply())
        .map(|(i, _)| i)
        .rev();
    let last = ends.next();
    let written = last.is_some_and(|i| {
        rows.get(i)
            .is_some_and(|row| row.text().trim() == message.trim())
            && !rows.iter().skip(i + 1).any(Row::is_assistant)
    });
    let reply_id = |i: usize| {
        rows.get(i)
            .and_then(|row| row.message.as_ref()?.id.as_deref())
    };
    let boundary = match last {
        Some(i) if written => {
            ends.find(|&end| reply_id(end).is_none() || reply_id(end) != reply_id(i))
        }
        _ => last,
    };
    let current: Vec<&Row> = rows.iter().skip(boundary.map_or(0, |i| i + 1)).collect();
    let commands = current
        .iter()
        .filter(|row| row.is_assistant())
        .flat_map(|row| row.blocks())
        .filter(|b| b.kind == "tool_use" && b.name.as_deref() == Some("Bash"))
        .filter_map(|b| {
            b.input
                .as_ref()
                .and_then(|i| i.command.as_ref()?.as_str().map(str::to_string))
        })
        .collect();
    let mut prior_replies: Vec<String> = rows
        .iter()
        .take(boundary.map_or(0, |i| i + 1))
        .filter(|row| row.is_end_turn_reply())
        .map(Row::text)
        .filter(|text| !text.trim().is_empty())
        .collect();
    let excess = prior_replies.len().saturating_sub(PRIOR_WINDOW);
    prior_replies.drain(..excess);
    Some(Turn {
        started_at: current.iter().find_map(|row| row.timestamp.clone()),
        commands,
        prior_replies,
    })
}

fn unread_ask(message: &str, turn: &Turn, facts: &dyn Facts) -> Option<String> {
    if turn
        .commands
        .iter()
        .any(|command| LIVE_READS.iter().any(|read| command.contains(read)))
    {
        return None;
    }
    let ask = ask_on_work(message, facts, |_| true)?;
    Some(format!(
        "This report says work waits on the user (\"{ask}\"), and this turn read no live state \
behind it. Re-read that state now (gh run view, gh pr view, fno do pr status, fno inbox \
outstanding). If it has not changed since you last said it, drop the line: an ask is said once \
and re-raised only when its state changes. If it changed, say what changed."
    ))
}

/// Some block reason when `message` states a waiting-on-you ask that at least
/// [`REPEAT_PRIOR`] earlier replies already stated, and this turn filed
/// nothing. The board holds one copy of a decision with what each option
/// does; the reply footer is read from it, never typed again.
fn repeated_ask(message: &str, turn: &Turn, facts: &dyn Facts) -> Option<String> {
    if turn
        .commands
        .iter()
        .any(|command| command.contains(FILING_DOOR))
    {
        return None;
    }
    let prior: Vec<Vec<String>> = turn
        .prior_replies
        .iter()
        .map(|reply| waiting_asks_in(reply))
        .collect();
    let ask = ask_on_work(message, facts, |ask| {
        prior
            .iter()
            .filter(|asks| asks.iter().any(|seen| same_ask(ask, seen)))
            .count()
            >= REPEAT_PRIOR
    })?;
    Some(format!(
        "This report repeats an ask that {REPEAT_PRIOR} earlier replies already carried \
(\"{ask}\"). A decision lives on the question board once. File it now with what each option \
does: {FILING_DOOR} --question-file q.md --node <node>. Then drop the line from this reply: \
`fno inbox outstanding` renders the open asks, so paste its output and never retype it. If the \
decision is reversible and you hold a recommendation, decide it and tell the user it is reversible."
    ))
}

/// The `operator_request` nodes these sessions filed since the earlier of
/// `since` and now shifted by `lookback`, that still sit undispatched and
/// unparked. An unreadable graph reads as none: the gate never holds a stop
/// on its own read failure.
fn undispatched_operator_nodes(
    graph: &Path,
    session_ids: &[&str],
    since: &str,
    lookback: &str,
) -> Vec<(String, String)> {
    let Ok(connection) = crate::store_conn::open_read(graph) else {
        return Vec::new();
    };
    let statuses = UNDISPATCHED
        .iter()
        .map(|status| format!("'{status}'"))
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT n.id, n.title FROM node_provenance p JOIN nodes n ON n.id = p.node_id \
         WHERE p.source_session_id = ?1 \
           AND (p.source_kind = 'operator_request' OR p.request_origin = 'operator_request') \
           AND julianday(n.created_at) >= min(julianday(?2), julianday('now', ?3)) \
           AND n.archived_at IS NULL \
           AND n.status IN ({statuses}) \
           AND NOT EXISTS (SELECT 1 FROM claims c WHERE c.key = 'node:' || n.id) \
           AND NOT EXISTS (SELECT 1 FROM relations r \
                           WHERE r.type = 'blocks' AND r.related_node_id = n.id) \
         ORDER BY n.created_at"
    );
    let Ok(mut statement) = connection.prepare(&sql) else {
        return Vec::new();
    };
    let mut nodes: Vec<(String, String)> = Vec::new();
    for session in session_ids.iter().filter(|id| !id.is_empty()) {
        let Ok(rows) = statement.query_map([*session, since, lookback], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) else {
            continue;
        };
        for row in rows.flatten() {
            if !nodes.iter().any(|(id, _)| *id == row.0) {
                nodes.push(row);
            }
        }
    }
    nodes
}

/// A level 0 or 1 lead's org is its direct reports (project or epic leads), so
/// it never dispatches a node itself: it routes the node to the lead that owns
/// its epic, or seats one. Any other lead, or an unresolved level, dispatches.
fn undispatched_reason(nodes: &[(String, String)], level: Option<i64>) -> String {
    let list = nodes
        .iter()
        .map(|(id, title)| format!("{id} ({title})"))
        .collect::<Vec<_>>()
        .join(", ");
    let first = nodes.first().map_or("<id>", |(id, _)| id.as_str());
    if level.is_some_and(|l| l <= 1) {
        return format!(
            "This lead filed {list} from a user request (`operator_request`) and left it a bare idea. \
Your org is lead reports, so route it to the lead that owns its epic: fno mail send \
<epic-lead> \"{first} is yours to dispatch\". If the epic has no live lead, seat one: \
fno agent spawn --as thread --promote <epic> \"/fno:lead\". Or park it: fno backlog defer {first} \
-K later -R \"<why it waits>\", or name its blocker: fno backlog update {first} blocked_by+=<id>."
        );
    }
    format!(
        "This lead filed {list} from a user request (`operator_request`) and left it a bare idea. \
A node filed from a user request leaves the turn dispatched or parked with a named reason. \
Dispatch it: fno agent spawn \"/fno:target {first}\". A high, size L or premise-question node owes a plan first, so run /fno:blueprint subagent {first} instead. Or park it: fno backlog defer {first} \
-K later -R \"<why it waits>\", or name its blocker: fno backlog update {first} blocked_by+=<id>."
    )
}

#[cfg(test)]
#[path = "lead_turn_tests.rs"]
mod tests;
