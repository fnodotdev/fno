//! Graft slot binding and spawn, with the mod slot.
//!
//! Moved out of `layout_graft` under the file-budget gate, with the code the
//! mod slot touched. A `LayoutBinding::Mod` slot carries only a `<pack>/<mod>`
//! target. The server builds the one fixed argv `fno config plugin open
//! <target>`, so no spec can name another command (Locked Decision 9). The
//! open command re-checks the switch and the digest at launch, so a stale
//! read here cannot run a switched-off mod. The read runs in the anchor
//! pane's folder, so that project's `[mods.switches]` answer governs the
//! slot; with no known workspace the machine switch answers alone.
//!
//! The switch read is a subprocess. It runs on the async control arm BEFORE
//! the core turn, never inside it: the core is one serialized loop and a
//! blocking read there would stall every client.

use super::*;
use crate::proto::{AnchoredLayoutSpec, GraftOutcome, GraftSlotResult, LayoutBinding};

/// The reason a switched-off mod's slot fills with a shell.
pub(super) const MOD_OFF: &str = "mod off";

/// What the switch read said about one `<pack>/<mod>` target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ModVerdict {
    On,
    /// Fill the slot with a shell and report this reason.
    Off(String),
}

pub(crate) type ModVerdicts = HashMap<String, ModVerdict>;

/// The one argv a mod slot runs, through the plugins feed's door.
pub(super) fn open_argv(target: &str) -> Vec<String> {
    crate::plugins_feed::door_argv(&["open", target])
}

/// `<safe>/<safe>`: one slash, ids made of word characters, `.` and `-`.
pub(crate) fn target_ok(target: &str) -> bool {
    let safe = |s: &str| {
        !s.is_empty()
            && !s.starts_with('-')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    matches!(target.split_once('/'), Some((p, m)) if safe(p) && safe(m))
}

fn mod_targets(spec: &AnchoredLayoutSpec) -> Vec<&str> {
    spec.slots
        .iter()
        .filter_map(|s| match &s.binding {
            LayoutBinding::Mod(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

/// Read the installed mods' switches once, when the spec binds any mod,
/// through the plugins feed's one read, in `project` when one is named: the
/// CLI defaults the project to its working folder, so the read lands in the
/// anchor's project. Blocking subprocess: call from `spawn_blocking`.
fn read_switches(targets: &[&str], project: Option<&Path>) -> ModVerdicts {
    use crate::plugins_feed::{fno_read_json, fno_read_json_in, parse_installed, LS};
    let read = |dir: Option<&Path>| match dir {
        Some(dir) => fno_read_json_in(&LS, dir),
        None => fno_read_json(&LS),
    };
    let installed = match parse_installed(read(project)) {
        Ok(list) => list.rows,
        Err(e) => {
            let why = first_line_or(&e.to_string(), "unreadable listing");
            return targets
                .iter()
                .map(|t| {
                    (
                        t.to_string(),
                        ModVerdict::Off(format!("plugins read failed: {why}")),
                    )
                })
                .collect();
        }
    };
    targets
        .iter()
        .map(|t| {
            // Only mod rows carry a kind; a layout row never answers a mod.
            let on = t.split_once('/').and_then(|(pack, id)| {
                installed
                    .iter()
                    .find(|(p, c)| p == pack && c.id == id && !c.kind.is_empty())
                    .map(|(_, c)| c.enabled)
            });
            let verdict = match on {
                Some(true) => ModVerdict::On,
                Some(false) => ModVerdict::Off(MOD_OFF.into()),
                None => ModVerdict::Off(format!("no installed mod {t}")),
            };
            (t.to_string(), verdict)
        })
        .collect()
}

/// Resolve every mod slot's verdict off the core loop, in `project` when
/// one is named.
pub(crate) async fn resolve(spec: &AnchoredLayoutSpec, project: Option<&Path>) -> ModVerdicts {
    let targets: Vec<String> = mod_targets(spec).into_iter().map(String::from).collect();
    if targets.is_empty() {
        return ModVerdicts::new();
    }
    let dir = project.map(|p| p.to_path_buf());
    tokio::task::spawn_blocking(move || {
        let refs: Vec<&str> = targets.iter().map(String::as_str).collect();
        read_switches(&refs, dir.as_deref())
    })
    .await
    .unwrap_or_default()
}

/// Resolve the mod slots with the anchor pane's own project, then hand the
/// graft to the core. The read runs here, off the core loop: a blocking
/// subprocess never lands on the serialized core turn. The anchor's cwd is
/// the squad's canonical root, so the read and the later launch check ask
/// the same project. An anchor with no known cwd asks no project, and the
/// machine switch rules alone (AC13 needs no project file to hold).
///
/// Returns the send result, the type every other command arm yields, so
/// the caller's one shutdown check (`sent.is_err()`) covers this arm too.
pub(crate) async fn resolve_and_send(
    core_tx: &mpsc::Sender<CoreMsg>,
    squad: PaneTarget,
    anchor: u64,
    spec: AnchoredLayoutSpec,
    focus: bool,
    reply: ControlReply,
) -> Result<(), mpsc::error::SendError<CoreMsg>> {
    let project = anchor_workspace(core_tx, anchor).await;
    let mods = resolve(&spec, project.as_deref()).await;
    core_tx
        .send(CoreMsg::LayoutGraft {
            squad,
            anchor,
            spec,
            mods,
            focus,
            reply,
        })
        .await
}

/// The anchor pane's cwd (the squad root) via the existing `PaneLs` round
/// trip. `None` when the anchor has no row: the graft then runs with no
/// project, and the machine switch rules alone.
async fn anchor_workspace(
    core_tx: &mpsc::Sender<CoreMsg>,
    anchor: u64,
) -> Option<std::path::PathBuf> {
    let agents = read_guard_agents().await;
    let (reply_tx, reply_rx) = oneshot::channel();
    core_tx
        .send(CoreMsg::PaneLs {
            agents,
            reply: reply_tx,
        })
        .await
        .ok()?;
    match reply_rx.await.ok()? {
        ServerMsg::PaneList { panes } => panes
            .iter()
            .find(|p| p.pane_id == anchor)
            .map(|p| std::path::PathBuf::from(&p.cwd)),
        _ => None,
    }
}

/// Slots the binding pass left to spawn, with the receipts already settled.
pub(super) struct Bound {
    pub resolved: HashMap<String, u64>,
    /// `(slot, reason)`: a shell, with the reason a mod slot fell back to one.
    pub shell_slots: Vec<(String, Option<String>)>,
    /// `(slot, target)`: a pane running the fixed open argv.
    pub mod_slots: Vec<(String, String)>,
    pub results: Vec<GraftSlotResult>,
}

impl Bound {
    /// Slot names still to spawn, for the pre-spawn fit probe.
    pub fn pending(&self) -> impl Iterator<Item = &str> {
        self.shell_slots
            .iter()
            .map(|(n, _)| n.as_str())
            .chain(self.mod_slots.iter().map(|(n, _)| n.as_str()))
    }
}

type Refusal = (u32, String);

impl Core {
    /// Resolve Anchor + Fno bindings to live pane ids; collect the slots to
    /// spawn. An unavailable Fno is REFUSED, never degraded to a shell.
    /// Duplicates (two bindings -> one pane, or Fno -> the anchor) are refused.
    /// A mod slot with a malformed target is refused before any spawn; a
    /// switched-off mod becomes a shell slot that carries its reason.
    pub(super) fn bind_graft_slots(
        &self,
        anchor: u64,
        spec: &AnchoredLayoutSpec,
        mods: &ModVerdicts,
    ) -> Result<Bound, Refusal> {
        let mut bound = Bound {
            resolved: HashMap::new(),
            shell_slots: Vec::new(),
            mod_slots: Vec::new(),
            results: Vec::new(),
        };
        for slot in &spec.slots {
            let (pid, outcome) = match &slot.binding {
                LayoutBinding::Anchor => (anchor, GraftOutcome::Anchor),
                LayoutBinding::Fno(id) => {
                    let p = self.resolve_local_pane(id).ok_or_else(|| {
                        (
                            err_code::BAD_REQUEST,
                            format!("fno binding {:?} has no live pane", slot.name),
                        )
                    })?;
                    (p, GraftOutcome::Fno)
                }
                LayoutBinding::Shell => {
                    bound.shell_slots.push((slot.name.clone(), None));
                    continue;
                }
                LayoutBinding::Mod(target) => {
                    if !target_ok(target) {
                        return Err((
                            err_code::BAD_REQUEST,
                            format!(
                                "mod binding {:?} wants <pack>/<mod>, got {target:?}",
                                slot.name
                            ),
                        ));
                    }
                    match mods.get(target) {
                        Some(ModVerdict::On) => {
                            bound.mod_slots.push((slot.name.clone(), target.clone()))
                        }
                        Some(ModVerdict::Off(why)) => bound
                            .shell_slots
                            .push((slot.name.clone(), Some(why.clone()))),
                        None => bound.shell_slots.push((
                            slot.name.clone(),
                            Some(format!("plugins read failed: no verdict for {target}")),
                        )),
                    }
                    continue;
                }
            };
            if bound.resolved.values().any(|&v| v == pid) {
                return Err((
                    err_code::BAD_REQUEST,
                    format!("two graft slots resolve to the same pane {pid}"),
                ));
            }
            bound.resolved.insert(slot.name.clone(), pid);
            bound.results.push(GraftSlotResult {
                slot: slot.name.clone(),
                pane_id: pid,
                outcome,
                reason: None,
            });
        }
        Ok(bound)
    }

    /// Spawn the shell and mod slots AFTER pure validation. All-or-nothing: a
    /// failed spawn reaps every pane spawned so far (no detach happened yet,
    /// so rollback is spawn-only). Returns the spawned pane ids for the
    /// caller's later rollbacks.
    pub(super) fn spawn_graft_slots(
        &mut self,
        bound: &mut Bound,
        cwd: &str,
    ) -> Result<Vec<u64>, Refusal> {
        let mut spawned: Vec<u64> = Vec::new();
        let shells = std::mem::take(&mut bound.shell_slots);
        let mods = std::mem::take(&mut bound.mod_slots);
        let shell_jobs = shells.into_iter().map(|(n, why)| (n, None, why));
        let mod_jobs = mods.into_iter().map(|(n, t)| (n, Some(t), None));
        for (name, target, reason) in shell_jobs.chain(mod_jobs) {
            let spawn = match &target {
                Some(t) => {
                    self.spawn_pane_cmd(&open_argv(t), vt::DEFAULT_ROWS, vt::DEFAULT_COLS, cwd)
                }
                None => self.spawn_pane(vt::DEFAULT_ROWS, vt::DEFAULT_COLS, cwd),
            };
            match spawn {
                Ok(p) => {
                    spawned.push(p);
                    bound.resolved.insert(name.clone(), p);
                    bound.results.push(GraftSlotResult {
                        slot: name,
                        pane_id: p,
                        outcome: if target.is_some() {
                            GraftOutcome::Mod
                        } else {
                            GraftOutcome::Shell
                        },
                        reason,
                    });
                }
                Err(_) => {
                    for p in &spawned {
                        self.reap_pane(*p);
                    }
                    return Err((
                        err_code::SPAWN_FAILED,
                        format!("graft slot {name:?} failed to spawn; rolled back"),
                    ));
                }
            }
        }
        Ok(spawned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_shape_is_one_safe_pair() {
        assert!(target_ok("fno-panels/review-ledger"));
        assert!(!target_ok("fno-panels"));
        assert!(!target_ok("a/b/c"));
        assert!(!target_ok("/b"));
        assert!(!target_ok("a/--flag"));
        assert!(!target_ok("a/b c"));
    }

    #[test]
    fn open_argv_is_the_one_fixed_command() {
        let argv = open_argv("p/m");
        assert_eq!(
            argv.get(1..).unwrap_or_default(),
            ["config", "plugin", "open", "p/m"]
        );
    }
}
