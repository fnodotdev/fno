//! The names the `fno` front door answers, read from `command-names.tsv`.
//!
//! The front door asks [`root_refusal`] before any classifier runs, and
//! `fno doctor lint menu-caps` counts [`live_paths`]. One table feeds both,
//! so a root name cannot answer without being counted.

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

pub fn moved_rows() -> Vec<(&'static str, &'static str)> {
    rows()
        .filter(|r| r.1 == "moved")
        .map(|r| (r.0, r.2))
        .collect()
}

pub fn rewrite_moved(args: &mut Vec<std::ffi::OsString>) -> Option<String> {
    let at = args
        .iter()
        .take_while(|arg| *arg == "-J" || *arg == "--json")
        .count();
    let (old, new) = moved_rows()
        .into_iter()
        .filter(|(path, _)| {
            path.split_whitespace()
                .enumerate()
                .all(|(i, word)| args.get(at + i).is_some_and(|arg| arg == word))
        })
        .max_by_key(|(path, _)| path.split_whitespace().count())?;
    args.splice(
        at..at + old.split_whitespace().count(),
        new.split_whitespace().map(std::ffi::OsString::from),
    );
    Some(format!(
        "fno {old} is now fno {new}; the old spelling goes after one release."
    ))
}

/// The old plural root. It answers as a hidden alias of `agent` for one
/// release, and it stays the word the doors below route on.
pub const LEGACY_AGENT_ROOT: &str = "agents";

/// Rewrite a leading `agent` (or `help agent`) to the routing word the doors
/// below match, `agents`. A leading `-J` is skipped, as `root_refusal` does.
pub fn route_agent_root(args: &mut [std::ffi::OsString]) {
    let at = args
        .iter()
        .take_while(|a| *a == "-J" || *a == "--json")
        .count();
    let at = if args.get(at).is_some_and(|a| a == "help") {
        at + 1
    } else {
        at
    };
    if let Some(word) = args.get_mut(at).filter(|a| *a == "agent") {
        *word = std::ffi::OsString::from(LEGACY_AGENT_ROOT);
    }
}

/// The one stderr line for a root word the front door does not answer, or
/// None when the word is live. A flag is not a name, so it passes; the global
/// `-J` is skipped first, so it cannot carry a retired word past the check.
pub fn root_refusal(args: &[std::ffi::OsString]) -> Option<String> {
    let at = args
        .iter()
        .take_while(|a| *a == "-J" || *a == "--json")
        .count();
    let word = args.get(at)?.to_string_lossy();
    if word.starts_with('-') || word == LEGACY_AGENT_ROOT {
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
        root_refusal(
            &words
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>(),
        )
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
            Some("fno decide list is now fno backlog decisions")
        );
        assert!(refusal(&["frobnicate"])
            .unwrap()
            .contains("Commands: agent,"));
        // The old plural root answers, unlisted, for one release.
        assert!(refusal(&["agents", "list"]).is_none());
        assert!(!live_roots().contains(&"agents"));
        let mut argv: Vec<std::ffi::OsString> =
            ["-J", "agent", "list"].iter().map(Into::into).collect();
        route_agent_root(&mut argv);
        assert_eq!(argv.get(1).and_then(|a| a.to_str()), Some("agents"));
        let mut argv: Vec<std::ffi::OsString> = ["help", "agent"].iter().map(Into::into).collect();
        route_agent_root(&mut argv);
        assert_eq!(argv.get(1).and_then(|a| a.to_str()), Some("agents"));
        let mut moved = ["-J", "config", "accounts", "window", "--warn-seconds", "30"]
            .map(std::ffi::OsString::from)
            .to_vec();
        assert!(rewrite_moved(&mut moved)
            .unwrap()
            .contains("is now fno config accounts usage --window"));
        assert_eq!(
            moved,
            [
                "-J",
                "config",
                "accounts",
                "usage",
                "--window",
                "--warn-seconds",
                "30"
            ]
            .map(std::ffi::OsString::from)
        );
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
