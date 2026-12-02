//! Which review findings are still open on the PR? Inline finding parsing, severity, and wontfix handling.

use super::*;

/// An inline finding owed an author answer: a root review comment
/// (in_reply_to_id == null) from a reviewer the gate collects - an app bot
/// whose body carries a recognized severity badge, a non-author human, or a
/// configured lane identity.
#[derive(Debug, Clone)]
pub(super) struct Finding {
    pub(super) id: i64,
    /// Reviewer login that posted the finding (REST `user.login`).
    pub(super) author: String,
    pub(super) path: String,
    pub(super) line: i64,
    pub(super) created_at: String,
    /// Parsed severity label (P1..P3 / critical..low), or `comment` for a
    /// badge-less human or lane-identity finding.
    pub(super) severity: &'static str,
    /// Whether this finding's thread had ANY non-bot reply. False is the
    /// silent-failure shape (PR #447, #787): the finding was answered with a
    /// top-level PR comment, which this gate cannot read, so it reads as
    /// unaddressed with no named cause. Carried per-finding so the block
    /// reason can name the count and the missing in_reply_to mechanism.
    pub(super) had_reply: bool,
}

/// Parse a finding severity from the reviewer's own badge markup. The exact
/// strings are pinned from PR #447 ground truth; both the alt-text and the
/// badge-URL forms are matched so a partial render still classifies:
///   codex:  `![P1 Badge](https://img.shields.io/badge/P1-orange?style=flat)`
///           `![P2 Badge]` / `badge/P2-` / `![P3 Badge]` / `badge/P3-`
///   gemini: `![high](https://www.gstatic.com/codereviewagent/high-priority.svg)`
///           and the `critical` / `medium` / `low` twins
/// every recognized severity collects, not only the blocking ones -
/// a P2 or medium finding carries the same author-answer duty. A body with
/// NO recognized badge parses to None: bot chatter and bot summaries never
/// become findings just because a bot posted them.
pub(super) fn finding_severity(body: &str) -> Option<&'static str> {
    if body.contains("![P1 Badge]") || body.contains("badge/P1-") {
        return Some("P1");
    }
    if body.contains("![critical]") || body.contains("critical-priority.svg") {
        return Some("critical");
    }
    if body.contains("![high]") || body.contains("high-priority.svg") {
        return Some("high");
    }
    if body.contains("![P2 Badge]") || body.contains("badge/P2-") {
        return Some("P2");
    }
    if body.contains("![medium]") || body.contains("medium-priority.svg") {
        return Some("medium");
    }
    if body.contains("![P3 Badge]") || body.contains("badge/P3-") {
        return Some("P3");
    }
    if body.contains("![low]") || body.contains("low-priority.svg") {
        return Some("low");
    }
    None
}

/// The human arm: a reviewer login that is not the PR author, not a
/// `[bot]`-suffix login, not in the bot union, and not a lane identity.
/// A login that matches no arm is bot chatter or the author's own note,
/// and neither gates.
pub(super) fn is_human_reviewer(
    login: &str,
    findings_bots: &[String],
    author_login: Option<&str>,
    lane_identities: &[String],
) -> bool {
    !login.is_empty()
        && !login.ends_with("[bot]")
        && !findings_bots
            .iter()
            .any(|bot| login_matches_bot(login, bot))
        && !is_lane_identity(login, lane_identities)
        && author_login.map(|a| a != login).unwrap_or(true)
}

/// The lane arm: a configured `review.peer_identity` / `review.bot_identity`
/// login, compared case-insensitively - GitHub logins are case-insensitive
/// and the posting login may differ in case from the configured identity.
pub(super) fn is_lane_identity(login: &str, lane_identities: &[String]) -> bool {
    !login.is_empty()
        && lane_identities
            .iter()
            .any(|id| id.eq_ignore_ascii_case(login))
}

/// Max of two timestamp strings, treating "none"/"" as the lowest value.
/// Both sides are compared chronologically when they parse (gemini HIGH on
/// #448: an offset-suffixed timestamp can sort above a Zulu one
/// lexicographically while being earlier in UTC); the returned value is
/// always one of the ORIGINAL strings so the fingerprint stays byte-stable.
/// Unparseable-but-real strings fall back to lexicographic comparison.
pub(super) fn max_ts(a: &str, b: &str) -> String {
    if let (Ok(da), Ok(db)) = (a.parse::<DateTime<Utc>>(), b.parse::<DateTime<Utc>>()) {
        return if da >= db {
            a.to_string()
        } else {
            b.to_string()
        };
    }
    let a_real = !a.is_empty() && a != "none";
    let b_real = !b.is_empty() && b != "none";
    match (a_real, b_real) {
        (true, true) => {
            if a >= b {
                a.to_string()
            } else {
                b.to_string()
            }
        }
        (true, false) => a.to_string(),
        (false, true) => b.to_string(),
        (false, false) => "none".to_string(),
    }
}

/// The `wontfix:` decline marker (documented in skills/check-pr). Matched
/// case-insensitively in a non-bot reply body.
pub(super) const WONTFIX_MARKER: &str = "wontfix:";

/// True iff `a` is strictly after `b`. Both sides parse as RFC3339; an
/// unparseable timestamp returns false, so a blocking finding is never
/// cleared on garbage data. Raw string comparison is NOT used here because
/// offset-suffixed and Z-suffixed forms mis-order lexicographically
/// (e.g. "...T23:30:00+13:00" sorts above "...T11:00:00Z" as a string but
/// is 30 minutes EARLIER in UTC).
pub(super) fn ts_after(a: &str, b: &str) -> bool {
    match (a.parse::<DateTime<Utc>>(), b.parse::<DateTime<Utc>>()) {
        (Ok(da), Ok(db)) => da > db,
        _ => false,
    }
}

/// Walk the `/pulls/N/comments` array (REST shape: `user.login`,
/// `in_reply_to_id`, `created_at`). Returns the newest comment timestamp
/// (fingerprint contribution) and the UNADDRESSED findings.
///
/// A root comment is a finding when its author is (a) a bot in the union
/// `findings_bots` (required + optional apps) whose body carries a
/// recognized severity badge, (b) a human - a login that is not the PR
/// author, not a `[bot]` suffix login, and not a lane identity - or (c) a
/// configured lane identity (`review.peer_identity` / `review.bot_identity`),
/// whose review output always gates. Arms (b) and (c) are the
/// widening: every reviewer kind is owed an answer, not only bots.
///
/// A finding is addressed iff its thread has a non-bot reply AND (a commit
/// landed after the finding's created_at OR a non-bot reply body carries
/// `wontfix:`). The reply is mandatory: a commit alone must not silently
/// clear a P1 (anti-gaming, locked decision 3).
pub(super) fn compute_unaddressed_findings(
    comments: &[Value],
    commit_dates: &[String],
    findings_bots: &[String],
    external_reviewers: &[String],
    author_login: Option<&str>,
    lane_identities: &[String],
) -> (String, Vec<Finding>) {
    let mut latest_ts = String::new();
    let mut candidates: Vec<Finding> = Vec::new();
    // finding id -> non-bot replies' bodies
    let mut replies: std::collections::HashMap<i64, Vec<String>> = std::collections::HashMap::new();

    for c in comments {
        let created_at = c.get("created_at").and_then(|v| v.as_str()).unwrap_or("");
        if !created_at.is_empty() && created_at > latest_ts.as_str() {
            latest_ts = created_at.to_string();
        }

        let login = c
            .pointer("/user/login")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let body = c.get("body").and_then(|v| v.as_str()).unwrap_or("");
        let in_reply_to = c.get("in_reply_to_id").and_then(|v| v.as_i64());

        match in_reply_to {
            Some(parent_id) => {
                // A reply. Only non-bot replies count as the agent's ack.
                if !is_bot_reviewer(login, external_reviewers) {
                    replies.entry(parent_id).or_default().push(body.to_string());
                }
            }
            None => {
                // A root comment: a finding when one of the three collector
                // arms matches. Severity first (bots), then lane identity,
                // then the human arm; `None` severity is legal only on the
                // arms that do not read badges.
                let by_bot = findings_bots
                    .iter()
                    .any(|bot| login_matches_bot(login, bot));
                let by_lane = is_lane_identity(login, lane_identities);
                let is_human =
                    is_human_reviewer(login, findings_bots, author_login, lane_identities);
                let severity = finding_severity(body).or(if by_lane || is_human {
                    Some("comment")
                } else {
                    None
                });
                if by_bot || by_lane || is_human {
                    if let Some(severity) = severity {
                        // A REST comment always carries an integer id; a row
                        // without one is schema drift. Skip it rather than
                        // pooling id-less findings on a shared default bucket
                        // where a single stray reply could mark them all
                        // addressed (under-blocking is the safe direction per
                        // locked decision 4; PR history is the backstop).
                        let Some(id) = c.get("id").and_then(|v| v.as_i64()) else {
                            eprintln!(
                                "loop-check: skipping finding with missing id (author={login})"
                            );
                            continue;
                        };
                        candidates.push(Finding {
                            id,
                            author: login.to_string(),
                            path: c
                                .get("path")
                                .and_then(|v| v.as_str())
                                .unwrap_or("unknown")
                                .to_string(),
                            line: c
                                .get("line")
                                .and_then(|v| v.as_i64())
                                .or_else(|| c.get("original_line").and_then(|v| v.as_i64()))
                                .unwrap_or(0),
                            created_at: created_at.to_string(),
                            severity,
                            had_reply: false,
                        });
                    }
                }
            }
        }
    }

    let unaddressed: Vec<Finding> = candidates
        .into_iter()
        .filter_map(|mut f| {
            let non_bot_replies = replies.get(&f.id);
            let has_reply = non_bot_replies.map(|r| !r.is_empty()).unwrap_or(false);
            // Record whether this finding's thread had any non-bot reply so
            // the block reason can name the top-level-comment blind spot.
            f.had_reply = has_reply;
            if !has_reply {
                return Some(f); // no ack -> unaddressed
            }
            let commit_after = commit_dates.iter().any(|d| ts_after(d, &f.created_at));
            let wontfix = non_bot_replies
                .map(|rs| rs.iter().any(|b| b.to_lowercase().contains(WONTFIX_MARKER)))
                .unwrap_or(false);
            if !(commit_after || wontfix) {
                Some(f)
            } else {
                None
            }
        })
        .collect();

    let final_ts = if latest_ts.is_empty() {
        "none".to_string()
    } else {
        latest_ts
    };
    (final_ts, unaddressed)
}
