//! The live-tab fold of `fno mux workspace prune` (v71): collect one
//! `LiveTab` per (session, squad, tab), then close the surplus ones. An
//! orphaned worker tab - its stored member judged Dead by the server - closes
//! under the default flags; pristine stays the test for tabs that never
//! hosted a worker. Extracted from mux_cli.rs under the file-budget gate.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LiveTab {
    pub(super) session: String,
    pub(super) squad_id: u64,
    pub(super) squad_name: Option<String>,
    pub(super) tab_id: u64,
    /// The pane-joined tab label (v51), so a receipt can NAME a tab instead
    /// of counting it.
    pub(super) tab_name: Option<String>,
    pub(super) pane_count: usize,
    pub(super) pristine: bool,
    /// Every pane in the tab is a spent shell: `cmd: None`, no
    /// `fno_id`, measured idle NOW (ran something, at a prompt). The AND-fold
    /// over panes mirrors `pristine`, but the predicate is deliberately
    /// narrower than `!pristine` - it can only ever hold for bare shells,
    /// never for an agent or a running command.
    pub(super) used_shell_only: bool,
    /// (v71) Some pane here hosts a stored member the server judges Dead, and
    /// every pane is disposable (orphaned, pristine, or a spent shell). The
    /// default fold closes such a tab: a reaped worker leaves scrollback, so
    /// `pristine` alone never fires for it.
    pub(super) orphaned: bool,
    /// Every pane is an idle or pristine shell (no `fno_id`) whose cwd sits under a
    /// `fno-shot-pin-*` dir that no longer exists: the shot that justified the
    /// workspace is over. Closes even as the workspace's last tab.
    pub(super) shot_pin_gone: bool,
    /// The first release evidence carried by any pane in the tab,
    /// printed on the tab's `closed_named` line so the reason names the
    /// harness, the session id, the reap time and the basis.
    pub(super) release: Option<String>,
}

/// One session the sweep could not reach, with its probe cause and the exact
/// command the reader names for it. A bare name list told the user there was
/// a problem and nothing about the fix; the prune sweep's skipped line now
/// reads `fnh: wedged: fno mux kill-server fnh`.
pub(super) struct UnreachableSession {
    pub(super) name: String,
    /// The probe verdict word: `stale`, `wedged`, `unqueryable` (alive but
    /// not sweepable), or `unprobeable` (the probe failed on our side).
    pub(super) cause: &'static str,
    /// The client-side error text for `unprobeable`, empty otherwise.
    pub(super) detail: String,
}

impl UnreachableSession {
    /// The sweep line's per-session tail: the cause and the command that
    /// fixes it. An `unprobeable` row names the local error and NO kill
    /// command, because the probe failed on our side (fd exhaustion, an
    /// unreadable dir), never on the server.
    pub(super) fn sweep_tail(&self) -> String {
        match self.cause {
            "unprobeable" => format!("{}: probe failed on our side: {}", self.name, self.detail),
            _ => format!("{}: fno mux kill-server {}", self.cause, self.name),
        }
    }
}

/// The ls text row for one non-live probe verdict, with the fix command named
/// for stale, wedged and unqueryable; an unprobeable row names the local
/// error only. `None` for a live row: ls renders those from its own counts.
pub(super) fn row_text(name: &str, probe: &super::Probe) -> Option<String> {
    match probe {
        super::Probe::Stale => Some(format!(
            "{name}: stale (`fno mux kill-server {name}` removes the dead socket)"
        )),
        super::Probe::Wedged => Some(format!(
            "{name}: wedged (holds the socket but not accepting - `fno mux kill-server {name}` recovers it)"
        )),
        super::Probe::Unqueryable => Some(format!(
            "{name}: alive (unqueryable - `fno mux kill-server {name}` recovers it)"
        )),
        super::Probe::Unprobeable(e) => Some(format!("{name}: probe failed ({e})")),
        super::Probe::Live { .. } => None,
    }
}

/// The sorted bare names behind a set of unreachable sessions (the store
/// refusal notice keeps its shape; it needs names only).
pub(super) fn names_joined(list: &[UnreachableSession]) -> String {
    let mut names: Vec<&str> = list.iter().map(|u| u.name.as_str()).collect();
    names.sort();
    names.join(", ")
}

/// Read every live tab once, keeping WHICH sessions answered. The same
/// snapshot supplies squad liveness cwds and the empty-tab candidates, so the
/// receipt and the destructive pass cannot disagree because one probe was
/// newer than the other. Returns `(tabs, cwds, answered, unreachable)`:
/// `answered` names the sessions whose `PaneLs` returned a `PaneList` (the
/// count is its length) and `unreachable` holds the classified rest: each
/// carries its probe cause and the command that fixes it.
/// [`session_names`] already healed every proven-dead session away, so an
/// unreachable session here is one that proof refused (a timeout, a wire
/// error, a live pid). Folding that per-session fact into one boolean
/// disabled the sweep for every healthy session and reported a clean exit 0.
pub(super) fn live_tabs() -> (
    Vec<LiveTab>,
    Vec<String>,
    Vec<String>,
    Vec<UnreachableSession>,
) {
    let Ok(names) = session_names() else {
        // The session list itself is unprobeable on our side: nothing was
        // probed, so no session answered, and the refusal below must name
        // that hole rather than a clean zero. No kill command: the failure
        // is ours, never the server's.
        return (
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![UnreachableSession {
                name: "<session list unreadable>".into(),
                cause: "unprobeable",
                detail: "cannot read the mux socket dir".into(),
            }],
        );
    };
    let mut groups: std::collections::BTreeMap<(String, u64, u64), LiveTab> =
        std::collections::BTreeMap::new();
    // (v71) Per-tab fold state for the orphan verdict: (any pane orphaned,
    // every pane disposable, first release). Side map because a tab's panes
    // interleave with other tabs' in the pane list.
    let mut orphan_fold: std::collections::BTreeMap<
        (String, u64, u64),
        (bool, bool, Option<String>),
    > = std::collections::BTreeMap::new();
    let mut cwds = Vec::new();
    let mut answered: Vec<String> = Vec::new();
    let mut unreachable: Vec<UnreachableSession> = Vec::new();
    for name in names {
        let Ok(sock) = proto::socket_path(&name) else {
            unreachable.push(UnreachableSession {
                name,
                cause: "unprobeable",
                detail: "socket path refused".into(),
            });
            continue;
        };
        match control_roundtrip(&sock, &name, ControlCommand::PaneLs) {
            Ok(ServerMsg::PaneList { panes }) => {
                answered.push(name.clone());
                for pane in panes {
                    cwds.push(pane.cwd.clone());
                    let key = (name.clone(), pane.squad_id, pane.tab_id);
                    let fold = orphan_fold
                        .entry(key.clone())
                        .or_insert((false, true, None));
                    // (v71) The orphan verdict is per-pane from the server:
                    // `any.0` some pane orphaned, `any.1` every pane
                    // disposable (orphaned, pristine, or a spent shell - a
                    // live agent pane beside a dead one keeps the tab).
                    fold.0 |= pane.orphaned_worker;
                    fold.1 &= pane.orphaned_worker
                        || pane.pristine_idle_shell
                        || (pane.fno_id.is_none() && pane.shell_idle);
                    if fold.2.is_none() {
                        fold.2 = pane.release.clone();
                    }
                    let tab = groups.entry(key).or_insert_with(|| LiveTab {
                        session: name.clone(),
                        squad_id: pane.squad_id,
                        squad_name: pane.squad_name.clone(),
                        tab_id: pane.tab_id,
                        tab_name: pane.tab_name.clone(),
                        pane_count: 0,
                        pristine: true,
                        used_shell_only: true,
                        orphaned: false,
                        shot_pin_gone: true,
                        release: None,
                    });
                    tab.pane_count += 1;
                    tab.pristine &= pane.pristine_idle_shell;
                    // `shell_idle` already carries `cmd: None`; the
                    // `fno_id` clause here keeps an occupied pane out of the
                    // category even if its shell layer reads idle.
                    tab.used_shell_only &= pane.fno_id.is_none() && pane.shell_idle;
                    // A shot's shell never ran anything, so it reads
                    // `pristine_idle_shell` with `shell_idle` false.
                    tab.shot_pin_gone &= shot_pin_pane_spent(
                        pane.fno_id.is_none(),
                        pane.shell_idle,
                        pane.pristine_idle_shell,
                    ) && cwd_is_gone_shot_pin(&pane.cwd);
                }
            }
            _ => {
                // The sweep could not reach the session: classify the socket
                // so the receipt names the cause and the exact command that
                // fixes it. Fail-closed stays: a Live verdict names the
                // command, it never fires one.
                let probe = super::probe(&sock);
                let (cause, detail) = match probe {
                    super::Probe::Stale => ("stale", String::new()),
                    super::Probe::Wedged => ("wedged", String::new()),
                    // It answers Query but not the sweep's PaneLs (an older
                    // build): alive, so the command is named, never fired.
                    super::Probe::Live { .. } => ("unqueryable", String::new()),
                    super::Probe::Unqueryable => ("unqueryable", String::new()),
                    super::Probe::Unprobeable(e) => ("unprobeable", e),
                };
                unreachable.push(UnreachableSession {
                    name,
                    cause,
                    detail,
                });
            }
        }
    }
    for (key, (any_orphan, disposable, release)) in orphan_fold {
        if any_orphan && disposable {
            if let Some(tab) = groups.get_mut(&key) {
                tab.orphaned = true;
                tab.release = release;
            }
        }
    }
    (groups.into_values().collect(), cwds, answered, unreachable)
}

#[derive(Debug, Default)]
pub(super) struct TabPruneOutcome {
    pub(super) closed: usize,
    pub(super) would_close: usize,
    pub(super) skipped_named: usize,
    pub(super) kept: usize,
    /// `kept` is one number covering four reasons; these split it so
    /// a receipt can say WHY a tab stayed. Within a run fold they sum to
    /// `kept`; `kept_not_probed` covers the no-fold case on its own, so the
    /// arithmetic stays auditable instead of trusted.
    pub(super) kept_last_in_squad: usize,
    pub(super) kept_not_pristine: usize,
    pub(super) kept_zero_panes: usize,
    pub(super) kept_unreachable: usize,
    /// The fold never ran (`--dead-only`, or no session answered): every tab
    /// is "kept" only in the sense that nobody looked. Counted separately so
    /// the four real reasons still sum to `kept` when it did run.
    pub(super) kept_not_probed: usize,
    /// The used-shell population that passed every guard: tabs the
    /// opt-in flag WOULD close. Counted whatever the flag did, so the sweep
    /// modal can carry the number while the default posture stays off.
    pub(super) used_shells: usize,
    /// The used-shell subset of `closed`/`would_close`.
    pub(super) closed_used: usize,
    pub(super) would_close_used: usize,
    /// The orphaned-worker subset of `closed`/`would_close` (v71).
    pub(super) closed_orphaned: usize,
    pub(super) would_close_orphaned: usize,
    /// Of `skipped_named`, the tabs a `--include-named` pass would close.
    /// Measured on a dry-run only, so the sweep modal's named row can show
    /// exactly what its tap closes.
    pub(super) named_would_close: usize,
    /// One label per tab this pass would close (or closed) - nineteen is past
    /// the point where a bare count is a decision an operator can make.
    pub(super) closed_named: Vec<String>,
}

/// The receipt label for one live tab: name what it is where, so a sweep line
/// is judgeable without cross-referencing `fno mux tab ls`.
pub(super) fn live_tab_label(tab: &LiveTab) -> String {
    let squad = tab
        .squad_name
        .clone()
        .unwrap_or_else(|| format!("workspace {}", tab.squad_id));
    match &tab.tab_name {
        Some(name) if !name.is_empty() => format!(
            "{} / {squad} / \u{201c}{name}\u{201d} (tab {})",
            tab.session, tab.tab_id
        ),
        _ => format!("{} / {squad} / tab {} (unnamed)", tab.session, tab.tab_id),
    }
}

/// A shot's shell is unoccupied and idle: either it ran something and sits at a
/// prompt, or it never ran anything (`pristine`, which reads `shell_idle` false).
fn shot_pin_pane_spent(no_fno_id: bool, shell_idle: bool, pristine: bool) -> bool {
    no_fno_id && (shell_idle || pristine)
}

/// A pane cwd under a `fno-shot-pin-<pid>` temp dir that has been deleted.
/// A live shot still has its dir, so existence is what keeps its pane.
fn cwd_is_gone_shot_pin(cwd: &str) -> bool {
    let path = std::path::Path::new(cwd);
    !path.exists()
        && path.components().any(|c| {
            c.as_os_str()
                .to_str()
                .is_some_and(|name| name.starts_with("fno-shot-pin-"))
        })
}

/// `--shot-pins` folds only the shot's own leftover tabs; every other run folds all.
pub(super) fn scoped_tabs(tabs: &[LiveTab], shot_pins: bool) -> Vec<LiveTab> {
    tabs.iter()
        .filter(|t| !shot_pins || t.shot_pin_gone)
        .cloned()
        .collect()
}

/// Residue of a finished shot: closes even as the workspace's last tab.
fn close_shot_pin_tab(tab: &LiveTab, dry_run: bool, open: &mut usize, out: &mut TabPruneOutcome) {
    out.closed_named.push(live_tab_label(tab));
    if dry_run {
        out.would_close += 1;
        *open -= 1;
    } else if close_live_tab(tab) {
        out.closed += 1;
        *open -= 1;
    } else {
        out.kept_unreachable += 1;
        out.kept += 1;
    }
}

pub(super) fn prune_live_tabs(
    tabs: &[LiveTab],
    include_named: bool,
    dry_run: bool,
    include_used_shells: bool,
) -> TabPruneOutcome {
    let mut out = TabPruneOutcome::default();
    // Tabs still open per workspace, counted up front and decremented as this
    // loop folds. A workspace's LAST tab is never surplus: closing it removes
    // the squad, and the server de-persists a removed squad's store row, so the
    // tab arm would delete exactly the row the live-pane arm below promises to
    // protect, in one command. A static count is not enough - three pristine
    // tabs would each read "not the last one" and the loop would close all
    // three. Folding surplus tabs is this arm's job; destroying a workspace is
    // `squad close`, and the store consequence belongs to the squad arm.
    let mut open_tabs: std::collections::HashMap<(&str, u64), usize> =
        std::collections::HashMap::new();
    for tab in tabs {
        *open_tabs
            .entry((tab.session.as_str(), tab.squad_id))
            .or_default() += 1;
    }
    for tab in tabs {
        if tab
            .squad_name
            .as_deref()
            .is_some_and(|name| !name.is_empty())
            && !include_named
        {
            out.skipped_named += 1;
            continue;
        }
        let open = open_tabs
            .get_mut(&(tab.session.as_str(), tab.squad_id))
            .expect("counted above");
        if tab.shot_pin_gone && tab.pane_count > 0 {
            close_shot_pin_tab(tab, dry_run, open, &mut out);
            continue;
        }
        if *open < 2 {
            out.kept_last_in_squad += 1;
            out.kept += 1;
            continue;
        }
        // The zero-pane guard is NOT loosened by the used-shell category
        // `pristine` is an AND-fold, so a zero-pane tab reads
        // pristine VACUOUSLY, with no pane having voted, and the absence-
        // is-not-an-outcome rule keeps it out of every close arm. Counting
        // the population here is what makes it visible.
        if tab.pane_count == 0 {
            out.kept_zero_panes += 1;
            out.kept += 1;
            continue;
        }
        // (v71) An orphaned worker tab closes under the DEFAULT flags, ahead
        // of the pristine test: the worker is positively Dead and nothing live
        // sits in the tab, so its scrollback is not a reason to keep it.
        if tab.orphaned {
            let mut label = live_tab_label(tab);
            if let Some(release) = &tab.release {
                label.push_str(&format!(" (released: {release})"));
            }
            out.closed_named.push(label);
            if dry_run {
                out.would_close += 1;
                out.would_close_orphaned += 1;
                *open -= 1;
                continue;
            }
            if close_live_tab(tab) {
                out.closed += 1;
                out.closed_orphaned += 1;
                *open -= 1;
            } else {
                out.kept_unreachable += 1;
                out.kept += 1;
            }
            continue;
        }
        if !tab.pristine {
            // The one widening, and it is opt-in: a tab of spent
            // shells (cmd: None, no fno_id, idle now) closes only when the
            // operator asked for that category by name. Anything else merely
            // not-pristine - an agent pane, a running command, an unmeasured
            // shell - stays kept, by design.
            if tab.used_shell_only && include_used_shells {
                out.used_shells += 1;
                out.closed_named.push(live_tab_label(tab));
                // Both branches decrement on the SAME counter, and only when
                // the tab actually goes: a refused or failed close leaves it
                // open, so the remaining count must not move or the next tab
                // of this squad would read one fewer than are really there.
                if dry_run {
                    out.would_close += 1;
                    out.would_close_used += 1;
                    *open -= 1;
                    continue;
                }
                if close_live_tab(tab) {
                    out.closed += 1;
                    out.closed_used += 1;
                    *open -= 1;
                } else {
                    out.kept_unreachable += 1;
                    out.kept += 1;
                }
                continue;
            }
            if tab.used_shell_only {
                out.used_shells += 1;
            }
            out.kept_not_pristine += 1;
            out.kept += 1;
            continue;
        }
        if dry_run {
            out.would_close += 1;
            out.closed_named.push(live_tab_label(tab));
            *open -= 1;
            continue;
        }
        if close_live_tab(tab) {
            out.closed += 1;
            *open -= 1;
        } else {
            out.kept_unreachable += 1;
            out.kept += 1;
        }
    }
    out
}

/// The fold, plus `named_would_close` on a dry-run that left named tabs out:
/// a second dry fold over the same snapshot with named tabs in. The open-tab
/// counter is per squad and a name is per squad, so the unnamed tabs fold the
/// same both times and the difference is the named tabs alone.
pub(super) fn prune_live_tabs_measuring_named(
    tabs: &[LiveTab],
    include_named: bool,
    dry_run: bool,
    include_used_shells: bool,
) -> TabPruneOutcome {
    let mut out = prune_live_tabs(tabs, include_named, dry_run, include_used_shells);
    if dry_run && !include_named {
        out.named_would_close = prune_live_tabs(tabs, true, true, include_used_shells)
            .would_close
            .saturating_sub(out.would_close);
    }
    out
}

/// One close roundtrip for a tab the fold has decided to close. `true` only
/// on the positive `TabClosed` receipt - a refused close keeps the tab and is
/// counted as kept, never as a silent success.
pub(super) fn close_live_tab(tab: &LiveTab) -> bool {
    let Ok(sock) = proto::socket_path(&tab.session) else {
        return false;
    };
    matches!(
        control_roundtrip(
            &sock,
            &tab.session,
            ControlCommand::TabClose {
                squad: PaneTarget::SquadId(tab.squad_id),
                tab: TabSel::Id(tab.tab_id),
                force: false,
            },
        ),
        Ok(ServerMsg::TabClosed { .. })
    )
}
#[cfg(test)]
mod tests {
    use super::*;

    // AC7: each stuck-session reader names the cause and the fix command for
    // stale, wedged and unqueryable; unprobeable names the local error and
    // NO kill command, because that probe failed on our side.
    #[test]
    fn row_text_names_the_kill_server_command_per_probe_outcome() {
        use super::super::Probe;
        // stale: cause + command
        let text = row_text("fnh", &Probe::Stale).unwrap();
        assert!(text.contains("fno mux kill-server fnh"), "got {text:?}");
        // wedged: cause + command
        let text = row_text("fnh", &Probe::Wedged).unwrap();
        assert!(text.contains("fno mux kill-server fnh"), "got {text:?}");
        // unqueryable: cause + command
        let text = row_text("fnh", &Probe::Unqueryable).unwrap();
        assert!(text.contains("fno mux kill-server fnh"), "got {text:?}");
        // unprobeable: the local error only, never a kill command
        let text = row_text("fnh", &Probe::Unprobeable("EMFILE".into())).unwrap();
        assert!(text.contains("EMFILE"), "got {text:?}");
        assert!(!text.contains("kill-server"));
    }

    #[test]
    fn sweep_tail_names_cause_and_command_and_unprobeable_names_error_only() {
        let stale = UnreachableSession {
            name: "fnh".into(),
            cause: "stale",
            detail: String::new(),
        };
        let tail = stale.sweep_tail();
        assert!(tail.contains("stale:"), "got {tail:?}");
        assert!(tail.contains("fno mux kill-server fnh"), "got {tail:?}");
        let wedged = UnreachableSession {
            name: "fnh".into(),
            cause: "wedged",
            detail: String::new(),
        };
        assert!(wedged.sweep_tail().contains("fno mux kill-server fnh"));
        let unq = UnreachableSession {
            name: "fnj".into(),
            cause: "unqueryable",
            detail: String::new(),
        };
        assert!(unq.sweep_tail().contains("fno mux kill-server fnj"));
        let unprobeable = UnreachableSession {
            name: "fnk".into(),
            cause: "unprobeable",
            detail: "EMFILE".into(),
        };
        let tail = unprobeable.sweep_tail();
        assert!(
            tail.contains("fnk:"),
            "the tail names the session: got {tail:?}"
        );
        assert!(tail.contains("EMFILE"), "got {tail:?}");
        assert!(!tail.contains("kill-server"));
    }

    #[test]
    fn workspace_prune_classifies_pristine_running_and_named_tabs() {
        let tabs = vec![
            LiveTab {
                session: "main".into(),
                squad_id: 1,
                squad_name: None,
                tab_id: 11,
                tab_name: None,
                pane_count: 1,
                pristine: true,
                used_shell_only: false,
                orphaned: false,
                shot_pin_gone: false,
                release: None,
            },
            LiveTab {
                session: "main".into(),
                squad_id: 1,
                squad_name: None,
                tab_id: 12,
                tab_name: None,
                pane_count: 1,
                pristine: false,
                used_shell_only: false,
                orphaned: false,
                shot_pin_gone: false,
                release: None,
            },
            LiveTab {
                session: "main".into(),
                squad_id: 2,
                squad_name: Some("named".into()),
                tab_id: 21,
                tab_name: None,
                pane_count: 1,
                pristine: true,
                used_shell_only: false,
                orphaned: false,
                shot_pin_gone: false,
                release: None,
            },
        ];

        let outcome = prune_live_tabs(&tabs, false, true, false);
        assert_eq!(outcome.would_close, 1);
        assert_eq!(outcome.closed, 0);
        assert_eq!(outcome.skipped_named, 1);
        assert_eq!(outcome.kept, 1);
        // The kept split accounts for the one kept tab. Tab 11 closed
        // first, so tab 12 was the squad's LAST tab standing when it was
        // evaluated - the decrement order is the reason it names.
        assert_eq!(outcome.kept_last_in_squad, 1);
        assert_eq!(outcome.kept_not_pristine, 0);
        assert_eq!(outcome.kept_zero_panes, 0);
        assert_eq!(outcome.kept_unreachable, 0);
        assert_eq!(outcome.kept_not_probed, 0);
    }
    #[test]
    fn shot_pin_pane_counts_a_never_used_shell_but_not_a_busy_or_owned_one() {
        assert!(shot_pin_pane_spent(true, false, true));
        assert!(shot_pin_pane_spent(true, true, false));
        assert!(!shot_pin_pane_spent(true, false, false));
        assert!(!shot_pin_pane_spent(false, true, true));
    }

    #[test]
    fn shot_pin_residue_closes_even_as_the_last_tab_and_a_live_shot_stays() {
        let gone = "/nonexistent-root/T/fno-shot-pin-4242";
        assert!(cwd_is_gone_shot_pin(gone));
        assert!(!cwd_is_gone_shot_pin("/nonexistent-root/T/other-dir"));
        let live = std::env::temp_dir().join("fno-shot-pin-live-probe");
        std::fs::create_dir_all(&live).unwrap();
        assert!(!cwd_is_gone_shot_pin(live.to_str().unwrap()));
        let _ = std::fs::remove_dir_all(&live);

        let tab = |gone: bool| LiveTab {
            session: "main".into(),
            squad_id: 7,
            squad_name: None,
            tab_id: 70,
            tab_name: None,
            pane_count: 1,
            pristine: false,
            used_shell_only: true,
            orphaned: false,
            shot_pin_gone: gone,
            release: None,
        };
        let closed = prune_live_tabs(&[tab(true)], false, true, false);
        assert_eq!((closed.would_close, closed.kept_last_in_squad), (1, 0));
        let kept = prune_live_tabs(&[tab(false)], false, true, false);
        assert_eq!((kept.would_close, kept.kept_last_in_squad), (0, 1));
    }

    #[test]
    fn workspace_prune_never_folds_a_workspace_only_tab() {
        // The tab arm folds SURPLUS pristine tabs. A squad's only tab is not
        // surplus: closing it removes the squad, and the server de-persists a
        // removed squad's store row, so one prune run would take both the live
        // pane and the record the live-pane arm exists to protect. Surplus
        // pristine tabs still fold - that is what this arm is for - but the
        // count has to DECREMENT as they go. A static count reads "not the last
        // one" for every tab of a three-tab squad and folds the workspace away.
        let only = vec![LiveTab {
            session: "main".into(),
            squad_id: 1,
            squad_name: None,
            tab_id: 11,
            tab_name: None,
            pane_count: 1,
            pristine: true,
            used_shell_only: false,
            orphaned: false,
            shot_pin_gone: false,
            release: None,
        }];
        let outcome = prune_live_tabs(&only, false, false, false);
        assert_eq!(outcome.closed, 0, "a workspace's only tab is never closed");
        assert_eq!(outcome.would_close, 0);
        assert_eq!(outcome.kept, 1);
        assert_eq!(outcome.kept_last_in_squad, 1, "the reason names the guard");

        let pristine_tab = |tab_id: u64| LiveTab {
            session: "main".into(),
            squad_id: 1,
            squad_name: None,
            tab_id,
            tab_name: None,
            pane_count: 1,
            pristine: true,
            used_shell_only: false,
            orphaned: false,
            shot_pin_gone: false,
            release: None,
        };
        let pair = vec![pristine_tab(11), pristine_tab(12)];
        let outcome = prune_live_tabs(&pair, false, true, false);
        assert_eq!(outcome.would_close, 1, "the surplus tab folds");
        assert_eq!(outcome.kept, 1, "one tab is left standing");

        let three = vec![pristine_tab(11), pristine_tab(12), pristine_tab(13)];
        let outcome = prune_live_tabs(&three, false, true, false);
        assert_eq!(outcome.would_close, 2, "the count decrements as tabs fold");
        assert_eq!(outcome.kept, 1, "a workspace never folds to zero tabs");
    }
    #[test]
    fn workspace_prune_names_the_unreachable_session_in_the_receipt() {
        // AC5-ERR: a positive marker - the refusal names WHICH
        // session could not be probed. The measured defect: a dead
        // x7b5e-proof socket disabled the sweep for every healthy session and
        // the receipt printed a clean zero at exit 0, naming nothing.
        let notice = unreachable_notice(&[UnreachableSession {
            name: "x7b5e-proof".into(),
            cause: "stale",
            detail: String::new(),
        }]);
        assert!(notice.contains("x7b5e-proof"), "{notice}");
        assert!(
            notice.contains("no workspace records changed"),
            "the refusal still says nothing changed: {notice}"
        );
        let two = unreachable_notice(&[
            UnreachableSession {
                name: "a-dead".into(),
                cause: "stale",
                detail: String::new(),
            },
            UnreachableSession {
                name: "z-dead".into(),
                cause: "stale",
                detail: String::new(),
            },
        ]);
        assert_eq!(
            two,
            "server liveness incomplete for session(s) a-dead, z-dead; no workspace records changed"
        );
    }

    fn used_shell_tab(tab_id: u64) -> LiveTab {
        LiveTab {
            session: "main".into(),
            squad_id: 1,
            squad_name: None,
            tab_id,
            tab_name: Some(format!("t{tab_id}")),
            pane_count: 1,
            pristine: false,
            used_shell_only: true,
            orphaned: false,
            shot_pin_gone: false,
            release: None,
        }
    }

    #[test]
    fn workspace_prune_used_shell_category_is_opt_in_and_named() {
        // The default sweep's posture is UNCHANGED: a tab of spent
        // shells is kept_not_pristine, exactly what it was before this
        // category existed. Only the named flag moves it, and the dry-run
        // receipt then NAMES the tab it would close - a count alone is not a
        // decision at nineteen tabs.
        let tabs = vec![
            used_shell_tab(31),
            used_shell_tab(32),
            // An agent pane's tab is merely not-pristine and NEVER qualifies:
            // the category can only ever hold bare shells.
            LiveTab {
                session: "main".into(),
                squad_id: 1,
                squad_name: None,
                tab_id: 33,
                tab_name: Some("agent".into()),
                pane_count: 1,
                pristine: false,
                used_shell_only: false,
                orphaned: false,
                shot_pin_gone: false,
                release: None,
            },
        ];

        let off = prune_live_tabs(&tabs, false, true, false);
        assert_eq!(off.would_close, 0, "the default posture closes nothing new");
        assert_eq!(off.kept_not_pristine, 3);
        assert_eq!(off.kept, 3);
        assert_eq!(off.used_shells, 2, "the population is counted either way");
        assert!(off.closed_named.is_empty(), "nothing is named for closing");

        let on = prune_live_tabs(&tabs, false, true, true);
        assert_eq!(on.would_close, 2, "the flag closes the qualifying pair");
        assert_eq!(on.would_close_used, 2);
        // Both used shells closed first, so the agent tab was the squad's
        // LAST tab standing by the time it was evaluated.
        assert_eq!(on.kept_last_in_squad, 1, "the agent tab still stays");
        assert_eq!(on.kept_not_pristine, 0);
        assert_eq!(on.kept, 1);
        assert_eq!(on.closed_named.len(), 2, "each candidate is named");
        assert!(
            on.closed_named.iter().all(|l| l.contains("main")),
            "labels carry the session: {on:?}"
        );
    }

    #[test]
    fn workspace_prune_used_shell_never_closes_a_workspace_last_tab() {
        // The last-in-squad guard outranks the new category: closing a
        // workspace's only tab removes the squad, and the used-shell flag
        // must not become a workspace destroyer.
        let only = vec![used_shell_tab(41)];
        let outcome = prune_live_tabs(&only, false, true, true);
        assert_eq!(outcome.would_close, 0);
        assert_eq!(outcome.kept_last_in_squad, 1);
        assert_eq!(outcome.kept, 1);
    }
    #[test]
    fn live_tab_label_names_session_squad_and_tab() {
        let tab = LiveTab {
            session: "main".into(),
            squad_id: 3,
            squad_name: Some("ops".into()),
            tab_id: 9,
            tab_name: Some("shells".into()),
            pane_count: 1,
            pristine: false,
            used_shell_only: true,
            orphaned: false,
            shot_pin_gone: false,
            release: None,
        };
        let label = live_tab_label(&tab);
        assert!(label.contains("main"), "{label}");
        assert!(label.contains("ops"), "{label}");
        assert!(label.contains("shells"), "{label}");
        assert!(label.contains("9"), "{label}");
        let unnamed = LiveTab {
            squad_name: None,
            tab_name: None,
            ..tab
        };
        let label = live_tab_label(&unnamed);
        assert!(label.contains("workspace 3"), "{label}");
        assert!(label.contains("unnamed"), "{label}");
    }

    #[test]
    fn workspace_prune_store_pass_stays_closed_on_partial_liveness() {
        // AC6-EDGE: live_cwds is CROSS-session protective evidence -
        // a live pane's cwd makes prune_decision_with_evidence return Keep,
        // and an unreachable session contributes no cwds. Running the store
        // pass on partial evidence would turn a Keep into a Prune, so it
        // stays globally fail-closed even while the tab arm folds per
        // session. Absent liveness must never read as dead.
        let partial = sweep_scope(
            1,
            &[UnreachableSession {
                name: "x7b5e-proof".into(),
                cause: "stale",
                detail: String::new(),
            }],
        );
        assert!(partial.fold_tabs, "the tab arm is per-session and safe");
        assert!(
            !partial.sweep_store,
            "partial liveness closes the store pass"
        );
        let full = sweep_scope(2, &[]);
        assert!(
            full.sweep_store,
            "every session answered, the store pass runs"
        );
        assert!(full.fold_tabs);
        let none_answered = sweep_scope(0, &[]);
        assert!(!none_answered.fold_tabs, "nothing answered, nothing folds");
        assert!(
            none_answered.sweep_store,
            "zero sessions is empty, not partial"
        );
    }
    #[test]
    fn the_reap_flag_set_leaves_a_live_process_tab_standing() {
        // The combination `fno agent registry reap` passes automatically is
        // `--tabs-only --include-used-shells`. The live-process floor under
        // it: a pane carrying an `fno_id`, or a busy shell (`shell_idle:
        // false`), folds to neither `used_shell_only` (the
        // `fno_id.is_none() && shell_idle` clause) nor `orphaned` (the same
        // clause fails the disposable fold), so this pass must close nothing
        // live and name nothing.
        let live_tab = |tab_id: u64, tab_name: &str| LiveTab {
            session: "main".into(),
            squad_id: 1,
            squad_name: None,
            tab_id,
            tab_name: Some(tab_name.into()),
            pane_count: 1,
            pristine: false,
            used_shell_only: false,
            orphaned: false,
            shot_pin_gone: false,
            release: None,
        };
        let spent_shell = used_shell_tab(31);
        let tabs = vec![
            live_tab(32, "agent-fno-id"),
            live_tab(33, "busy-shell"),
            spent_shell,
        ];
        let out = prune_live_tabs(&tabs, false, true, true);
        // The positive control: the flag set is armed - it names (here: in
        // dry-run) the qualifying spent shell for closing.
        assert_eq!(out.would_close, 1);
        assert_eq!(out.would_close_used, 1);
        assert!(
            out.closed_named.iter().any(|l| l.contains("t31")),
            "the spent shell is the one candidate: {closed_named:?}",
            closed_named = out.closed_named
        );
        // The floor: both live-process tabs stay, kept on the classification
        // (not last-in-squad), and neither is ever named.
        assert_eq!(
            out.kept_not_pristine, 2,
            "both live tabs are kept on the live-process floor, not last-in-squad"
        );
        assert_eq!(out.used_shells, 1, "only the spent shell qualifies");
        assert_eq!(
            out.closed_named.len(),
            1,
            "a live tab is never a close candidate: {closed_named:?}",
            closed_named = out.closed_named
        );
    }
}
