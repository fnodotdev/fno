//! `fno inbox outstanding <PR|node|worker|D number>...`: the open question a
//! piece of work waits on, and the match the stop hook's lead gate shares.

use crate::outstanding::Question;
use crate::state::RegistryEntry;
use serde_json::json;
use std::path::Path;

/// One thing a person can say waits on the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Subject {
    Question(String),
    Pr(u64),
    Node(String),
    Worker {
        name: String,
        session: Option<String>,
    },
}

impl std::fmt::Display for Subject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Subject::Question(id) | Subject::Node(id) => f.write_str(id),
            Subject::Pr(pr) => write!(f, "PR {pr}"),
            Subject::Worker { name, .. } => f.write_str(name),
        }
    }
}

impl Subject {
    /// Whether `q` is the question this subject waits on.
    pub(crate) fn covers(&self, q: &Question) -> bool {
        match self {
            Subject::Question(id) => crate::numbers::canonical(&q.id).eq_ignore_ascii_case(id),
            Subject::Pr(pr) => q.prs.contains(pr),
            Subject::Node(id) => q.node.as_ref() == Some(id) || q.blocks.contains(id),
            Subject::Worker { name, session } => {
                let is = |held: &Option<String>| {
                    held.as_deref()
                        .is_some_and(|held| held.eq_ignore_ascii_case(name))
                };
                is(&q.asker_name)
                    || is(&q.asker)
                    || is(&q.session_id)
                    || (session.is_some() && *session == q.session_id)
                    || names_worker(&q.question, name)
                    || q.subject.as_deref().is_some_and(|s| names_worker(s, name))
            }
        }
    }

    /// Read one typed word: a D number, a PR number, a node, else a worker.
    fn parse(text: &str, graph: &Path, workers: &[RegistryEntry]) -> Self {
        let text = text.trim();
        if crate::numbers::reads_as_number(text) {
            let id = crate::numbers::resolve('q', text);
            return Subject::Question(id.unwrap_or_else(|| text.to_ascii_uppercase()));
        }
        if crate::numbers::is_question_hash(text) {
            return Subject::Question(text.to_string());
        }
        let digits = text
            .trim_start_matches(['P', 'p', 'R', 'r'])
            .trim_start_matches(['#', ':', '-', '/', ' ']);
        if let Ok(pr) = digits.parse::<u64>() {
            return Subject::Pr(pr);
        }
        if let Ok(node) = crate::backlog::node_ref::resolve_node_token(graph, text) {
            return Subject::Node(node.id);
        }
        let row = workers.iter().find(|row| {
            row.name.eq_ignore_ascii_case(text) || row.aliases.iter().any(|a| a == text)
        });
        Subject::Worker {
            name: row.map_or(text, |row| row.name.as_str()).to_string(),
            session: row.and_then(|row| row.harness_session_id.clone()),
        }
    }
}

/// Whether `text` holds a worker's name as one whole word. A name can hold a
/// hyphen, so `t-fix` is not in `t-fix-two`.
pub(crate) fn names_worker(text: &str, name: &str) -> bool {
    text.split(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_')))
        .any(|word| word.eq_ignore_ascii_case(name))
}

/// The open questions of the board, each with its PRs, and the line that says
/// other machines' questions can be missing.
pub(crate) struct Board {
    pub(crate) questions: Vec<Question>,
    pub(crate) lag: Option<String>,
}

#[derive(Debug)]
pub(crate) struct BoardUnread(pub(crate) String);

impl Board {
    pub(crate) fn read(cwd: &Path) -> Result<Self, BoardUnread> {
        let index = crate::provider_cap::questions_path(&crate::paths::AgentsHome::from_env());
        let mut questions = crate::outstanding::read_open_questions(&index).map_err(BoardUnread)?;
        stamp_prs(cwd, &mut questions);
        Ok(Self {
            questions,
            lag: crate::question_bus::lag_line(&index),
        })
    }
}

/// Add each question's node PRs to the PRs its own text names. An unreadable
/// graph adds none.
pub(crate) fn stamp_prs(cwd: &Path, questions: &mut [Question]) {
    let mut nodes: Vec<String> = questions.iter().filter_map(|q| q.node.clone()).collect();
    if nodes.is_empty() {
        return;
    }
    nodes.sort();
    nodes.dedup();
    let facts = crate::question_sweep::statuses_among(cwd, &nodes);
    for q in questions {
        let held = q.node.as_ref().and_then(|node| facts.prs.get(node));
        crate::needs::join_prs(&mut q.prs, held);
    }
}

/// `PR 1990`, or `PR 1990, 1994`; empty when none is known.
pub(crate) fn pr_words(prs: &[u64]) -> Option<String> {
    let list: Vec<String> = prs.iter().map(u64::to_string).collect();
    (!list.is_empty()).then(|| format!("PR {}", list.join(", ")))
}

/// Where the question was asked: the other machine's name, or this one's.
pub(crate) fn asked_on(q: &Question) -> String {
    q.host
        .clone()
        .unwrap_or_else(|| fno_mail::address::normalize_host(&crate::claims::hostname()))
}

fn card(q: &Question) -> String {
    let shown = crate::numbers::display(&q.id);
    let asker = q.asker_name.as_ref().or(q.asker.as_ref());
    let by = asker.map(|a| format!(" by {a}")).unwrap_or_default();
    let mut facts: Vec<String> = pr_words(&q.prs).into_iter().collect();
    facts.extend(q.node.as_ref().map(|node| format!("node {node}")));
    facts.push(format!("asked{by} on {}", asked_on(q)));
    facts.extend(q.ts.get(..10).map(str::to_string));
    facts.extend(q.quiet.clone());
    let clear = format!("fno inbox outstanding clear {shown} --answer");
    let chat = q.session_id.as_deref().map(|session| {
        let worker = asker.map_or("the worker", String::as_str);
        format!("{worker} on {}: claude --resume {session}", asked_on(q))
    });
    let step = match chat {
        // The row does not say which call was refused, so each line names its
        // case: a new pass in the chat lifts a refused record only.
        _ if review_refused(q) => {
            let pass = chat.map(|chat| {
                format!("\n  Only for a refused record, a new review in the chat works too: {chat}")
            });
            format!(
                "Answer, for a refused record, review or merge: {clear} Allow{}",
                pass.unwrap_or_default()
            )
        }
        Some(chat) if refused_in_chat(q) => format!("Allow it in the chat of {chat}"),
        _ => format!("Answer: {clear} \"...\""),
    };
    format!(
        "{shown}  {}\n  {}\n  {step}",
        crate::outstanding::one_line(&q.question, 1000).0,
        facts.join("; "),
    )
}

/// Whether the question asks to lift a refused review record, review or merge.
fn review_refused(q: &Question) -> bool {
    let subject = q.subject.as_deref();
    subject.is_some_and(|subject| subject.starts_with("review-refused"))
}

/// Whether the question waits on another permission that auto mode refused. An
/// answer on the board does not reach that prompt; the worker's chat does.
fn refused_in_chat(q: &Question) -> bool {
    let subject = q.subject.as_deref().unwrap_or_default();
    let text = format!("{} {subject}", q.question).to_lowercase();
    ["auto mode", "auto-mode"].iter().any(|w| text.contains(w))
        && ["refus", "block", "denied", "waits on", "waiting on"]
            .iter()
            .any(|w| text.contains(w))
}

/// The human answer to a lookup, and whether anything matched.
fn answer(subjects: &[Subject], board: &Board) -> (String, bool) {
    let mut out: Vec<String> = matches(subjects, board).into_iter().map(card).collect();
    let found = !out.is_empty();
    if !found {
        let names: Vec<String> = subjects.iter().map(Subject::to_string).collect();
        out.push(format!("No open question for {}.", names.join(", ")));
    }
    out.extend(board.lag.clone());
    (out.join("\n"), found)
}

fn matches<'a>(subjects: &[Subject], board: &'a Board) -> Vec<&'a Question> {
    let named = |q: &&Question| subjects.iter().any(|s| s.covers(q));
    board.questions.iter().filter(named).collect()
}

/// Exit 0 with a match, 1 with none or an unreadable board, 2 when the words
/// name nothing.
pub(crate) fn run(words: &[String], as_json: bool, cwd: &Path) -> i32 {
    // `PR 1990` typed as two words.
    let named = |word: &&String| !word.trim().eq_ignore_ascii_case("pr");
    let words: Vec<&String> = words.iter().filter(named).collect();
    if words.is_empty() {
        eprintln!("{}", crate::outstanding::USAGE);
        return 2;
    }
    let board = match Board::read(cwd) {
        Ok(board) => board,
        Err(BoardUnread(e)) => {
            eprintln!("outstanding: failed to read: {e}");
            return 1;
        }
    };
    let home = crate::paths::AgentsHome::from_env();
    let workers = crate::state::load_registry(&home.registry_json())
        .map(|registry| registry.entries)
        .unwrap_or_default();
    let graph = crate::graph_get::default_graph_path();
    let subjects: Vec<Subject> = words
        .iter()
        .map(|word| Subject::parse(word, &graph, &workers))
        .collect();
    if as_json {
        let rows = matches(&subjects, &board);
        println!("{}", json!({"questions": rows, "board_lag": board.lag}));
        return i32::from(rows.is_empty());
    }
    let (text, found) = answer(&subjects, &board);
    println!("{text}");
    i32::from(!found)
}

#[cfg(test)]
#[path = "question_lookup_tests.rs"]
mod tests;
