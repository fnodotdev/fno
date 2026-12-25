//! The names the `fno` front door answers, read from `command-names.tsv`.
//!
//! The front door asks [`root_refusal`] before any classifier runs, and
//! `fno doctor lint menu-caps` counts [`live_paths`]. One table feeds both,
//! so a root name cannot answer without being counted.

use fno_agent::old_spelling::Moved;
use std::ffi::OsString;

const TABLE: &str = include_str!("../../command-names.tsv");

/// Every row as (path, live, replacement, note). A malformed row panics: the
/// table is compiled in, so the test below fails before it ships.
fn rows() -> impl Iterator<Item = (&'static str, &'static str, &'static str, &'static str)> {
    TABLE
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(|line| match line.split('\t').collect::<Vec<_>>()[..] {
            [path, state @ ("live" | "retired" | "moved"), new, note] => (path, state, new, note),
            _ => panic!(
                "command-names.tsv: want path, live|retired|moved, replacement, note: {line:?}"
            ),
        })
}

/// The live paths, each as its words.
pub fn live_paths() -> Vec<Vec<&'static str>> {
    rows()
        .filter(|r| r.1 == "live")
        .map(|r| r.0.split(' ').collect())
        .collect()
}

/// The live root names, in file order.
pub fn live_roots() -> Vec<&'static str> {
    rows()
        .filter(|r| r.1 == "live" && !r.0.contains(' '))
        .map(|r| r.0)
        .collect()
}

/// The live root rows as (name, note), in file order: the root menu.
pub fn live_root_rows() -> Vec<(&'static str, &'static str)> {
    rows()
        .filter(|r| r.1 == "live" && !r.0.contains(' '))
        .map(|r| (r.0, r.3))
        .collect()
}

/// The retired root rows as (name, where it went), in file order.
pub fn retired_root_rows() -> Vec<(&'static str, &'static str)> {
    rows()
        .filter(|r| r.1 == "retired" && !r.0.contains(' '))
        .map(|r| (r.0, if r.2 == "-" { r.3 } else { r.2 }))
        .collect()
}

/// The note for a live path, when the tsv lists it. The generic help arm
/// (tsv_help) prints it as the row's usage line.
pub fn note_for(path: &[&str]) -> Option<&'static str> {
    let path = path.join(" ");
    rows()
        .filter(|r| r.1 == "live")
        .find(|r| r.0 == path)
        .map(|r| r.3)
}

/// The old spellings that still run, as (old, new).
pub fn moved_rows() -> Vec<(&'static str, &'static str)> {
    rows()
        .filter(|r| r.1 == "moved")
        .map(|r| (r.0, r.2))
        .collect()
}

/// Where the command starts: a leading global `-J` or `--json` is skipped.
fn command_at(args: &[OsString]) -> usize {
    args.iter()
        .take_while(|arg| *arg == "-J" || *arg == "--json")
        .count()
}

/// The moved row that is the longest prefix of `args`, as its words.
fn moved_prefix(args: &[OsString]) -> Option<(&'static str, String)> {
    let starts = |path: &str| {
        path.split(' ')
            .enumerate()
            .all(|(i, word)| args.get(i).is_some_and(|arg| arg == word))
    };
    moved_rows()
        .into_iter()
        .filter(|(path, _)| starts(path))
        .max_by_key(|(path, _)| path.split(' ').count())
        .map(|(old, new)| (old, new.to_string()))
}

/// `backlog <group> <action>` and the one-word command it runs.
fn grouped_backlog(args: &[OsString]) -> Option<(String, String)> {
    let [root, group, action, ..] = args else {
        return None;
    };
    let (group, action) = (group.to_str()?, action.to_str()?);
    if root != "backlog" {
        return None;
    }
    let command = fno_agent::backlog::commands::resolve(group, action)?;
    let one_word = format!("backlog {command}");
    // The decision commands left the group, so the first move is the last.
    let new = moved_rows()
        .into_iter()
        .find(|(old, _)| *old == one_word)
        .map_or(one_word, |(_, new)| new.to_string());
    Some((format!("backlog {group} {action}"), new))
}

/// Rewrite an old spelling at the front of `args` to the live one, and name
/// both. A row can uncover the next (`agents mail`), so the table is read
/// until no row matches; the backlog groups are one step after it.
pub fn rewrite_old(args: &mut Vec<OsString>) -> Option<Moved> {
    let at = command_at(args);
    let mut moved: Option<Moved> = None;
    let mut step = |args: &mut Vec<OsString>, old: &str, new: &str| {
        let words = new.split(' ').map(OsString::from);
        args.splice(at..at + old.split(' ').count(), words);
        let next = Moved::new(format!("fno {old}"), format!("fno {new}"));
        moved = Some(match moved.take() {
            Some(first) => first.then(next),
            None => next,
        });
    };
    while let Some((old, new)) = moved_prefix(args.get(at..).unwrap_or_default()) {
        step(args, old, &new);
    }
    if let Some((old, new)) = grouped_backlog(args.get(at..).unwrap_or_default()) {
        step(args, &old, &new);
    }
    moved
}

/// The word the doors below route the `agent` root on.
pub const LEGACY_AGENT_ROOT: &str = "agents";

/// Rewrite a leading `agent` (or `help agent`) to the routing word the doors
/// below match, `agents`. A leading `-J` is skipped, as `root_refusal` does.
pub fn route_agent_root(args: &mut [OsString]) {
    let at = command_at(args);
    let at = if args.get(at).is_some_and(|a| a == "help") {
        at + 1
    } else {
        at
    };
    if let Some(word) = args.get_mut(at).filter(|a| *a == "agent") {
        *word = OsString::from(LEGACY_AGENT_ROOT);
    }
}

/// The one stderr line for a root word the front door does not answer, or
/// None when the word is live. A flag is not a name, so it passes; the global
/// `-J` is skipped first, so it cannot carry a retired word past the check.
pub fn root_refusal(args: &[OsString]) -> Option<String> {
    let at = command_at(args);
    let word = args.get(at)?.to_string_lossy();
    if word.starts_with('-') {
        return None;
    }
    // A retired leaf with its own new home outranks its root's row.
    let leaf = args
        .get(at + 1)
        .map(|w| format!("{word} {}", w.to_string_lossy()));
    let row = rows()
        .find(|r| r.1 != "live" && Some(r.0) == leaf.as_deref())
        .or_else(|| rows().find(|r| r.0 == word));
    Some(match row {
        Some((_, "live" | "moved", _, _)) => return None,
        Some((_, "retired", "-", note)) => format!("fno {word} was removed: {note}"),
        Some((path, "retired", new, _)) => format!("fno {path} is now fno {new}"),
        Some(_) => unreachable!("validated name state"),
        None => format!(
            "fno: no command `{word}`. Commands: {}. Run fno --help.",
            live_roots().join(", ")
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(words: &[&str]) -> Option<String> {
        root_refusal(&words.iter().map(OsString::from).collect::<Vec<_>>())
    }

    #[test]
    fn command_names_refuse_retired_and_unknown_root_words() {
        // The root holds thirteen live names (d-dae52645), and each passes.
        assert_eq!(live_roots().len(), 13, "{:?}", live_roots());
        assert!(live_roots().iter().all(|w| refusal(&[w, "x"]).is_none()));
        assert!(refusal(&[]).is_none() && refusal(&["--session", "work"]).is_none());
        // A retired word names its new spelling; a removed one says why;
        // an unlisted one names the live roots.
        let review = refusal(&["review", "lane"]);
        assert_eq!(review.as_deref(), Some("fno review is now fno do review"));
        assert!(refusal(&["codemap"]).unwrap().contains("was removed"));
        assert!(refusal(&["-J", "claim", "status"]).is_some());
        let leaf = refusal(&["decide", "list"]);
        assert_eq!(
            leaf.as_deref(),
            Some("fno decide list is now fno inbox decisions")
        );
        assert!(refusal(&["frobnicate"])
            .unwrap()
            .contains("Commands: agent,"));
        // The old plural root still answers, and is not listed.
        assert!(refusal(&["agents", "list"]).is_none());
        assert!(!live_roots().contains(&"agents"));
        let mut argv: Vec<OsString> = ["-J", "agent", "list"].iter().map(Into::into).collect();
        route_agent_root(&mut argv);
        assert_eq!(argv.get(1).and_then(|a| a.to_str()), Some("agents"));
        let mut argv: Vec<OsString> = ["help", "agent"].iter().map(Into::into).collect();
        route_agent_root(&mut argv);
        assert_eq!(argv.get(1).and_then(|a| a.to_str()), Some("agents"));
        // An old spelling is rewritten in place and named once, however many
        // rows it crosses; a live one is left alone.
        for (typed, runs, notice) in [
            (
                "-J config accounts window --warn-seconds 30",
                "-J config accounts usage --window --warn-seconds 30",
                Some("fno config accounts window is now fno config accounts usage --window"),
            ),
            (
                "agents mail dnd 1h",
                "mail admin hold 1h",
                Some("fno agents mail dnd is now fno mail admin hold"),
            ),
            (
                "backlog move done x-1",
                "backlog done x-1",
                Some("fno backlog move done is now fno backlog done"),
            ),
            (
                "agent backlog admin decide s",
                "inbox decide s",
                Some("fno agent backlog admin decide is now fno inbox decide"),
            ),
            ("backlog get x-1", "backlog get x-1", None),
        ] {
            let mut argv: Vec<OsString> = typed.split(' ').map(Into::into).collect();
            let line = rewrite_old(&mut argv).map(|moved| moved.line());
            assert_eq!(
                argv,
                runs.split(' ').map(OsString::from).collect::<Vec<_>>()
            );
            assert_eq!(line.is_some(), notice.is_some(), "{typed}");
            assert!(
                line.unwrap_or_default()
                    .starts_with(notice.unwrap_or_default()),
                "{typed}"
            );
        }
        // Every retired root points under a live root, or at a flag.
        for (path, _, new, _) in
            rows().filter(|r| r.1 == "retired" && !r.0.contains(' ') && r.2 != "-")
        {
            let head = new.split(' ').next().unwrap();
            assert!(
                head.starts_with('-') || live_roots().contains(&head),
                "{path} -> {new}"
            );
        }
    }
}
