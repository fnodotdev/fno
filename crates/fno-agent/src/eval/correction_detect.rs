//! The correction detector's shared vocabulary, moved out of
//! `intel_corpus.rs` so the daemon's correction arm and the corpus builder
//! read one rule: the typed-reaction regex, the filtered correction rule,
//! and the scrub. The corpus keeps its own labels by calling the unfiltered
//! [`reaction_rule`]; the event detector applies the precision filters on
//! top ([`detect_user`]). Rule versions: rates compare only within one
//! version, so a filter change bumps [`RULE_VERSION`].

use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

/// The filtered-rule version stamped on every `agent_corrected` row.
pub(crate) const RULE_VERSION: &str = "v1";

/// The precision read of this rule version: a source under the floor stays
/// recorded, and a reader that needs trusted rows skips it.
pub(crate) fn confidence(corrected_by: &str) -> &'static str {
    match corrected_by {
        "agent" => "below_floor",
        _ => "above_floor",
    }
}

fn rx(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("static regex"))
}

pub(crate) fn email_rx() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    rx(
        &RX,
        r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}",
    )
}

pub(crate) fn sensitive_rx() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    rx(
        &RX,
        r#"(?i)(?:^|[\s/'"=:(])\.env(?:\.[\w-]+)?\b|credentials|\.pem\b|keychain|security\s+find-(?:generic|internet)-password|\.netrc\b|\bid_(?:rsa|ed25519)\b"#,
    )
}

/// The unfiltered rule label of a typed reply, `None` when no rule is sure.
/// This is the corpus's rule, verbatim from `intel_corpus.rs`; row counts
/// must not shift.
pub(crate) fn reaction_rule(text: &str) -> Option<&'static str> {
    static APPROVE: OnceLock<Regex> = OnceLock::new();
    static REJECT: OnceLock<Regex> = OnceLock::new();
    static CORRECT: OnceLock<Regex> = OnceLock::new();
    let t = text.trim().to_lowercase();
    if t.is_empty() || t.ends_with('?') {
        return None;
    }
    if rx(
        &REJECT,
        r"^(?:no|nope|nah|stop|don't|do not|cancel|abort|never ?mind)[\s.!]*$",
    )
    .is_match(&t)
    {
        return Some("reject");
    }
    if rx(
        &CORRECT,
        r"^(?:no|nope|actually|wait|instead|rather|not quite|that's not|thats not|that is not|wrong|incorrect)\b[\s,.:!-]+\S",
    )
    .is_match(&t)
    {
        return Some("correct");
    }
    if t.chars().count() <= 60
        && !t.contains(" but ")
        && !t.contains("instead")
        && rx(
            &APPROVE,
            r"^(?:y|yes|yep|yeah|yup|ok|okay|k|sure|go|go ahead|go for it|do it|ship it|lgtm|sounds good|looks good|perfect|great|nice|proceed|continue|keep going|approved?|merge it|please do|👍)\b",
        )
        .is_match(&t)
    {
        return Some("approve");
    }
    None
}

/// One detected user correction, with the filter facts the row carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UserCorrection {
    /// `correct` or `reject`, the corpus rule's own names.
    pub kind: &'static str,
    /// The corrected assistant turn ended in a question.
    pub after_question: bool,
}

/// True when the turn's FIRST sentence carries a `?`: a question is a
/// question, not a correction, however it starts. The unfiltered rule only
/// checks the last character; this filter reads the whole first sentence.
fn first_sentence_asks(text: &str) -> bool {
    text.trim_start()
        .split(['.', '!', '\n'])
        .next()
        .is_some_and(|s| s.contains('?'))
}

/// The filtered user-correction rule the event detector runs:
///
/// - a `?` in the first sentence is a question, never a correction;
/// - a bare `no` right after an assistant question is an answer (`no, X`
///   still counts, carrying `after_question: true`);
/// - interrupt is the caller's own kind: it never passes through here.
pub(crate) fn detect_user(
    text: &str,
    assistant_ended_with_question: bool,
) -> Option<UserCorrection> {
    let t = text.trim();
    if t.is_empty() || first_sentence_asks(t) {
        return None;
    }
    let bare_no = t.to_lowercase();
    let bare_no = bare_no.trim();
    if assistant_ended_with_question && bare_no == "no" {
        return None;
    }
    match reaction_rule(t) {
        Some("reject") => Some(UserCorrection {
            kind: "reject",
            after_question: assistant_ended_with_question,
        }),
        Some("correct") => Some(UserCorrection {
            kind: "correct",
            after_question: assistant_ended_with_question,
        }),
        _ => None,
    }
}

/// The first-sentence directive read: an order or request the user typed at
/// a session ("stop reporting perceived GitHub rate limits", "publish
/// 0.4.8rc1"). The complement to [`detect_user`], which catches the
/// "no, ..." rejection shapes: a directive opens with an imperative and
/// carries no rejection word, so the corpus rule misses it - and that miss
/// is the 2026-11-08 correction that stayed in one session and recurred.
/// The list holds change-shaping and new-work imperatives only; the approve
/// vocabulary ("ship it", "merge it", "go ahead") stays out, because the
/// corpus rule already reads those as verdicts on filed work. Questions
/// stay out ([`first_sentence_asks`]), and the read never crosses the
/// first sentence, so a long paste or a quote of someone else's words is
/// never the trigger.
pub(crate) fn detect_directive(text: &str) -> bool {
    static RX: OnceLock<Regex> = OnceLock::new();
    let t = text.trim_start();
    if t.is_empty() || first_sentence_asks(t) {
        return false;
    }
    let first = t.split(['.', '!', '\n', ';']).next().unwrap_or("");
    if first.chars().count() > 200 {
        return false;
    }
    // A quote, list, heading, fence or table opener is a paste, not an order.
    if first.starts_with(['>', '#', '-', '*', '|', '`', '[']) {
        return false;
    }
    rx(
        &RX,
        r"^(?:please\s+|may\s+you\s+)?(stop|never|no longer|don't|do not|quit|always|keep|turn|switch|enable|disable|publish|release|deploy|revert|restore|retract|renew|bump|rename|move|fix|patch|hotfix|file|record|write|set|add|remove|delete|drop|change|update|cancel|hold|clean|clear|make|use|check|verify|confirm|re-?run|re-?read|re-?check|answer|reply|respond|ask|spawn|kill)\b",
    )
    .is_match(&first.trim().to_lowercase())
}

/// A turn's first sentence, lower-cased with backticks removed: the shared
/// read [`about_fno`] and its context veto both scan. A sentence ends only
/// at a mark (`.`/`!`/`;`) followed by whitespace or the end of the text,
/// or at a bare newline - never at a mark glued to the next word, so
/// "Change fno.dev" stays one sentence instead of splitting into "Change
/// fno" and reading as a correction of fno itself.
fn first_sentence_scrubbed(text: &str) -> String {
    static RX: OnceLock<Regex> = OnceLock::new();
    let boundary = rx(&RX, r"[.!;](?:\s|$)|\n");
    let t = text.trim_start();
    let first = match boundary.find(t) {
        Some(m) => &t[..m.start()],
        None => t,
    };
    first.replace('`', "").to_lowercase()
}

/// Repo/build/doc words that turn a correction about fno into a correction
/// about this repo instead: "add fno to the README" is a doc edit, not a
/// complaint about fno's own behavior.
fn names_repo_context(s: &str) -> bool {
    static RX: OnceLock<Regex> = OnceLock::new();
    rx(
        &RX,
        r"\b(?:repo|repository|project|app|here|our|my|readme|dockerfile|ci|package|version|dependency|install)\b",
    )
    .is_match(s)
}

/// Straight or curly double quotes only: a bare apostrophe stays legal
/// (`shouldn't`, `that's`), since [`correction_subject_rx`]'s modal words
/// carry one.
fn has_quoted_string(s: &str) -> bool {
    s.contains(['"', '\u{201c}', '\u{201d}'])
}

/// `fno` standing alone right after a correction word, acting as the
/// sentence's subject, with up to three plain words before the modal that
/// follows: "no, fno should never file a node without asking". The
/// boundary groups (not lookaround - the `regex` crate has none) keep a
/// path, a URL or `fno-app` from matching: the char right after `fno` must
/// be the end of the sentence or outside `[a-z0-9_./-]`.
fn correction_subject_rx() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    rx(
        &RX,
        r"^(?:no|nope|actually|wait|wrong|incorrect)\b[,:!]?\s+fno(?:$|[^a-z0-9_./-])(?:\S+\s+){0,3}(?:should(?:n't)?|must(?:n't)?|needs|keeps)\b",
    )
}

/// An imperative whose object is `fno`: "fix fno", "patch fno", "change
/// fno", "stop fno from ...". Same boundary read as
/// [`correction_subject_rx`].
fn imperative_object_rx() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    rx(&RX, r"^(?:fix|patch|change|stop)\s+fno(?:$|[^a-z0-9_./-])")
}

/// True when the turn's first sentence reads as a correction of fno
/// itself, never of this repo's own build or docs. Two shapes:
/// [`correction_subject_rx`] and [`imperative_object_rx`]. `fno` must
/// stand alone as a word, so a path, a URL, `fno-app` and the word
/// `footnote` never count. A quoted string anywhere in the sentence, or a
/// sentence that also names this repo, project, app, "here", "our", "my",
/// readme, dockerfile, ci, package, version, dependency or install, reads
/// as false: that is a correction about the repo's own build or docs, not
/// fno's behavior. Every doubt reads as false. The 19-sentence table in
/// `correction_detect_tests.rs` is a hand-built starting table, not a
/// measured rate.
pub(crate) fn about_fno(text: &str) -> bool {
    let first = first_sentence_scrubbed(text);
    if first.is_empty() || has_quoted_string(&first) || names_repo_context(&first) {
        return false;
    }
    correction_subject_rx().is_match(&first) || imperative_object_rx().is_match(&first)
}

/// A status lead an agent mail opens with: a report, not a correction.
pub(crate) fn agent_status_lead(body: &str) -> bool {
    static LEAD: OnceLock<Regex> = OnceLock::new();
    rx(
        &LEAD,
        r"^(?i)(?:no change|no new|no review yet|nothing to|still waiting|no findings?)\b",
    )
    .is_match(body.trim_start())
}

/// The mail body inside an `<fno_mail>` tag, else the text after the first
/// line of a bus or peer envelope, else the text itself.
pub(crate) fn mail_body(text: &str) -> &str {
    if let Some((_, tail)) = text.split_once("<fno_mail") {
        if let Some((_, body)) = tail.split_once('>') {
            return body.split("</fno_mail>").next().unwrap_or(body).trim();
        }
    }
    if text.trim_start().starts_with("`@") {
        if let Some((_, body)) = text.trim_start().split_once('\n') {
            return body.trim();
        }
    }
    text.trim()
}

/// One agent's correction of another, on a delivered mail body: the corpus
/// rule, or a wider lead disputing the recipient's claim. A status lead is a
/// report. Precision on this rule is measured under `rule_version`, and a
/// source under the floor reads `below_floor`.
pub(crate) fn detect_agent(text: &str) -> Option<&'static str> {
    static DISPUTE: OnceLock<Regex> = OnceLock::new();
    let body = mail_body(text);
    if body.is_empty() || agent_status_lead(body) || first_sentence_asks(body) {
        return None;
    }
    if let Some(label @ ("reject" | "correct")) = reaction_rule(body) {
        return Some(label);
    }
    rx(
        &DISPUTE,
        r"(?i)^(?:your (?:claim|fix|diff|reading|report|test|pr|commit)\b.{0,60}\b(?:is wrong|is false|is incorrect|does not|doesn't|did not|didn't|misses|fails|breaks)|that (?:claim|fix|reading|report) is (?:wrong|false|incorrect)|you (?:are wrong|misread|missed|broke|did not|didn't)\b|this is wrong\b|re-?read\b)",
    )
    .is_match(body)
    .then_some("correct")
}

/// One agent-mail row read by two or more judges.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct JudgedMail<'a> {
    pub(crate) text: &'a str,
    pub(crate) judges: &'a [&'a str],
}

/// [`detect_agent`] scored against judged rows. A row where the judges
/// disagree is a split and sits outside the precision denominator: only
/// decided fires are right or wrong.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct AgentScore {
    pub(crate) fires: usize,
    pub(crate) splits: usize,
    pub(crate) right: usize,
    pub(crate) wrong: usize,
}

#[cfg_attr(not(test), allow(dead_code))]
impl AgentScore {
    pub(crate) fn precision(&self) -> Option<f64> {
        let decided = self.right + self.wrong;
        (decided > 0).then(|| self.right as f64 / decided as f64)
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn score_agent(rows: &[JudgedMail<'_>]) -> AgentScore {
    let mut score = AgentScore {
        fires: 0,
        splits: 0,
        right: 0,
        wrong: 0,
    };
    for row in rows {
        let Some(fired) = detect_agent(row.text) else {
            continue;
        };
        score.fires += 1;
        let Some((first, rest)) = row.judges.split_first() else {
            score.splits += 1;
            continue;
        };
        if rest.iter().any(|j| j != first) {
            score.splits += 1;
        } else if *first == fired {
            score.right += 1;
        } else {
            score.wrong += 1;
        }
    }
    score
}

// --------------------------------------------------------------- scrubbing

#[derive(Default)]
pub(crate) struct ScrubCounts {
    pub(crate) secrets_masked: u64,
    pub(crate) paths_masked: u64,
    pub(crate) emails_masked: u64,
    pub(crate) residual_drops: u64,
    pub(crate) sensitive_drops: u64,
}

pub(crate) fn scrub_string(s: &str, counts: &mut ScrubCounts) -> String {
    let secret = crate::intel_html::secret_rx();
    let mut out = s.to_string();
    let n = secret.find_iter(&out).count();
    if n > 0 {
        out = secret
            .replace_all(&out, |caps: &regex::Captures| match caps.get(2) {
                Some(key) => format!("{}[redacted]", key.as_str()),
                None => "[redacted]".to_string(),
            })
            .into_owned();
        counts.secrets_masked += n as u64;
    }
    let paths = crate::intel_html::path_rx();
    let n = paths.find_iter(&out).count();
    if n > 0 {
        out = paths.replace_all(&out, "~").into_owned();
        counts.paths_masked += n as u64;
    }
    let n = email_rx().find_iter(&out).count();
    if n > 0 {
        out = email_rx().replace_all(&out, "[email]").into_owned();
        counts.emails_masked += n as u64;
    }
    out
}

pub(crate) fn scrub_value(v: &mut Value, counts: &mut ScrubCounts) {
    match v {
        Value::String(s) => *s = scrub_string(s, counts),
        Value::Array(items) => items.iter_mut().for_each(|i| scrub_value(i, counts)),
        Value::Object(map) => map.values_mut().for_each(|i| scrub_value(i, counts)),
        _ => {}
    }
}

/// Mask every string, then rescan the serialized row: any secret shape left
/// that is not a mask is a residual, and the row is dropped.
pub(crate) fn scrub_row(mut row: Value, counts: &mut ScrubCounts) -> Option<Value> {
    scrub_value(&mut row, counts);
    let text = row.to_string();
    let residual = crate::intel_html::secret_rx()
        .find_iter(&text)
        .any(|m| !m.as_str().contains("[redacted]"))
        || email_rx().is_match(&text);
    if residual {
        counts.residual_drops += 1;
        return None;
    }
    Some(row)
}

/// The quote a correction row carries: capped at 280 chars, scrubbed, and
/// dropped whole when a secret shape survives the pass. The row still lands
/// with `quote: null, quote_status: dropped`.
pub(crate) fn scrub_quote(quote: &str, counts: &mut ScrubCounts) -> (Option<String>, &'static str) {
    // A pasted block is someone else's words, not the correction.
    let own = quote
        .split("<pasted_content")
        .next()
        .unwrap_or(quote)
        .trim_end();
    let capped: String = own.chars().take(280).collect();
    if sensitive_rx().is_match(&capped) {
        counts.sensitive_drops += 1;
        return (None, "dropped");
    }
    let scrubbed = scrub_string(&capped, counts);
    let residual = crate::intel_html::secret_rx()
        .find_iter(&scrubbed)
        .any(|m| !m.as_str().contains("[redacted]"))
        || email_rx().is_match(&scrubbed);
    if residual {
        counts.residual_drops += 1;
        return (None, "dropped");
    }
    (Some(scrubbed), "kept")
}

#[cfg(test)]
#[path = "correction_detect_tests.rs"]
mod tests;
