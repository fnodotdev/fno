//! Template-tab restore (US8) and the shell a `ShellAt` slot spawns.

use super::*;

impl Core {
    /// Rebuild squad `sid`'s template-managed tabs from their stored specs (US8),
    /// returning how many tabs were created. Each spec gets a fresh named tab
    /// addressed by id (so a member tab of the same name never makes the target
    /// ambiguous), then a re-apply that pulls the restored members' panes into
    /// the template topology and empties their member tabs. Per-tab failure is a
    /// notice, never a crash (restore isolation).
    pub(super) fn restore_template_tabs(
        &mut self,
        sid: u64,
        specs: &[crate::squad_store::StoredTabSpec],
    ) -> usize {
        let mut created = 0;
        for st in specs {
            let tid = match self.create_tab_in(sid, Some(st.tab_name.clone())) {
                Ok(t) => t,
                Err((_, e)) => {
                    self.notice_all(format!("restore: template tab {}: {e}", st.tab_name));
                    continue;
                }
            };
            created += 1;
            if let Err((_, e)) = self.apply_spec(sid, &TabSel::Id(tid), &st.spec, false) {
                self.notice_all(format!("restore: template apply {}: {e}", st.tab_name));
            }
        }
        created
    }

    /// Drain queued US8 template restores, called on every AgentRows
    /// tick. A pending restore applies once every fno slot resolves (so live
    /// sessions bind rather than restore as shells), or after
    /// [`MAX_RESTORE_ATTEMPTS`] ticks (degrading unresolved slots to shells). On
    /// apply it removes the zero-live-member fallback tab it superseded.
    pub(super) fn drain_template_restores(&mut self) {
        if self.pending_template_restores.is_empty() {
            return;
        }
        let mut keep = Vec::new();
        for mut pr in std::mem::take(&mut self.pending_template_restores) {
            pr.attempts += 1;
            let all_resolve = pr.specs.iter().all(|st| {
                st.spec.slots.iter().all(|s| match s {
                    SlotBinding::Fno(id) => self.resolve_local_pane(id).is_some(),
                    SlotBinding::Shell | SlotBinding::ShellAt { .. } => true,
                })
            });
            if !all_resolve && pr.attempts < MAX_RESTORE_ATTEMPTS {
                keep.push(pr);
                continue;
            }
            let created = self.restore_template_tabs(pr.sid, &pr.specs);
            if created > 0 {
                if let Some(tid) = pr.fallback_tid {
                    self.remove_fallback_tab(pr.sid, tid);
                }
            }
        }
        self.pending_template_restores = keep;
        self.push_layout(true);
    }

    /// Remove the zero-live-member fallback shell tab once real template tabs
    /// have landed. No-op if it is the squad's only remaining tab (the
    /// >=1-tab invariant wins) or already gone.
    pub(super) fn remove_fallback_tab(&mut self, sid: u64, tid: TabId) {
        let Some(sq) = self.session.squad(sid) else {
            return;
        };
        if sq.tabs.len() < 2 {
            return;
        }
        let Some(ti) = sq.tabs.iter().position(|t| t.id == tid) else {
            return;
        };
        for p in tree::leaves(&self.session.squad(sid).expect("live").tabs[ti].root) {
            self.reap_pane(p);
        }
        self.session.remove_tab(sid, ti);
        self.sizing.areas.remove(&tid);
        self.reanchor_views();
    }

    /// Spawn the shell a `ShellAt` slot names: in its own cwd (else the squad's
    /// `fallback_cwd`), with `cmd` typed in only when `run_cmds` says this is a
    /// hand-run apply, never a restore replaying a stored spec.
    pub(super) fn spawn_shell_slot(
        &mut self,
        cwd: Option<&str>,
        cmd: Option<&str>,
        fallback_cwd: &str,
        run_cmds: bool,
    ) -> Option<u64> {
        let pane = self
            .spawn_pane(
                vt::DEFAULT_ROWS,
                vt::DEFAULT_COLS,
                cwd.unwrap_or(fallback_cwd),
            )
            .ok()?;
        if let (true, Some(c), Some(e)) = (run_cmds, cmd, self.panes.get(&pane)) {
            if let Err(err) = e.pty.write_input(format!("{c}\n").as_bytes()) {
                e2e_log(format_args!("shell slot command not typed: {err:?}"));
            }
        }
        Some(pane)
    }
}
