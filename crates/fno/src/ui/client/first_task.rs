//! The first-task tip: while this machine has no work, the status row names
//! the next step in place of the folder. It takes no key and adds no row.

use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::View;
use crate::proto::{AgentRow, BacklogCard};
use crate::setup::first_step::{self, StartAgent};

/// How often the stores are read again while the tip is up. A Layout carries
/// no card for a new idea, so it alone cannot show the first task.
const RECHECK: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub(super) struct Tip {
    agent: StartAgent,
    /// Target only starts inside a git project.
    in_repo: bool,
    /// When a read of the stores last started.
    checked: Instant,
    /// Set by a read, off the event loop, that found work.
    found: Arc<AtomicBool>,
}

impl Tip {
    /// The `--view first-task` shot: the agent the shot's world names, else
    /// Claude Code.
    pub(super) fn shot() -> Self {
        let demo = Self::demo();
        Tip {
            agent: first_step::wired_agent().unwrap_or(demo.agent),
            ..demo
        }
    }

    /// A Claude Code tip in a git project, whatever the machine holds.
    pub(super) fn demo() -> Self {
        Tip {
            agent: first_step::CLAUDE,
            in_repo: true,
            checked: Instant::now(),
            found: Arc::default(),
        }
    }

    /// The longest form that fits `room` columns whole, or nothing.
    fn fit(&self, room: usize) -> Option<String> {
        let StartAgent { program, sigil } = self.agent;
        let forms = if self.in_repo {
            [
                format!(
                    "Next: run {program} here, then type {sigil}fno:target with one small task"
                ),
                format!("Next: run {program}, then type {sigil}fno:target"),
            ]
        } else {
            [
                format!("Next: open fno in your project folder, then run {program}"),
                "Next: open fno in your project folder".to_string(),
            ]
        };
        forms.into_iter().find(|form| form.chars().count() <= room)
    }
}

/// The tip for an attaching client. Work is asked first, so an existing user
/// stops at one query. An unreadable store shows nothing. The first Layout
/// sets the folder form.
pub(super) fn at_attach() -> Option<Tip> {
    if crate::backlog_view::external_backend_selected() {
        return None;
    }
    if machine_work()? {
        return None;
    }
    let agent = first_step::wired_agent()?;
    Some(Tip {
        agent,
        in_repo: true,
        checked: Instant::now(),
        found: Arc::default(),
    })
}

/// [`stored_work`] over this machine's graph and registry.
fn machine_work() -> Option<bool> {
    let db = crate::backlog_view::graph_path().with_extension("db");
    stored_work(&db, crate::agents_view::registry_text)
}

/// Whether the machine holds a backlog node or a registered agent. `None`
/// when either store cannot be read.
fn stored_work(db: &Path, registry: impl FnOnce() -> std::io::Result<String>) -> Option<bool> {
    if has_node(db)? {
        return Some(true);
    }
    has_registry_row(registry())
}

fn has_node(db: &Path) -> Option<bool> {
    let read = crate::store_conn::with_read(db, |conn| -> rusqlite::Result<bool> {
        let table: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='nodes')",
            [],
            |row| row.get(0),
        )?;
        if !table {
            return Ok(false);
        }
        conn.query_row("SELECT EXISTS(SELECT 1 FROM nodes)", [], |row| row.get(0))
    });
    match read {
        Ok(answer) => answer.ok(),
        Err(error) if error.kind() == ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

fn has_registry_row(text: std::io::Result<String>) -> Option<bool> {
    #[derive(serde::Deserialize)]
    struct Registry {
        #[serde(default, alias = "entries")]
        agents: Vec<serde::de::IgnoredAny>,
    }
    match text {
        Ok(text) => serde_json::from_str::<Registry>(&text)
            .ok()
            .map(|registry| !registry.agents.is_empty()),
        Err(error) if error.kind() == ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

/// Work a Layout carries: a backlog card, a row on a node, or an agent fno
/// runs. A bare shell pane and a session fno only observes are not work.
fn has_work(agents: &[AgentRow], backlog: &[BacklogCard]) -> bool {
    !backlog.is_empty()
        || agents
            .iter()
            .any(|a| a.node.is_some() || (a.harness.is_some() && !a.external))
}

impl View {
    /// Follow a Layout: drop the tip for good once it shows work, else read
    /// the form from the active workspace's folder, where the shell is.
    pub(super) fn sync_first_task(&mut self) {
        if has_work(&self.layout.agents, &self.backlog) {
            self.first_task = None;
        }
        let Some(tip) = self.first_task.as_mut() else {
            return;
        };
        let active = self.layout.active_squad;
        if let Some(squad) = self.layout.squads.iter().find(|s| s.id == active) {
            let root = crate::digest_overlay::repo_root_from(Path::new(&squad.canonical_cwd));
            tip.in_repo = root.join(".git").exists();
        }
    }

    /// When the run loop wakes to read the stores again.
    pub(super) fn first_task_deadline(&self) -> Option<Instant> {
        self.first_task.as_ref().map(|tip| tip.checked + RECHECK)
    }

    /// Read the stores again once [`RECHECK`] has passed, and drop the tip
    /// when a read found work. With no tip nothing is read.
    pub(super) fn recheck_first_task(&mut self) {
        self.recheck_first_task_with(machine_work);
    }

    /// The read runs on a blocking thread, so a locked store never stalls a
    /// key press. An unreadable store leaves the tip as it is.
    fn recheck_first_task_with(&mut self, read: impl FnOnce() -> Option<bool> + Send + 'static) {
        let Some(tip) = self.first_task.as_mut() else {
            return;
        };
        if tip.found.load(Ordering::Relaxed) {
            self.first_task = None;
            return;
        }
        if tip.checked.elapsed() < RECHECK {
            return;
        }
        tip.checked = Instant::now();
        let found = Arc::clone(&tip.found);
        tokio::task::spawn_blocking(move || {
            if read() == Some(true) {
                found.store(true, Ordering::Relaxed);
            }
        });
    }

    /// The status-row cell that replaces the folder, fitted to the room after
    /// `used` columns, leaving the scroll offset and the meter their places.
    pub(super) fn first_task_cell(&self, used: usize, cols: usize) -> Option<String> {
        let tip = self.first_task.as_ref()?;
        let mut after = 0;
        if let Some(frame) = self.frames.get(&self.layout.focus) {
            if frame.scroll_offset != 0 {
                after += format!("[+{}] ", frame.scroll_offset).chars().count();
            }
        }
        if self.resource_meter_on {
            let meter = self
                .resource_meter_text
                .as_deref()
                .unwrap_or("meter: sensor unavailable");
            after += meter.chars().count() + 3;
        }
        // One more column when something follows, for the space between them.
        let gap = usize::from(after > 0);
        let text = tip.fit(cols.saturating_sub(used + 2 + after + gap))?;
        Some(format!("│ {text} "))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::two_pane_view;
    use super::super::LayoutView;
    use super::*;
    use crate::proto::{cell_flags, Cell};

    /// The painted status row at `cols`, and whether every cell of the tip is bold.
    fn status_row(view: &mut View, cols: u16) -> (String, bool) {
        view.term = (30, cols);
        let width = usize::from(cols);
        let mut cells = vec![Cell::default(); 30 * width];
        view.draw_bottom_row(&mut cells, 30, width);
        let row = cells.split_off(29 * width);
        let text: String = row.iter().map(|cell| cell.c).collect();
        let bold = row
            .iter()
            .skip(text.chars().take_while(|c| *c != '│').count())
            .take_while(|cell| cell.c != '?')
            .filter(|cell| cell.c != ' ')
            .all(|cell| cell.flags == cell_flags::BOLD);
        (text, bold)
    }

    fn layout_with(row: AgentRow) -> LayoutView {
        LayoutView {
            agents: vec![row],
            ..LayoutView::default()
        }
    }

    #[test]
    fn the_tip_fits_the_row_and_leaves_once_fno_runs_an_agent() {
        let mut view = two_pane_view();
        view.layout.squads.truncate(1);
        view.first_task = Some(Tip::demo());

        let (row, bold) = status_row(&mut view, 80);
        assert!(row.contains("Next: run claude here, then type /fno:target with one small task"));
        assert!(bold);
        let (row, bold) = status_row(&mut view, 48);
        assert!(row.contains("Next: run claude, then type /fno:target "));
        assert!(bold);
        let (row, _) = status_row(&mut view, 30);
        assert!(!row.contains("Next:"));
        assert!(row.contains("/code/footnote"));

        let pane = AgentRow {
            pane_id: Some(10),
            ..Default::default()
        };
        view.apply_layout(layout_with(pane), Vec::new(), None, Vec::new());
        assert!(view.first_task.is_some(), "a bare pane is not work");
        let observed = AgentRow {
            harness: Some("claude".into()),
            external: true,
            ..Default::default()
        };
        view.apply_layout(layout_with(observed), Vec::new(), None, Vec::new());
        assert!(view.first_task.is_some(), "an external row is not work");
        let registered = AgentRow {
            harness: Some("claude".into()),
            ..Default::default()
        };
        view.apply_layout(layout_with(registered), Vec::new(), None, Vec::new());
        assert!(view.first_task.is_none());
    }

    #[tokio::test]
    async fn stored_work_reads_nodes_then_the_registry_and_drops_the_tip_on_a_new_node() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("graph.db");
        let none = || Err(std::io::Error::from(ErrorKind::NotFound));
        assert_eq!(stored_work(&db, none), Some(false));

        let store = rusqlite::Connection::open(&db).unwrap();
        store.execute_batch("CREATE TABLE nodes (id TEXT)").unwrap();
        let empty = || Ok(r#"{"agents":[]}"#.to_string());
        assert_eq!(stored_work(&db, empty), Some(false));
        let one = || Ok(r#"{"agents":[{"name":"worker"}]}"#.to_string());
        assert_eq!(stored_work(&db, one), Some(true));
        // A node added after attach reaches no Layout card, so the re-read
        // drops the tip.
        let mut view = two_pane_view();
        view.first_task = Some(Tip {
            checked: Instant::now().checked_sub(RECHECK).unwrap(),
            ..Tip::demo()
        });
        store
            .execute_batch("INSERT INTO nodes VALUES ('x-1')")
            .unwrap();
        assert_eq!(stored_work(&db, none), Some(true));
        for _ in 0..200 {
            let at = db.clone();
            view.recheck_first_task_with(move || stored_work(&at, none));
            if view.first_task.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(view.first_task.is_none());

        let garbage = dir.path().join("garbage.db");
        std::fs::write(&garbage, [b'x'; 200]).unwrap();
        assert_eq!(stored_work(&garbage, none), None);
    }
}
