//! `fno-agent journal-text --journal PATH --type T [--type T ...]` -- the
//! typed events reader for shell callers.
//!
//! Writers commit rows to the event store beside the journal, so the raw
//! `events.jsonl` can lag behind the order of record. A hook that greps the
//! raw file reads stale bytes. This leaf prints what
//! [`crate::runtime::event_store::journal_text`] answers: the committed rows
//! of the named types, oldest first, followed by the live lines the store
//! does not hold yet. Shell callers filter that output; they never open the
//! journal themselves.

use std::path::PathBuf;

use crate::runtime::event_store::journal_text;

/// The text the leaf prints for `journal` filtered to `types`. The store's
/// no-store fallback answers the whole family unfiltered, so the leaf keeps
/// only the lines whose type it was asked for, whichever path answered.
pub fn render(journal: &std::path::Path, types: &[&str]) -> String {
    journal_text(journal, types)
        .lines()
        .filter(|line| {
            types
                .iter()
                .any(|t| line.contains(&format!("\"type\":\"{t}\"")))
        })
        .map(|line| format!("{line}\n"))
        .collect()
}

/// CLI entry. Returns the process exit code.
pub fn run_journal_text(args: &[String]) -> i32 {
    let mut journal: Option<PathBuf> = None;
    let mut types: Vec<String> = Vec::new();
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "--journal" => match rest.next() {
                Some(p) => journal = Some(PathBuf::from(p)),
                None => {
                    eprintln!("fno-agent journal-text: --journal needs a path");
                    return 2;
                }
            },
            "--type" => match rest.next() {
                Some(t) => types.push(t.clone()),
                None => {
                    eprintln!("fno-agent journal-text: --type needs an event type");
                    return 2;
                }
            },
            other => {
                eprintln!("fno-agent journal-text: unknown flag {other}");
                return 2;
            }
        }
    }
    let Some(journal) = journal else {
        eprintln!("fno-agent journal-text: --journal is required");
        return 2;
    };
    if types.is_empty() {
        eprintln!("fno-agent journal-text: at least one --type is required");
        return 2;
    }
    let refs: Vec<&str> = types.iter().map(String::as_str).collect();
    print!("{}", render(&journal, &refs));
    0
}

#[cfg(test)]
#[path = "journal_text_cli_tests.rs"]
mod tests;
