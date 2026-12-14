//! The merge-refusal carrier: ONE vocabulary table and the Rust engine over
//! it (standing law d-450caaeb: Rust is the product, Python is the
//! compatibility shell). The `/target`-family spellings and the carrier
//! tokens live in `merge_posture.toml` (canonical, `include_str!`ed here;
//! `build.rs` distributes the byte copy Python reads), and the posture
//! semantics live beside each language's reader, unit-tested in both.
//!
//! Semantics, unchanged since their review rounds: a family message with the
//! flag arms the carrier; a family message with a bare token OUTSIDE flag
//! position neither arms nor clears (ambiguous, round 11); a family message
//! with no token clears an inherited carrier loudly (the message is
//! authoritative, round 8); a non-family message clears NOTHING (an operator's
//! exported carrier is a documented control input, and a leak errs toward
//! refusing merges, the safe side). The word-padded flag match keeps
//! `--no-merge-guard` (a different flag) from counting (round 8).

use std::sync::OnceLock;

const TABLE: &str = include_str!("../merge_posture.toml");

struct Carrier {
    spellings: Vec<String>,
    flag: String,
    legacy_token: String,
}

fn table() -> &'static Carrier {
    static CELL: OnceLock<Carrier> = OnceLock::new();
    CELL.get_or_init(|| {
        let raw: toml::Value = toml::from_str(TABLE).expect("merge_posture.toml must parse");
        let family = &raw["target_family"];
        let carrier = &raw["carrier"];
        Carrier {
            spellings: family["spellings"]
                .as_array()
                .expect("target_family.spellings must be a list")
                .iter()
                .map(|v| {
                    v.as_str()
                        .expect("spellings entries must be strings")
                        .to_string()
                })
                .collect(),
            flag: carrier["flag"].as_str().expect("carrier.flag").to_string(),
            legacy_token: carrier["legacy_token"]
                .as_str()
                .expect("carrier.legacy_token")
                .to_string(),
        }
    })
}

fn is_family_spelling(token: &str) -> bool {
    table().spellings.iter().any(|s| s == token)
}

/// True when the message's first whitespace token is a /target-family command
/// spelling. An empty or all-whitespace message has no first token.
pub fn is_target_family(message: &str) -> bool {
    match message.split_whitespace().next() {
        Some(first) => is_family_spelling(first),
        None => false,
    }
}

/// True when a /target-family message carries the carrier flag. The family
/// gate is load-bearing: a `/think` or `/review` prompt that MENTIONS the
/// flag arms no carrier, and neither does prose.
pub fn message_carries_no_merge(message: &str) -> bool {
    is_target_family(message) && flag_in_control_position(control_segment(message))
}

/// Modifier words that may precede the flag without being prose: the size
/// letters and the mode words a /target command leads with.
const MODIFIER_WORDS: &[&str] = &[
    "S", "M", "L", "bg", "batched", "resume", "cancel", "override", "combo",
];

/// A token that is plain prose: alphabetic only and not a modifier word.
/// Node ids, slugs, paths and `--flags` all carry a digit or punctuation.
fn is_prose_word(token: &str) -> bool {
    token.chars().all(|c| c.is_ascii_alphabetic()) && !MODIFIER_WORDS.contains(&token)
}

/// The flag counts only in the leading run of control tokens (before the
/// first prose word) or as the trailing token, the two positions the injectors
/// produce. A flag after a prose word is a mention inside free text.
fn flag_in_control_position(segment: &str) -> bool {
    let flag = table().flag.as_str();
    let mut tokens = segment.split_whitespace();
    tokens.next();
    let rest: Vec<&str> = tokens.collect();
    if rest.last() == Some(&flag) {
        return true;
    }
    rest.iter()
        .take_while(|t| !is_prose_word(t))
        .any(|t| *t == flag)
}

/// True when a /target-family message carries the bare legacy token.
/// Word-padded, so the flag form never matches here.
fn message_carries_bare_token(message: &str) -> bool {
    is_target_family(message)
        && padded(control_segment(message)).contains(&format!(" {} ", table().legacy_token))
}

/// The part of a message that can carry control tokens: everything before the
/// first standalone `--`. Text after it is free prose (a lead ruling, a
/// brief), and a flag spelled inside prose is a mention, never a refusal.
fn control_segment(message: &str) -> &str {
    let mut offset = 0;
    for tok in message.split_inclusive(char::is_whitespace) {
        if tok.trim_end() == "--" {
            return &message[..offset];
        }
        offset += tok.len();
    }
    message
}

fn padded(message: &str) -> String {
    format!(" {} ", message)
}

/// Rewrite the legacy bare token to the flag in a /target-family command.
/// Scoped to the two positions the legacy injectors actually produced
/// (round 12): directly after the command, or trailing. A MID-STRING token is
/// left alone on purpose: a /target argument is free text, and rewriting the
/// word anywhere would mutate prompt text the operator typed.
pub fn normalize_legacy_no_merge(command: &str) -> String {
    let legacy = table().legacy_token.as_str();
    let flag = table().flag.as_str();
    let mut parts: Vec<&str> = command.split_whitespace().collect();
    if parts.is_empty() || !is_family_spelling(parts[0]) {
        return command.to_string();
    }
    // Words after a standalone `--` are prose: a trailing token there is not
    // in the trailing position the legacy injectors produced.
    let prose_start = parts.iter().position(|p| *p == "--");
    if parts.len() >= 2 && parts[1] == legacy {
        parts[1] = flag;
    } else if prose_start.is_none() && parts.len() >= 3 && parts.last() == Some(&legacy) {
        let last = parts.len() - 1;
        parts[last] = flag;
    } else {
        return command.to_string();
    }
    parts.join(" ")
}

/// Insert the carrier flag into a /target-family command, right after the
/// command token. Skipped when a standalone flag is already present. Non-family
/// commands pass through untouched.
pub fn inject_no_merge(command: &str) -> String {
    let flag = table().flag.as_str();
    if !is_target_family(command) || message_carries_no_merge(command) {
        return command.to_string();
    }
    let mut parts: Vec<&str> = command.split_whitespace().collect();
    parts.insert(1, flag);
    parts.join(" ")
}

/// The env posture a message dictates for the carrier env key. `Hold` covers
/// both the ambiguous bare-token case and non-family prose (which clears
/// nothing).
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum EnvAction {
    Arm,
    Hold,
    Clear,
}

/// Decide the env posture for `message`, given the inherited carrier value.
/// The loud-clear note is `Some` only when a non-empty inherited carrier is
/// actually cleared, so the operator hears about a real state change, not a
/// no-op.
pub fn posture_action(message: &str, prior: Option<&str>) -> (EnvAction, Option<String>) {
    if message_carries_no_merge(message) {
        return (EnvAction::Arm, None);
    }
    if message_carries_bare_token(message) || !is_target_family(message) {
        return (EnvAction::Hold, None);
    }
    let note = prior.filter(|p| !p.is_empty()).map(|_| {
        "fno agent spawn: inherited TARGET_NO_MERGE cleared; the \
             /target-family message carries no --no-merge flag and the \
             message is authoritative"
            .to_string()
    });
    (EnvAction::Clear, note)
}

/// Apply the posture to THIS process's environment so every child spawned
/// below inherits the carrier (the Rust spawn lane's one application point,
/// `client::maybe_run_spawn`). It is idempotent, so a spawn that runs it
/// twice converges instead of flip-flopping. Returns whether a loud-clear
/// note was emitted (the caller prints it on its own stderr).
pub fn apply_env_from_message(message: &str) -> bool {
    let prior = std::env::var("TARGET_NO_MERGE").ok();
    let (action, note) = posture_action(message, prior.as_deref());
    match action {
        EnvAction::Arm => std::env::set_var("TARGET_NO_MERGE", "1"),
        EnvAction::Clear => std::env::remove_var("TARGET_NO_MERGE"),
        EnvAction::Hold => {}
    }
    if let Some(text) = note {
        eprintln!("{text}");
        return true;
    }
    false
}

#[cfg(test)]
#[path = "merge_posture_tests.rs"]
mod tests;
