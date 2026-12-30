//! What a harness's turn-end marker says about a pane, and which of those
//! Done readings the operator has already seen.

use super::{AgentBadge, Core};

impl Core {
    /// The Done a pane's own turn marker reports, for a pane no report covers.
    pub(super) fn turn_badge(&self, pid: u64) -> Option<AgentBadge> {
        self.panes
            .get(&pid)
            .is_some_and(|e| e.vt.turn_done())
            .then_some(AgentBadge::Done)
    }

    /// A pane with no registry row takes its Done from the turn marker alone,
    /// so its unseen bit re-arms here once the marker no longer says Done.
    pub(super) fn evict_unseen_bare(&mut self) {
        for (pid, e) in &self.panes {
            let has_row = self.agents.iter().any(|a| {
                a.mux
                    .as_ref()
                    .is_some_and(|(sess, pane)| sess == &self.session_name && pane == pid)
            });
            if !has_row && !e.vt.turn_done() {
                self.seen.remove(pid);
            }
        }
    }

    /// The insert half of the seen set: a one-shot side effect of
    /// an actual focus action (`Command::FocusPane`; hover-focus settles to
    /// a client-side `FocusPane`, so it rides this for free), never a
    /// per-pass level check - AC2-EDGE requires that parking on a pane while
    /// it is `Working` never marks a later `Done` seen, only a fresh focus
    /// action does. `Command::AttachAgent`'s reconcile-focus arm now
    /// calls this too: a second attach onto an already-mapped `Done` pane is a
    /// focus, so it clears unseen like FocusPane; the spawn arm mints a
    /// brand-new pane_id that can't already be `Done`, a no-op. A no-op
    /// when `pid`'s current badge isn't `Done`.
    pub(super) fn mark_seen_if_done(&mut self, pid: u64) {
        // Read `self.agents` directly rather than `self.agent_rows()`: the
        // latter allocates + clones the full registry for a check that only
        // needs this one pane's badge (gemini review).
        let row = self.agents.iter().find(|a| {
            a.mux
                .as_ref()
                .is_some_and(|(sess, pane)| sess == &self.session_name && *pane == pid)
        });
        let done = match row {
            Some(a) => {
                !a.exited && a.badge.or_else(|| self.turn_badge(pid)) == Some(AgentBadge::Done)
            }
            None => self.turn_badge(pid).is_some(),
        };
        if done && self.panes.contains_key(&pid) {
            self.seen.insert(pid);
        }
    }
}
