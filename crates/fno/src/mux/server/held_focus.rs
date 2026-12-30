//! The held-seat focus: before a held placeholder revives its agent, ask the
//! keepers whether one still runs the session, and attach it instead of
//! starting a second writer. Child of `server`; parent items resolve through
//! the glob.

use super::*;
use serde::Deserialize;

/// What the keeper probe found for one held seat, staged for the focus replay.
pub(crate) enum HeldKeeperVerdict {
    /// An adopted pane this server already holds runs the session, unplaced.
    Placed(u64),
    /// A keeper runs the session and was adopted at `id`; not yet registered.
    Adopted {
        id: u64,
        reconciled: bool,
        sock: std::path::PathBuf,
        adoption: crate::pty::KeeperAdoption,
    },
    /// A keeper may run the session and could not be attached: keep the seat.
    Failed(String),
    /// Every socket answered that it does not hold the session.
    NoKeeper,
}

/// Which gesture the keeper probe's verdict replays.
pub(crate) enum KeeperReplay {
    Focus,
    SeatRevive,
}

/// What the verdict did to the seat.
pub(super) enum KeeperOutcome {
    /// The keeper's pane took the seat.
    Attached(u64),
    /// A keeper may run the session: the seat stays, the reason is in it.
    Kept,
    /// No keeper holds the session: the canonical revive may run.
    Revive,
}

/// The whole probe may run this long off the core loop; a keeper still
/// unprobed when it ends makes the answer `Failed`, never `NoKeeper`.
const HELD_PROBE_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Deserialize)]
struct KeeperArgv {
    #[serde(default)]
    argv: Vec<String>,
}

/// How a keeper's argv relates to the held row. The id wins over the name:
/// the same id attaches under any name. The same name with no id in the argv
/// attaches. The same name under another id is a conflict (an agent that ran
/// /clear has a new id while its keeper still carries the old one): neither
/// attach nor revive.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Join {
    Exact,
    NameOnly,
    Conflict,
    No,
}

pub(super) fn adopted_joins(argv: &[String], worker: Option<&str>, session: Option<&str>) -> Join {
    let named = worker.is_some() && agent_self_from_argv(argv).as_deref() == worker;
    match resume_target_from_argv(argv) {
        Some(sid) if session == Some(sid.as_str()) => Join::Exact,
        Some(_) if named && session.is_some() => Join::Conflict,
        _ if named => Join::NameOnly,
        _ => Join::No,
    }
}

fn conflict_reason(name: &str) -> String {
    format!("a keeper runs {name} under another session id")
}

/// Probe each socket for the held row and adopt the one that runs its session.
/// An exact id match anywhere beats a name-only match; a conflict with no
/// match is Failed. Adopts at the socket's own key; key 0 takes `fresh` and
/// reads unreconciled. Blocking: runs on a plain thread, never on the core loop.
pub(super) fn probe_keepers(
    candidates: Vec<(u64, std::path::PathBuf)>,
    worker: &str,
    session: Option<&str>,
    fresh: Option<u64>,
    mut conflict: bool,
    out_tx: &tokio::sync::mpsc::Sender<(u64, crate::pty::PaneChunk)>,
    exit_tx: &tokio::sync::mpsc::Sender<u64>,
) -> HeldKeeperVerdict {
    let deadline = std::time::Instant::now() + HELD_PROBE_BUDGET;
    let (mut exact, mut name_only, mut unanswered) = (None, None, None);
    for (key, sock) in candidates {
        if std::time::Instant::now() >= deadline {
            return HeldKeeperVerdict::Failed(format!("the keeper probe timed out at pane {key}"));
        }
        let reply = match crate::pty::keeper_probe(&sock) {
            crate::pty::KeeperProbe::Gone => continue,
            crate::pty::KeeperProbe::Silent => {
                unanswered = Some(sock.display().to_string());
                continue;
            }
            crate::pty::KeeperProbe::Reply(reply) => reply,
        };
        let Ok(KeeperArgv { argv }) = serde_json::from_value(reply) else {
            unanswered = Some(sock.display().to_string());
            continue;
        };
        match adopted_joins(&argv, Some(worker), session) {
            Join::Exact => {
                exact = Some((key, sock));
                break;
            }
            Join::NameOnly => {
                name_only.get_or_insert((key, sock));
            }
            Join::Conflict => conflict = true,
            Join::No => {}
        }
    }
    let Some((key, sock)) = exact.or(name_only) else {
        return match (conflict, unanswered) {
            (true, _) => HeldKeeperVerdict::Failed(conflict_reason(worker)),
            (false, Some(sock)) => HeldKeeperVerdict::Failed(format!(
                "the keeper at {sock} did not answer; remove that socket if its keeper is gone"
            )),
            (false, None) => HeldKeeperVerdict::NoKeeper,
        };
    };
    let (id, reconciled) = match (key, fresh) {
        (0, Some(fresh)) => (fresh, false),
        (0, None) => return HeldKeeperVerdict::Failed("pane key 0 is not adoptable".to_string()),
        (key, _) => (key, true),
    };
    match crate::pty::adopt_keeper_socket(&sock, id, out_tx.clone(), exit_tx.clone()) {
        Ok(crate::pty::KeeperAdopt::Adopted(adoption)) => HeldKeeperVerdict::Adopted {
            id,
            reconciled,
            sock,
            adoption,
        },
        Ok(crate::pty::KeeperAdopt::NoListener) => {
            HeldKeeperVerdict::Failed("the keeper ended while attaching".to_string())
        }
        Ok(crate::pty::KeeperAdopt::SeatHeld) => {
            HeldKeeperVerdict::Failed("another server holds its seat".to_string())
        }
        Err(e) => HeldKeeperVerdict::Failed(e),
    }
}

fn held_keeper_failed(name: &str, why: &str) -> String {
    format!("{name} may still run in its keeper; re-adopt failed: {why} - focus again to retry")
}

impl Core {
    /// Focus a held placeholder. A live keeper that runs the row's session is
    /// attached into the seat and nothing starts; a keeper that may run it but
    /// cannot be attached keeps the seat with the reason written in it; only
    /// when every keeper answered that it does not hold the session does the
    /// canonical revive run. `None` = the keeper probe fired off the loop (its
    /// verdict replays this focus) or the seat vanished: nothing more to do.
    pub(super) fn focus_held(
        &mut self,
        client_id: u64,
        pid: u64,
        held: HeldWorker,
        vp: Rect,
    ) -> Option<u64> {
        let verdict = self.live_keeper_for(
            client_id,
            pid,
            &held.name,
            (!held.harness_session_id.is_empty()).then_some(held.harness_session_id.as_str()),
            KeeperReplay::Focus,
        )?;
        match self.keeper_attach(pid, &held.name, verdict) {
            KeeperOutcome::Attached(id) => {
                self.notice(
                    client_id,
                    format!("re-adopted {} from its keeper", held.name),
                );
                self.resume_gesture_rebind(client_id, &held.harness, &held.harness_session_id, id);
                return Some(id);
            }
            KeeperOutcome::Kept => return Some(pid),
            KeeperOutcome::Revive => self.keepers_cleared = Some(pid),
        }
        let seated = self.revive_held(client_id, pid, held, vp);
        if !self.held_workers.contains_key(&pid) {
            self.keepers_cleared = None;
        }
        seated
    }

    /// No keeper holds the session: the canonical revive of a held seat.
    fn revive_held(&mut self, client_id: u64, pid: u64, held: HeldWorker, vp: Rect) -> Option<u64> {
        let mut focus_pid = pid;
        let current = self.agents.iter().find(|agent| {
            agent.harness.as_deref() == Some(held.harness.as_str())
                && agent_harness_session_id(agent) == Some(held.harness_session_id.as_str())
        });
        // The SESSION-AWARE gate, the same one
        // `Command::ResumeAgent` and the sideline render use: a
        // pane of this session already running the row's session
        // is direct observation the backend is live, and resuming
        // under it opens a second writer on the live rollout. A
        // claude revive attaches a live session instead.
        if held.harness.as_harness() != Harness::Claude
            && current.is_some_and(|agent| !self.row_resumable_in_session(agent))
        {
            self.held_workers.remove(&pid);
            self.write_restore_message(
                pid,
                &format!("{} was not resumed: session is live elsewhere", held.name),
            );
            self.notice(client_id, "session is live elsewhere; resume refused");
        } else {
            let facts = current.and_then(Self::worker_facts).unwrap_or(held.clone());
            let Some((sid, _)) = self.session.find_pane(pid) else {
                self.held_workers.remove(&pid);
                self.notice(client_id, "held pane vanished");
                return None;
            };
            let (rows, cols) = self
                .clients
                .iter()
                .find(|client| client.id == client_id)
                .map(|client| client.dims)
                .unwrap_or((vp.rows, vp.cols));
            // A claude row's held seat runs the canonical revive
            // plan: attach a live session, else respawn or
            // bg-resume it, then attach. The `None` arm fires the
            // off-loop resolution and this focus replays with the
            // verdict staged. A non-claude row does the same with
            // its resolved argv.
            let plan;
            let staged_argv;
            if facts.harness.as_harness() == Harness::Claude {
                let Some(verdict) = self.resume_gesture_plan(
                    client_id,
                    &facts.name,
                    ReentrySpawnRequest::FocusHeld { pid },
                ) else {
                    return None;
                };
                plan = Some(verdict);
                staged_argv = None;
            } else {
                match self.staged_resume_argv.take() {
                    Some(argv) => staged_argv = Some(argv),
                    None => {
                        let stored_cwd = (!facts.cwd.is_empty()).then_some(facts.cwd.as_str());
                        let (spawn_cwd, gone) = self.member_resume_cwd(sid, stored_cwd);
                        self.resolve_resume_argv(
                            client_id,
                            facts.harness.as_str(),
                            &facts.harness_session_id,
                            &spawn_cwd,
                            gone.is_none(),
                            ResumeReplay::Held { pid },
                        );
                        return None;
                    }
                }
                plan = None;
            }
            match self.resume_worker_into(
                &facts,
                sid,
                Some(pid),
                rows,
                cols,
                plan.as_ref(),
                staged_argv.as_deref(),
            ) {
                Ok((resumed, _, fallback_notice)) => {
                    focus_pid = resumed;
                    if let Some(notice) = fallback_notice {
                        self.notice(client_id, notice);
                    }
                    self.notice(client_id, format!("resumed {}", facts.name));
                    // The seat's fresh pane needs the same
                    // registry rebind a gesture resume gets.
                    self.resume_gesture_rebind(
                        client_id,
                        &facts.harness,
                        &facts.harness_session_id,
                        resumed,
                    );
                }
                Err(error) => {
                    self.held_workers.remove(&pid);
                    self.write_restore_message(
                        pid,
                        &format!("{} resume failed: {error}", facts.name),
                    );
                    self.notice(client_id, format!("resume failed: {error}"));
                }
            }
        }
        Some(focus_pid)
    }

    /// Apply a keeper verdict to the seat `pid`: the adopted pane takes it,
    /// or the reason is written in it, or the revive may run.
    pub(super) fn keeper_attach(
        &mut self,
        pid: u64,
        name: &str,
        verdict: HeldKeeperVerdict,
    ) -> KeeperOutcome {
        let id = match verdict {
            HeldKeeperVerdict::Placed(id) => id,
            HeldKeeperVerdict::Adopted {
                id,
                reconciled,
                sock,
                adoption,
            } => {
                if !self.register_adoption(id, reconciled, &sock, adoption) {
                    self.write_restore_message(
                        pid,
                        &held_keeper_failed(name, "the pane was refused"),
                    );
                    return KeeperOutcome::Kept;
                }
                id
            }
            HeldKeeperVerdict::Failed(why) => {
                self.write_restore_message(pid, &held_keeper_failed(name, &why));
                return KeeperOutcome::Kept;
            }
            HeldKeeperVerdict::NoKeeper => return KeeperOutcome::Revive,
        };
        if let Some(a) = self.keeper_adopted.iter_mut().find(|a| a.pane == id) {
            a.placed = true;
        }
        self.held_workers.remove(&pid);
        self.take_seat(pid, id);
        self.worker_pane
            .entry(name.to_string())
            .or_default()
            .push(id);
        KeeperOutcome::Attached(id)
    }

    /// Ask the keepers whether one runs this row's session. A replayed gesture
    /// takes the staged verdict; an unplaced adopted pane that joins answers at
    /// once; sockets for panes this server does not hold are probed on a plain
    /// thread and the gesture replays with the verdict. `None` = the probe is
    /// in flight.
    pub(super) fn live_keeper_for(
        &mut self,
        client_id: u64,
        held_pid: u64,
        name: &str,
        session: Option<&str>,
        replay: KeeperReplay,
    ) -> Option<HeldKeeperVerdict> {
        if let Some(verdict) = self.held_keeper_verdict.take() {
            return Some(verdict);
        }
        if self.keepers_cleared == Some(held_pid) {
            return Some(HeldKeeperVerdict::NoKeeper);
        }
        let held_panes: std::collections::HashSet<u64> =
            self.held_workers.keys().copied().collect();
        let (mut exact, mut name_only, mut conflict) = (None, None, false);
        for a in self.keeper_adopted.iter().filter(|a| {
            !a.placed
                && a.pane != held_pid
                && !held_panes.contains(&a.pane)
                && self.panes.contains_key(&a.pane)
        }) {
            match adopted_joins(&a.argv, Some(name), session) {
                Join::Exact => {
                    exact.get_or_insert(a.pane);
                }
                Join::NameOnly => {
                    name_only.get_or_insert(a.pane);
                }
                Join::Conflict => conflict = true,
                Join::No => {}
            }
        }
        if let Some(pane) = exact.or(name_only) {
            return Some(HeldKeeperVerdict::Placed(pane));
        }
        let candidates: Vec<(u64, std::path::PathBuf)> =
            crate::pty::keeper_sockets(&self.session_name)
                .into_iter()
                .filter(|(key, _)| !self.panes.contains_key(key))
                .collect();
        if candidates.is_empty() {
            return Some(if conflict {
                HeldKeeperVerdict::Failed(conflict_reason(name))
            } else {
                HeldKeeperVerdict::NoKeeper
            });
        }
        let fresh = if candidates.iter().any(|(key, _)| *key == 0) {
            match self.reserve_pane_id() {
                Ok(id) => Some(id),
                Err(e) => return Some(HeldKeeperVerdict::Failed(e)),
            }
        } else {
            None
        };
        let (out_tx, exit_tx, core_tx) = (
            self.out_tx.clone(),
            self.exit_tx.clone(),
            self.self_tx.clone(),
        );
        let (name, session) = (name.to_string(), session.map(str::to_string));
        std::thread::spawn(move || {
            let verdict = probe_keepers(
                candidates,
                &name,
                session.as_deref(),
                fresh,
                conflict,
                &out_tx,
                &exit_tx,
            );
            core_tx
                .blocking_send(CoreMsg::HeldKeeperReady {
                    id: client_id,
                    pid: held_pid,
                    replay,
                    verdict: Box::new(verdict),
                })
                .ok();
        });
        None
    }
}
