//! The registry reader's hand-off to the core: the per-cwd project map and the
//! `CoreMsg::AgentRows` apply step.

use super::*;

/// What a row's cwd says about its project: the canonical repo root, and the
/// id its `.fno/config.toml` declares under `[project]` when it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectRef {
    pub(crate) root: String,
    pub(crate) id: Option<String>,
}

/// Resolve one cwd's project. Runs git and reads one file, so callers keep it
/// off the core loop (the reader's blocking pool).
pub(crate) fn resolve_project(cwd: &str) -> ProjectRef {
    let root = squad::resolve_key(cwd);
    let id = std::fs::read_to_string(Path::new(&root).join(".fno/config.toml"))
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|table| {
            table
                .get("project")?
                .get("id")?
                .as_str()
                .map(|id| id.trim().to_string())
                .filter(|id| !id.is_empty())
        });
    ProjectRef { root, id }
}

impl Core {
    /// A same-session `mux` ref whose pane is in no layout and backs no live
    /// detached pty, on a row the registry reads live with an attach target:
    /// the ref is stale (a daemon relaunch inherits `FNO_PANE`), the session
    /// is not. Such a row is paneless and attachable, so its reach opens the
    /// attach lane instead of refusing on a pane that is gone.
    pub(crate) fn mux_ref_dead_on_attachable(&self, a: &RegistryAgent) -> bool {
        let Some((sess, pane)) = &a.mux else {
            return false;
        };
        sess == &self.session_name
            && !a.exited
            && a.attach_id.is_some()
            && self.session.find_pane(*pane).is_none()
            && !self.panes.get(pane).is_some_and(|e| e.pty.is_child_alive())
            && self.detached_pane_for_agent(a).is_none()
    }

    /// A hand-opened agent that quit leaves its pane to the shell. The pane
    /// is unnamed (a worker's carries its row's name) and still running, so
    /// the exited row's ref no longer names what the pane shows.
    fn mux_ref_left_to_shell(&self, a: &RegistryAgent) -> bool {
        let Some((sess, pane)) = &a.mux else {
            return false;
        };
        a.exited
            && sess == &self.session_name
            && self.panes.get(pane).is_some_and(|e| {
                e.name.is_none() && e.refused_worker.is_none() && e.pty.is_child_alive()
            })
    }

    /// The one door a registry snapshot enters `self.agents` through: a stale
    /// same-session `mux` ref on a live attachable row is cleared here, so
    /// every reader (row build, reach, thread door) sees a paneless row.
    pub(crate) fn set_agent_rows(&mut self, mut rows: Vec<RegistryAgent>) {
        for a in &mut rows {
            if self.mux_ref_dead_on_attachable(a) || self.mux_ref_left_to_shell(a) {
                a.mux = None;
            }
        }
        self.agents = rows;
    }

    /// Name an attached pane whose lookup missed when it was opened: a cold
    /// restore reads only the roster, and a registry-only id misses there.
    fn name_unnamed_attached_panes(&mut self) {
        for (id, pid) in &self.attached {
            let row = self
                .agents
                .iter()
                .find(|a| a.attach_id.as_ref() == Some(id));
            if let (Some(row), Some(entry)) = (row, self.panes.get_mut(pid)) {
                entry.name.get_or_insert_with(|| row.name.clone());
            }
        }
    }

    /// The `CoreMsg::AgentRows` arm body: adopt the fresh row set, repaint the
    /// sideline, and drain what the new registry read unblocks.
    pub(super) fn apply_agent_rows(
        &mut self,
        rows: Vec<RegistryAgent>,
        branches: HashMap<String, String>,
        tails: HashMap<String, String>,
        ctx: HashMap<String, String>,
        read_ok: bool,
    ) -> Flow {
        self.agents_read_ok = read_ok;
        let identity_published = self.worker_identity_published(&rows);
        // Discoverability, once per server lifetime: the
        // first paneless live row to appear with no portal open names
        // the gesture. "Explicit and lazy" must not mean
        // "undiscoverable". A notice is not state - the latch only
        // mutes repetition, it never gates behavior. The
        // notice names both doors, because opening a SECOND portal is
        // the gesture an operator cannot guess from the first.
        if !self.portal_noticed
            && self.portals.is_empty()
            && rows.iter().any(|a| a.mux.is_none() && !a.exited)
        {
            // Latch on DELIVERY, not on the attempt: workers
            // register before an operator attaches in the ordinary
            // daemon startup, so a latch set with no client attached
            // would burn the once-per-lifetime notice on nobody.
            if self.notice_all(
                "thread row present: reach a row (Enter or click) to open portal 0; P opens another portal beside it",
            ) {
                self.portal_noticed = true;
            }
        }
        self.set_agent_rows(rows);
        self.name_unnamed_attached_panes();
        self.branch_by_cwd = branches;
        self.tail_by_session = tails;
        self.ctx_by_session = ctx;
        // Row changes are the journal's change signal: a
        // spawn or removal writes both. Refresh the cached scan here,
        // off the per-push paths that read it.
        self.journal.refresh();
        if identity_published {
            // A registry row can publish after a worker pane was
            // recorded. Force the existing debounce funnel to flush
            // the newly authoritative identity instead of waiting for
            // another topology mutation.
            self.mark_topology_dirty();
        }
        // The debounce flush for topology captures: a drag's
        // events mark dirty without writing; the 1s registry tick is
        // the coalescing timer that turns them into one store write.
        self.bind_named_folders();
        self.flush_topology();
        // The registry just refreshed: a queued template restore
        // whose fno bindings now resolve gets applied here, binding live
        // sessions instead of shells.
        self.drain_template_restores();
        // Rects are unchanged; only the Layout's agent rows moved -
        // push without re-emitting frames (AC1-UI: visible within one
        // layout push; AC2-UI: the read happened off-loop).
        self.push_layout(false);
        Flow::Continue
    }
}
