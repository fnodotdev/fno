//! The fleet-law seed block: the machine's active freeze/hold constraints,
//! rendered once and appended to a spawn's delivered payload. A worker seated
//! while a fleet stop is armed reads the line in its seed. Law-stage keyword
//! matching cannot be that selector: the live law list carries lifts
//! (`merge-freeze:<repo>@<pin>`: "lift") and PR-scoped holds that read as
//! constraints to it. What makes a constraint active is the STATE record, and
//! the records are plain local files (machine breaker, targeted holds, merge
//! freeze) read from the agents home - no daemon, no lock, no network.

use crate::fleet_incident::{self, IncidentRecord, Verdict};
use crate::paths::AgentsHome;

pub const MARKER: &str = "<fno_fleet_laws>";
pub const END_MARKER: &str = "</fno_fleet_laws>";

const HEADER: &str =
    "ACTIVE FLEET LAWS - these bind this worker now; doing the barred work is a breach:";

/// One rendered block plus the subjects it names, for the spawn receipt.
pub struct Delivered {
    pub block: String,
    pub subjects: Vec<String>,
}

/// The active fleet constraints of one home, or None when the machine is
/// clear (or resolves no home: a test that declared no state root has no
/// incident to observe, the same degrade `fleet_incident::verdict` takes).
/// `repo` is the spawn cwd's `owner/repo` slug; a None slug sees only a
/// version-1 freeze record, which freezes every repo. `subject` is the
/// worker being seated: a targeted hold binds the seed only when it names
/// this subject (its territory, its node's territory membership, or its
/// session ids - empty for an unborn worker), the same match
/// `fleet_incident::verdict_for_subject` runs for the loop.
pub fn active_laws_for(
    home: &AgentsHome,
    subject: &fleet_incident::Subject<'_>,
    repo: Option<&str>,
) -> Option<Delivered> {
    let mut lines: Vec<String> = Vec::new();
    machine_wide_lines(home, &mut lines);
    targeted_lines(home, subject, &mut lines);
    if let Some(line) = crate::merge_freeze::active_freeze_line(home, repo) {
        lines.push(line);
    }
    if lines.is_empty() {
        return None;
    }
    let mut block = String::from(MARKER);
    block.push('\n');
    block.push_str(HEADER);
    for line in &lines {
        block.push('\n');
        block.push_str(line);
    }
    block.push('\n');
    block.push_str(END_MARKER);
    let subjects = lines
        .iter()
        .map(
            |line| match line.strip_prefix("- ").unwrap_or(line).split_once("): ") {
                Some((head, _)) => format!("{head})"),
                None => line.strip_prefix("- ").unwrap_or(line).to_string(),
            },
        )
        .collect();
    Some(Delivered { block, subjects })
}

/// Append the block to a spawn payload for a worker seated at `cwd`: brevity
/// guidance first (the caller's `enrich_spawn_payload`), the laws last,
/// nearest the worker's eye. Empty messages stay empty and an already-marked
/// payload is never double-marked. The subjects name what was appended, for
/// the receipt; an empty vec means nothing was.
pub fn append_fleet_laws_at(message: &str, cwd: &std::path::Path) -> (String, Vec<String>) {
    append_fleet_laws_with(message, active_laws_at(cwd).as_ref())
}

/// The active fleet constraints of this machine, read for a worker seated at
/// `cwd` (its git remote names the repo; its node and territory are unknown
/// at the payload seam, so territory targets match only by explicit scope).
pub fn active_laws_at(cwd: &std::path::Path) -> Option<Delivered> {
    let home = AgentsHome::from_env_opt()?;
    let repo = crate::finalize::slug_from_git_remote(cwd);
    let subject = fleet_incident::Subject {
        session_ids: Vec::new(),
        node: None,
        territory: None,
        cwd,
    };
    active_laws_for(&home, &subject, repo.as_deref())
}

/// `append_fleet_laws_at` over injected laws (tests; the cwd wrapper above
/// is the production entry).
pub fn append_fleet_laws_with(
    message: &str,
    delivered: Option<&Delivered>,
) -> (String, Vec<String>) {
    match (message.is_empty(), message.contains(MARKER), delivered) {
        (false, false, Some(delivered)) => {
            let payload = format!("{message}\n\n{}", delivered.block);
            (payload, delivered.subjects.clone())
        }
        _ => (message.to_owned(), Vec::new()),
    }
}

fn machine_wide_lines(home: &AgentsHome, lines: &mut Vec<String>) {
    let verdict = fleet_incident::read_at(&fleet_incident::fleet_stop_path(home));
    let record = match &verdict {
        Verdict::Stopped(record) => record.clone(),
        Verdict::Unavailable(detail) => {
            // Fail closed in prose: a hold may be armed behind the unreadable
            // record, so the seed says so instead of rendering nothing.
            lines.push(format!(
                "- fleet-stop (machine-wide): the breaker record is unreadable ({detail}); treat every hold as armed"
            ));
            return;
        }
        Verdict::Clear(_) => return,
    };
    incident_line("fleet-stop (machine-wide", &record, lines);
}

fn targeted_lines(
    home: &AgentsHome,
    subject: &fleet_incident::Subject<'_>,
    lines: &mut Vec<String>,
) {
    for (path, verdict) in fleet_incident::targeted_records(home) {
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();
        let filename_target = fleet_incident::target_from_path(&path);
        let record = match &verdict {
            Verdict::Stopped(record) => record.clone(),
            Verdict::Unavailable(detail) => {
                // A hold may sit behind the unreadable record and name this
                // subject, so the fail-closed line renders only when the
                // target itself matches; another subject's hold stays theirs.
                if filename_target
                    .as_deref()
                    .is_some_and(|t| fleet_incident::target_matches(t, subject).unwrap_or(false))
                {
                    lines.push(format!(
                        "- fleet-stop:{name} (hold): the record is unreadable ({detail}); treat the hold as armed"
                    ));
                }
                continue;
            }
            Verdict::Clear(_) => continue,
        };
        let target = record
            .target
            .clone()
            .or(filename_target)
            .unwrap_or_else(|| "unknown".into());
        // The hold binds this seed only when it names this subject; another
        // session's or territory's hold never rides a foreign worker's seed.
        if !fleet_incident::target_matches(&target, subject).unwrap_or(false) {
            continue;
        }
        incident_line(&format!("fleet-stop:{target} (hold"), &record, lines);
    }
}

/// One `- <subject>)[: <reason>]` line. `subject` carries its label with an
/// OPEN paren (`fleet-stop (machine-wide`), so the scope clause closes the
/// label's paren and the line reads `- fleet-stop (machine-wide, scope:
/// tests): <reason>`.
fn incident_line(subject: &str, record: &IncidentRecord, lines: &mut Vec<String>) {
    let scopes = record.held_scopes().join(", ");
    let head = if scopes.is_empty() {
        format!("{subject})")
    } else {
        format!("{subject}, scope: {scopes})")
    };
    let reason = crate::law_match::first_sentence(&record.reason);
    if reason.is_empty() {
        lines.push(format!("- {head}"));
    } else {
        lines.push(format!(
            "- {head}: {}",
            crate::law_match::one_line(reason, 160)
        ));
    }
}

#[cfg(test)]
#[path = "fleet_law_tests.rs"]
mod tests;
