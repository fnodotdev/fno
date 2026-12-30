//! Whether a question row asks for the merge of one PR. The ask door, the
//! question sweep and the question ladder all read this one function, so they
//! cannot disagree. A doubtful row is no merge question: closing or rerouting
//! a question the user still owes is the worse mistake.

use serde::Deserialize;
use serde_json::Value;

/// Words that say a permission check stopped the asker. Only the person can
/// lift that, so the row is never a merge question.
const REFUSAL_MARKS: [&str; 4] = [
    "auto mode",
    "auto-mode",
    "permission check",
    "permission refus",
];

/// The fields of a stored question row this reads. A row that does not parse is
/// no merge question.
#[derive(Deserialize)]
struct AskRow {
    question: Option<String>,
    subject: Option<String>,
    class: Option<String>,
    why_user: Option<String>,
    why: Option<String>,
    options: Option<Vec<Offered>>,
    context: Option<Context>,
    trace: Option<Asker>,
}

/// An option as a stored row holds it, or as the flag form gives it.
#[derive(Deserialize)]
#[serde(untagged)]
enum Offered {
    Stored { text: String },
    Flag(String),
}

#[derive(Deserialize)]
struct Context {
    blocked_because: Option<String>,
}

#[derive(Deserialize)]
struct Asker {
    actor_kind: Option<String>,
}

fn trimmed(field: &Option<String>) -> &str {
    field.as_deref().unwrap_or("").trim()
}

/// The stamp the door or the sweep puts on a row it sends to a lead. The
/// ladder reads the stamp and never the text, so a row another path placed
/// keeps the ordinary rules.
pub(crate) const STAMP: &str = "team_merge";

pub(crate) fn stamped(data: &Value) -> bool {
    data.pointer("/team_merge").and_then(Value::as_bool) == Some(true)
}

/// The PR a question asks to merge, approve or read before the merge, or
/// `None` when it asks anything else.
pub(crate) fn merge_ask(data: &Value) -> Option<u64> {
    if crate::needs::live_request(data) || crate::question_ladder::machine_blocker(data) {
        return None;
    }
    let row = AskRow::deserialize(data).ok()?;
    let subject = trimmed(&row.subject);
    // A review refusal and a head-scoped merge grant each lift on the
    // user's answer alone.
    if crate::review_refusal::is_subject(subject)
        || subject.starts_with(crate::merge_grant::MERGE_GRANT_SUBJECT)
    {
        return None;
    }
    let title = trimmed(&row.question)
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default();
    // A look question: the user judges paint, so no merge closes it for them.
    let looks = [trimmed(&row.class), trimmed(&row.why_user)]
        .into_iter()
        .any(|w| crate::question_ladder::class_word(w) == Some("taste"));
    if looks
        || crate::question_intake::asks_visual_approval(
            (!subject.is_empty()).then_some(subject),
            title,
        )
    {
        return None;
    }
    let blocked = row
        .context
        .as_ref()
        .map_or("", |c| trimmed(&c.blocked_because));
    let stated = [title, trimmed(&row.why), trimmed(&row.why_user), blocked]
        .join(" ")
        .to_ascii_lowercase();
    if REFUSAL_MARKS.iter().any(|mark| stated.contains(mark)) {
        return None;
    }
    let mut prs = crate::needs::named_prs(subject, true);
    for pr in crate::needs::named_prs(title, true) {
        if !prs.contains(&pr) {
            prs.push(pr);
        }
    }
    let [pr] = prs.as_slice() else {
        return None;
    };
    asks_to_merge(title, row.options.as_deref().unwrap_or_default()).then_some(*pr)
}

/// The title holds one question, and that question is the merge itself.
fn asks_to_merge(title: &str, options: &[Offered]) -> bool {
    if title.matches('?').count() != 1 {
        return false;
    }
    let before = title.split('?').next().unwrap_or_default();
    let sentence = before.rsplit(". ").next().unwrap_or_default();
    let words: Vec<String> = sentence
        .to_ascii_lowercase()
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_ascii_alphanumeric())
                .to_string()
        })
        .filter(|w| !w.is_empty())
        .collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["merge", "pr", n, tail @ ..] => number(n) && head_tail(tail),
        ["approve", rest @ ..] => approves(rest),
        ["can", "pr", n, "merge", tail @ ..] => {
            let tail = match tail {
                ["to", "main", more @ ..] => more,
                other => other,
            };
            number(n) && head_tail(tail)
        }
        [.., "read", "before", "merge"] => true,
        [.., "and", "merge"] | [.., "so", "i", "can", "merge"] | [.., "can", "i", "merge"] => {
            !words.contains(&"or") && offers_merge(options)
        }
        _ => false,
    }
}

/// `approve [the] [merge of] pr N [at [head] sha] [for merge]`, with the merge
/// or a head named: a bare `approve PR N` can be about anything.
fn approves(rest: &[&str]) -> bool {
    let rest = match rest {
        ["the", more @ ..] => more,
        other => other,
    };
    let (rest, of_merge) = match rest {
        ["merge", "of", more @ ..] => (more, true),
        other => (other, false),
    };
    let ["pr", n, tail @ ..] = rest else {
        return false;
    };
    let (tail, for_merge) = match tail {
        [more @ .., "for", "merge"] => (more, true),
        other => (other, false),
    };
    number(n) && head_tail(tail) && (of_merge || for_merge || !tail.is_empty())
}

fn number(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit())
}

/// Nothing, or `at [head] <sha>`.
fn head_tail(tail: &[&str]) -> bool {
    let sha = |w: &str| (7..=40).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_hexdigit());
    match tail {
        [] => true,
        ["at", head] | ["at", "head", head] => sha(head),
        _ => false,
    }
}

/// An option of the row is the merge.
fn offers_merge(options: &[Offered]) -> bool {
    options.iter().any(|option| match option {
        Offered::Stored { text } | Offered::Flag(text) => {
            text.to_ascii_lowercase().contains("merge")
        }
    })
}

/// The merge a row asks for already happened, or the PR closed, in the repo
/// the row was asked from. Either the REST read through the asker's cwd says
/// so, or one of the row's nodes records that PR merged in that same repo.
pub(crate) fn settled(
    pr: u64,
    data: &Value,
    nodes: &[String],
    facts: &crate::question_sweep::RungFacts,
) -> bool {
    let cwd = crate::needs::row_cwd(data);
    if facts.pr_open.get(&(cwd.to_string(), pr)) == Some(&false) {
        return true;
    }
    let Some(repo) = facts.repos.get(cwd) else {
        return false;
    };
    nodes.iter().any(|node| {
        facts
            .merged_repos
            .get(node)
            .is_some_and(|merged| merged.iter().any(|(p, r)| *p == pr && r == repo))
    })
}

/// The repo of each cwd a merge question was asked from. A removed worktree
/// reads from its nearest directory that still exists.
pub(crate) fn repos_of(raw: &str) -> std::collections::BTreeMap<String, String> {
    let (asked, closed) = crate::needs::open_question_rows(raw);
    let mut out = std::collections::BTreeMap::new();
    for (qid, data) in &asked {
        let cwd = crate::needs::row_cwd(data);
        if cwd.is_empty() || closed.contains(qid) || merge_ask(data).is_none() {
            continue;
        }
        if out.contains_key(cwd) {
            continue;
        }
        let dir = std::path::Path::new(cwd)
            .ancestors()
            .find(|dir| dir.is_dir());
        if let Some(repo) = dir.and_then(crate::finalize::repo_identity_from_git_remote) {
            out.insert(cwd.to_string(), repo);
        }
    }
    out
}

/// The hop action that records the sweep's move off the user's board, so it
/// happens once.
pub(crate) const MERGE_HOP: &str = "merge-ask";

/// The open merge questions that sit on the user's board: no rung or the user
/// rung, not moved before, and not a lead's own ask for a user-only reason.
pub(crate) fn on_the_users_board(raw: &str, settled: &[(String, String)]) -> Vec<(String, Value)> {
    let (asked, closed) = crate::needs::open_question_rows(raw);
    let rules = crate::question_ladder::Rules::default();
    let here = crate::claims::machine_id();
    let mut out: Vec<(String, Value)> = asked
        .into_iter()
        .filter(|(qid, data)| {
            let lead_asked = AskRow::deserialize(data).is_ok_and(|row| {
                row.trace.and_then(|t| t.actor_kind).as_deref() == Some("lead")
                    && crate::question_ladder::class_word(trimmed(&row.why_user))
                        .is_some_and(|c| c != "irreversible" && rules.user_only(c))
            });
            let moved = data["via"]
                .as_array()
                .is_some_and(|via| via.iter().any(|hop| hop["action"] == MERGE_HOP));
            // Each machine moves its own rows, as the ladder's climb does.
            let elsewhere = data["origin_machine"].as_str().is_some_and(|m| m != here);
            !closed.contains(qid)
                && !elsewhere
                && !settled.iter().any(|(id, _)| id == qid)
                && !moved
                && !lead_asked
                && crate::question_ladder::rung_is_user(
                    Some(&data["rung"]).filter(|r| !r.is_null()),
                )
                && merge_ask(data).is_some()
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[cfg(test)]
#[path = "merge_ask_tests.rs"]
mod tests;
