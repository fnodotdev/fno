//! `fno do review prior-findings`: every `finding_key` an earlier
//! `review_attestation` row already raised on this branch, at a head other
//! than the one given. A `--fresh` review skips the lane's own
//! carry-forward read, by design, so it cannot see a finding already on
//! record. This is what the dispatching session marks a repeat against,
//! after the fresh reviewer returns.

use serde::Deserialize;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Store(#[from] crate::event_store::EventStoreError),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
}

/// One `review_attestation` row's `data.findings`, typed once at the
/// boundary instead of a chain of bare string-keyed JSON reads: an
/// envelope with no `data`, or `data` with no `findings`, reads as an
/// empty list, not a parse failure.
#[derive(Deserialize, Default)]
struct FindingsEnvelope {
    #[serde(default)]
    data: FindingsData,
}

#[derive(Deserialize, Default)]
struct FindingsData {
    #[serde(default)]
    findings: Vec<FindingKeyOnly>,
}

#[derive(Deserialize)]
struct FindingKeyOnly {
    finding_key: Option<String>,
}

/// Every `finding_key` an earlier `review_attestation` row raised on
/// `branch` in this one journal, at a head other than `head`. Any verdict
/// counts: a failed round still raised real findings.
fn branch_finding_keys(
    journal: &Path,
    branch: &str,
    head: &str,
) -> Result<BTreeSet<String>, ReadError> {
    let store = crate::event_store::store_path(journal);
    if !journal.exists() && !store.exists() {
        return Ok(BTreeSet::new());
    }
    crate::event_store::import_all(journal)?;
    let conn = crate::event_store::open_read(&store)?;
    // The same SQL-level branch pre-filter review_prior_head.rs uses, so a
    // journal holding many branches' rounds never pays to parse every one
    // of them as JSON just to find this branch's: the Rust loop below still
    // re-checks branch itself, so a stale or shaped-oddly field never
    // leaks a wrong match past this filter.
    let mut stmt = conn.prepare(
        "SELECT line FROM events WHERE seq IN (SELECT seq FROM events WHERE type IN ('review_attestation', '') AND reject_reason IS NULL \
         AND CASE WHEN json_type(line, '$.branch') IS NOT NULL THEN \
             json_type(line, '$.branch') != 'text' OR json_extract(line, '$.branch') = ?1 \
           WHEN json_type(line, '$.data.branch') IS NOT NULL THEN \
             json_type(line, '$.data.branch') != 'text' OR json_extract(line, '$.data.branch') = ?1 \
           WHEN json_type(line, '$.payload.branch') IS NOT NULL THEN \
             json_type(line, '$.payload.branch') != 'text' OR json_extract(line, '$.payload.branch') = ?1 \
           ELSE 0 END) ORDER BY seq",
    )?;
    let rows = stmt.query_map([branch], |row| row.get::<_, String>(0))?;
    let mut keys = BTreeSet::new();
    for line in rows {
        let line = line?;
        let Ok(row) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if crate::event_cli::envelope_kind(&row).map(|(kind, _)| kind) != Some("review_attestation")
        {
            continue;
        }
        let matches = |field, value| {
            crate::event_cli::field_lookup(&row, field)
                .is_some_and(|actual| crate::event_cli::field_matches(actual, value))
        };
        if !matches("branch", branch) || matches("head_sha", head) {
            continue;
        }
        let Ok(envelope) = serde_json::from_value::<FindingsEnvelope>(row) else {
            continue;
        };
        for item in envelope.data.findings {
            if let Some(key) = item.finding_key {
                keys.insert(key);
            }
        }
    }
    Ok(keys)
}

/// The union of `branch_finding_keys` over every journal, or the refusals
// named by journal: an unreadable store can never read as a confident
/// "no prior finding".
pub(crate) fn resolve(
    branch: &str,
    head: &str,
    journals: &[PathBuf],
) -> Result<BTreeSet<String>, Vec<String>> {
    let mut keys = BTreeSet::new();
    let mut refused = Vec::new();
    for journal in journals {
        match branch_finding_keys(journal, branch, head) {
            Ok(found) => keys.extend(found),
            Err(error) => refused.push(format!("{}: {error}", journal.display())),
        }
    }
    if refused.is_empty() {
        Ok(keys)
    } else {
        Err(refused)
    }
}

/// Exit codes: 0 answered (found or none), 2 bad usage, 3 a store refused
/// the read (an unreadable journal never reads as a confident "no prior
/// finding").
pub fn run(args: &[OsString]) -> i32 {
    if args.iter().any(|arg| arg == "--help") {
        print!(
            "{}",
            r#"Usage: fno do review prior-findings [OPTIONS]

  Print, one per line, every finding_key an earlier `review_attestation` row
  raised on this branch, at a head other than the one given. Any verdict
  counts. Empty output means no prior finding is on record.

Options:
  --branch <str>   Branch name to match. Required.
  --head <str>     The current head sha to exclude. Required.
  --events <path>  Read this journal instead of the default set; may repeat.
  --help           Show this message and exit.
"#
        );
        return 0;
    }
    let mut journals: Vec<PathBuf> = Vec::new();
    let mut branch: Option<String> = None;
    let mut head: Option<String> = None;
    let mut it = args.iter();
    while let Some(tok) = it.next() {
        let Some(tok) = tok.to_str() else { continue };
        match tok {
            "--events" => {
                if let Some(v) = it.next() {
                    journals.push(PathBuf::from(v));
                }
            }
            "--branch" => {
                if let Some(v) = it.next() {
                    branch = Some(v.to_string_lossy().into_owned());
                }
            }
            "--head" => {
                if let Some(v) = it.next() {
                    head = Some(v.to_string_lossy().into_owned());
                }
            }
            other if other.starts_with('-') => {
                eprintln!("error: unknown flag {other}");
                return 2;
            }
            _other => {
                eprintln!("error: no positional arguments; pass --branch and --head");
                return 2;
            }
        }
    }
    let (Some(branch), Some(head)) = (branch, head) else {
        eprintln!("error: --branch and --head are required");
        return 2;
    };
    if head.is_empty() {
        eprintln!("error: --head must be a nonempty sha");
        return 2;
    }
    if journals.is_empty() {
        journals = crate::config_cli::history::event_journals();
        for journal in &journals {
            if let Err(error) = crate::event_cli::hermetic::check(journal) {
                eprintln!("error: could not resolve event journals: {error}");
                return 3;
            }
        }
    }
    journals.sort();
    journals.dedup();
    match resolve(&branch, &head, &journals) {
        Ok(keys) => {
            for key in keys {
                println!("{key}");
            }
            0
        }
        Err(refused) => {
            for line in &refused {
                eprintln!("refused: {line}");
            }
            3
        }
    }
}

#[cfg(all(test, feature = "app"))]
mod tests {
    use super::*;

    #[test]
    fn collects_finding_keys_from_other_heads_on_the_branch_only() {
        let dir = tempfile::tempdir().unwrap();
        let row = |head: &str, verdict: &str, branch: &str, keys: &[&str]| {
            let findings: Vec<String> = keys
                .iter()
                .map(|k| format!(r#"{{"finding_key":"{k}"}}"#))
                .collect();
            format!(
                r#"{{"ts":"2026-11-06T10:00:00.000Z","type":"review_attestation","source":"target","data":{{"reviewer":"code-review","head_sha":"{head}","verdict":"{verdict}","branch":"{branch}","findings":[{}]}}}}"#,
                findings.join(",")
            )
        };
        let rows = [
            row(
                "h1",
                "fail",
                "feature/t",
                &["a.py:1:correctness", "b.py:2:perf"],
            ),
            row(
                "h2",
                "pass",
                "feature/t",
                &["b.py:2:perf", "c.py:3:security"],
            ),
            row("h3", "pass", "feature/other", &["z.py:9:typo"]),
        ];
        let journal = dir.path().join("fno-events.jsonl");
        std::fs::write(&journal, (rows.join("\n") + "\n").into_bytes()).unwrap();

        let got = resolve("feature/t", "h2", &[journal.clone()]).unwrap();
        assert_eq!(
            got,
            BTreeSet::from(["a.py:1:correctness".to_string(), "b.py:2:perf".to_string()])
        );

        // An unseen head on the branch pulls in every row, including the
        // fail verdict: a failed round still raised real findings.
        let all = resolve("feature/t", "h9", &[journal.clone()]).unwrap();
        assert_eq!(
            all,
            BTreeSet::from([
                "a.py:1:correctness".to_string(),
                "b.py:2:perf".to_string(),
                "c.py:3:security".to_string()
            ])
        );

        // Another branch's findings never leak in.
        assert!(
            resolve("feature/other", "h9", &[journal]).unwrap()
                == BTreeSet::from(["z.py:9:typo".to_string()])
        );
    }
}
