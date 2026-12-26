//! Which directory do this row's changes live in?
//!
//! A commit in the wrong directory lands on the wrong branch, so every doubt
//! is a refusal. No one record answers: a Claude worker that moved into a
//! worktree keeps its launch directory in the registry, a viewer pane sits
//! where its attach client started, and a codex row's pid is the shared app
//! server.

use super::{Core, ServerMsg, TabId};
use crate::agents_view::RegistryAgent;
use crate::harness::Harness;

/// How far back from a transcript's end the last directory is looked for.
const TRANSCRIPT_TAIL: u64 = 256 * 1024;

#[derive(Debug, PartialEq, Eq)]
enum Source {
    At(String),
    /// A Claude session with no live process: its transcript's last directory.
    Transcript {
        name: String,
        session: String,
    },
}

/// The one field a transcript line is read for.
#[derive(serde::Deserialize)]
struct Line {
    cwd: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Refused {
    NoFocus,
    PaneGone,
    AgentList,
    /// The portal's viewer left its session; the words say which.
    Left(String),
    Shared(String),
    NoRow(String),
    Unknown(String),
    NotRecorded,
    TreeGone(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::NoFocus => f.write_str("no pane is focused"),
            Refused::PaneGone => f.write_str("that pane is gone"),
            Refused::AgentList => f.write_str("this pane shows the agent list, not one agent"),
            Refused::Left(words) => f.write_str(words),
            Refused::Shared(name) => write!(
                f,
                "more than one row goes by {name}: focus its pane and press the key there"
            ),
            Refused::NoRow(name) => write!(f, "no row goes by {name} any more"),
            Refused::Unknown(name) => write!(f, "cannot tell which directory {name} works in"),
            Refused::NotRecorded => f.write_str("no worktree is recorded for this row"),
            Refused::TreeGone(dir) => write!(f, "the worktree is gone: {dir}"),
        }
    }
}

/// Where a row's agent works, for a row whose process is not a pane's child.
fn row_source(row: &RegistryAgent) -> Result<Source, Refused> {
    if row.harness.as_deref().map(Harness::parse) != Some(Harness::Claude) {
        return Ok(Source::At(row.cwd.clone()));
    }
    let pid = row.pid.filter(|_| !row.exited);
    if let Some(dir) = pid
        .and_then(|pid| u32::try_from(pid).ok())
        .and_then(crate::pane_cwd::live)
    {
        return Ok(Source::At(dir));
    }
    let session = row
        .claude_session_uuid
        .as_ref()
        .or(row.harness_session_id.as_ref())
        .ok_or_else(|| Refused::Unknown(row.name.clone()))?;
    Ok(Source::Transcript {
        name: row.name.clone(),
        session: session.clone(),
    })
}

fn last_cwd(transcript: &str) -> Option<String> {
    transcript
        .lines()
        .rev()
        .find_map(|l| serde_json::from_str::<Line>(l).ok()?.cwd)
}

fn resolve(source: Source) -> Result<String, Refused> {
    let dir = match source {
        Source::At(dir) => dir,
        Source::Transcript { name, session } => {
            crate::transcript_tail::find_transcripts(&[session.as_str()])
                .get(&session)
                .and_then(|path| crate::transcript_tail::read_tail(path, TRANSCRIPT_TAIL))
                .and_then(|tail| last_cwd(&tail))
                .ok_or(Refused::Unknown(name))?
        }
    };
    let path = std::path::Path::new(&dir);
    match (path.is_absolute(), path.is_dir()) {
        (false, _) => Err(Refused::NotRecorded),
        (true, false) => Err(Refused::TreeGone(dir)),
        (true, true) => Ok(dir),
    }
}

impl Core {
    /// Answer [`crate::proto::Command::ChangesDir`] to the asking client only.
    pub(super) fn changes_dir(
        &self,
        client_id: u64,
        view: (u64, TabId),
        agent: Option<String>,
        pane: Option<u64>,
        seq: u64,
    ) {
        let Some(client) = self.clients.iter().find(|c| c.id == client_id) else {
            return;
        };
        let source = self.changes_source(view, agent.as_deref(), pane);
        let (tx, notify) = (client.reliable_tx.clone(), client.notify.clone());
        let answer = move |found: Result<String, Refused>| {
            let (dir, why) = match found {
                Ok(dir) => (Some(dir), String::new()),
                Err(why) => (None, why.to_string()),
            };
            let reply = ServerMsg::ChangesDir {
                seq,
                agent,
                dir,
                why,
            };
            if tx.try_send(reply).is_err() {
                crate::mux_log!(error; "fno mux: client {client_id} missed its changes answer");
            }
            notify.notify_one();
        };
        match source {
            // The transcript walk reads every project directory.
            Ok(source @ Source::Transcript { .. }) => {
                std::thread::spawn(move || answer(resolve(source)));
            }
            found => answer(found.and_then(resolve)),
        }
    }

    /// A pinned pane wins, because it separates two rows that share a name.
    /// Both absent is the key: the focused pane.
    fn changes_source(
        &self,
        view: (u64, TabId),
        agent: Option<&str>,
        pane: Option<u64>,
    ) -> Result<Source, Refused> {
        let pinned = pane.filter(|p| self.panes.contains_key(p));
        let Some(name) = agent.filter(|_| pinned.is_none()) else {
            let focus = || self.viewed_tab(view).map(|t| t.focus);
            return self.pane_source(pinned.or_else(focus).ok_or(Refused::NoFocus)?);
        };
        let mut hits = self.agents.iter().filter(|a| a.name == name);
        match (hits.next(), hits.next()) {
            (Some(row), None) => row_source(row),
            (Some(_), Some(_)) => Err(Refused::Shared(name.into())),
            _ => Err(Refused::NoRow(name.into())),
        }
    }

    fn pane_source(&self, pane: u64) -> Result<Source, Refused> {
        let entry = self.panes.get(&pane).ok_or(Refused::PaneGone)?;
        let argv = self.child_argv(pane);
        if argv
            .as_deref()
            .is_some_and(crate::pane_argv::shows_agent_view)
        {
            return Err(Refused::AgentList);
        }
        // A viewer's own directory says nothing about the session it shows.
        let shown = crate::thread_viewer::row_for_pane(&self.portals, pane, &self.agents)
            .or_else(|| self.attached_row(argv.as_deref()?));
        if let Some(row) = shown {
            return match self.portal_seat_refusal(pane, &self.agents, argv.clone()) {
                Some(left) => Err(Refused::Left(left)),
                None => row_source(row),
            };
        }
        // A viewer whose session has no row: the directory is not the agent's.
        let seat = self.portals.values().any(|portal| portal.seat == pane);
        if seat || argv.is_some_and(|argv| argv.iter().any(|arg| arg == "attach")) {
            return Err(Refused::Unknown("this pane's agent".into()));
        }
        Ok(Source::At(crate::pane_cwd::live_or_spawn(
            entry.pty.child_pid(),
            &entry.cwd,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{bg_row, seen_test_core};
    use super::*;
    use crate::proto::Command;

    fn ask(
        core: &mut Core,
        client: u64,
        rx: &mut tokio::sync::mpsc::Receiver<ServerMsg>,
        agent: &str,
        pane: Option<u64>,
    ) -> (Option<String>, String) {
        while rx.try_recv().is_ok() {}
        let agent = Some(agent.to_string());
        core.command(
            client,
            Command::ChangesDir {
                agent,
                pane,
                seq: 7,
            },
        );
        match rx.try_recv().expect("an answer") {
            ServerMsg::ChangesDir {
                seq: 7, dir, why, ..
            } => (dir, why),
            other => panic!("expected the directory, got {other:?}"),
        }
    }

    #[test]
    fn a_row_resolves_to_its_own_worktree_or_refuses() {
        let (mut core, client, p1, _p2, mut rx) = seen_test_core();
        let tree = tempfile::tempdir().unwrap();
        let at = tree.path().to_str().unwrap().to_string();
        let mut moved = bg_row("moved", "/", None);
        moved.harness = Some("claude".into());
        moved.pid = Some(u64::from(std::process::id()));
        let mut lost = bg_row("lost", "/", None);
        lost.harness = Some("claude".into());
        core.agents = vec![
            bg_row("done", &at, None),
            bg_row("twin", &at, None),
            bg_row("twin", "/", None),
            bg_row("dot", ".", None),
            bg_row("gone", "/no/such/worktree", None),
            moved,
            lost,
        ];
        let mut ask = |agent, pane| ask(&mut core, client, &mut rx, agent, pane);
        assert_eq!(ask("done", None).0, Some(at));
        // The live process outranks the launch directory the row records.
        let live = ask("moved", None).0.unwrap();
        let here = std::env::current_dir().unwrap();
        assert_eq!(
            std::fs::canonicalize(live).unwrap(),
            std::fs::canonicalize(here).unwrap()
        );
        for (row, why) in [
            ("twin", "more than one row"),
            ("nobody", "no row goes by"),
            ("dot", "no worktree is recorded"),
            ("gone", "the worktree is gone: /no/such/worktree"),
            ("lost", "cannot tell which directory"),
        ] {
            let (dir, said) = ask(row, None);
            assert_eq!(dir, None, "{row}");
            assert!(said.contains(why), "{row}: {said}");
        }
        // A pinned pane settles a shared name.
        let (_, said) = ask("twin", Some(p1));
        assert!(!said.contains("more than one"), "{said}");
    }

    #[test]
    fn an_older_client_is_told_to_update() {
        let (mut core, client, _p1, _p2, mut rx) = seen_test_core();
        let panes = core.panes.len();
        let agent = None;
        core.command(client, Command::ToggleDiffPane { agent, pane: None });
        let said = super::super::tests::drain_notices(&mut rx);
        assert!(said.iter().any(|t| t.contains("update fno")), "{said:?}");
        assert_eq!(core.panes.len(), panes, "no pane opens");
    }

    #[test]
    fn the_last_directory_in_a_transcript_wins() {
        let text = "{\"cwd\":\"/a\"}\n{\"cwd\":\"/b\"}\n{\"type\":\"x\"}\nnot json";
        assert_eq!(last_cwd(text).as_deref(), Some("/b"));
        assert_eq!(last_cwd("{}"), None);
    }
}
