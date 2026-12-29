//! Pane-to-thread conversion: the pure classifier and its host read.
//!
//! A live pane session becomes a persistent thread under its OWN session id.
//! Which mechanism does that is declared per harness in the capability
//! contract (`[harness.<name>.conversion]`), never derived here and never
//! keyed on a harness name: `thread_lane` answers `attach` for opencode, so
//! a derivation would send it down claude's path and fork a session the
//! operator asked to keep.
//!
//! Everything in this module is a PURE function of three inputs - the
//! registry row, the contract row, and the host read - so a test stages a
//! keeper-hosted pane, a bare TUI pane and a dead pane without a mux server.
//! The strategies that ACT on a plan live in `convert::keeper_rebind`,
//! `convert::server_resume` and `convert::client_resume`.

pub mod claim_repin;
pub mod client_resume;
pub mod keeper_rebind;
pub mod server_resume;

use crate::harness_capabilities::ResolvedConversion;
use crate::state::RegistryEntry;

/// How the session is hosted right now, read from the live pane listing and
/// the keeper sockets. This is the fact the strategy acts on: a keeper
/// behind the pane means the child never has to stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvertHost {
    /// A pane whose PTY lives in a keeper process. The keeper survives the
    /// hand-off, so the child pid and session id are unchanged by it.
    KeeperPane {
        session: String,
        pane_id: u64,
        keeper_socket: String,
        keeper_pid: u32,
        child_pid: u32,
    },
    /// A pane the mux server hosts directly, with no keeper behind it. The
    /// child must STOP before any resume, because it owns its session
    /// in-process.
    BarePane {
        session: String,
        pane_id: u64,
        child_pid: u32,
    },
    /// No pane, and a live keeper already on the THREAD lane holding this
    /// row's child. A previous conversion handed the socket off and did not
    /// finish the flip. The child never stopped, so the only step left is
    /// the row.
    HandedOffKeeper {
        keeper_socket: String,
        keeper_pid: u32,
        child_pid: u32,
    },
}

impl ConvertHost {
    pub fn child_pid(&self) -> u32 {
        match self {
            ConvertHost::KeeperPane { child_pid, .. }
            | ConvertHost::BarePane { child_pid, .. }
            | ConvertHost::HandedOffKeeper { child_pid, .. } => *child_pid,
        }
    }

    /// True when the hand-off already landed, so the strategy must not run
    /// it again. Re-running would ask the server to release a pane it no
    /// longer seats.
    pub fn hand_off_landed(&self) -> bool {
        matches!(self, ConvertHost::HandedOffKeeper { .. })
    }

    /// The pane this host sits in, or `None` when it sits in none. A
    /// handed-off keeper has already left the layout, so there is no pane
    /// to name and a sentinel would read as pane 0 of session "".
    pub fn pane(&self) -> Option<(&str, u64)> {
        match self {
            ConvertHost::KeeperPane {
                session, pane_id, ..
            }
            | ConvertHost::BarePane {
                session, pane_id, ..
            } => Some((session.as_str(), *pane_id)),
            ConvertHost::HandedOffKeeper { .. } => None,
        }
    }

    fn describe(&self) -> String {
        match self {
            ConvertHost::KeeperPane {
                session,
                pane_id,
                keeper_socket,
                keeper_pid,
                child_pid,
            } => format!(
                "keeper-hosted pane {session}:{pane_id} (keeper {keeper_pid} at {keeper_socket}, child {child_pid})"
            ),
            ConvertHost::BarePane {
                session,
                pane_id,
                child_pid,
            } => format!("server-hosted pane {session}:{pane_id} (child {child_pid})"),
            ConvertHost::HandedOffKeeper {
                keeper_socket,
                keeper_pid,
                child_pid,
            } => format!(
                "handed-off keeper {keeper_pid} at {keeper_socket} (child {child_pid}); no pane"
            ),
        }
    }
}

/// What a conversion will do, printed verbatim by `--dry-run`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertPlan {
    pub name: String,
    pub harness: String,
    pub strategy: String,
    pub preserves_id: bool,
    pub session_id: String,
    pub host: ConvertHost,
    /// The steps in order, each one a sentence an operator can check the
    /// run against. The receipt is the plan, so a dry run and a real run
    /// cannot describe two different operations.
    pub steps: Vec<String>,
}

impl ConvertPlan {
    /// The dry-run receipt. Named facts only: the harness, the strategy the
    /// contract declared, the host as read, whether the id survives, and
    /// every step.
    pub fn receipt(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("convert {} ({})\n", self.name, self.harness));
        out.push_str(&format!("  strategy:     {}\n", self.strategy));
        out.push_str(&format!("  host:         {}\n", self.host.describe()));
        out.push_str(&format!("  session id:   {}\n", self.session_id));
        out.push_str(&format!(
            "  preserves id: {}\n",
            if self.preserves_id { "yes" } else { "no" }
        ));
        for (n, step) in self.steps.iter().enumerate() {
            out.push_str(&format!("  step {}: {step}\n", n + 1));
        }
        out
    }
}

/// Why a conversion cannot run, with the remedy where one exists. Every
/// variant is raised BEFORE any mutation, so a refusal never leaves a
/// half-converted row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvertRefusal {
    /// Already a thread with the same id. Exit 0: the caller asked for a
    /// state the world is already in.
    AlreadyAThread { name: String, session_id: String },
    /// Exit 2, with the reason and (where one exists) the remedy.
    Refused(String),
}

impl ConvertRefusal {
    pub fn exit_code(&self) -> i32 {
        match self {
            ConvertRefusal::AlreadyAThread { .. } => 0,
            ConvertRefusal::Refused(_) => 2,
        }
    }

    pub fn message(&self) -> String {
        match self {
            ConvertRefusal::AlreadyAThread { name, session_id } => {
                format!("{name} is already a thread under session {session_id}; nothing to do")
            }
            ConvertRefusal::Refused(reason) => reason.clone(),
        }
    }
}

/// One keeper socket as `fno mux pane keeper list --json` reports it. The
/// session id is NOT a field of that row: the keeper reads it off the child
/// argv, and so does this, through the keeper's own rule
/// ([`crate::pane_keeper::session_id_from_argv`]), so the two can never
/// disagree about what a given argv names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeeperSighting {
    pub socket: String,
    pub keeper_pid: u32,
    pub child_pid: u32,
    pub cwd: String,
    pub argv: Vec<String>,
    /// `pane` or `thread`, as `fno mux pane keeper list` reports it. A
    /// keeper already on the THREAD lane is the fingerprint of a hand-off
    /// that landed, which is what makes an interrupted conversion
    /// recoverable instead of a refusal.
    pub lane: String,
    /// The listing's own reason this keeper is not usable (no listener, a
    /// dead child). Present means the keeper answers for nothing.
    pub stale: Option<String>,
}

impl KeeperSighting {
    pub fn session_id(&self) -> Option<String> {
        crate::pane_keeper::session_id_from_argv(&self.argv)
    }

    /// Parse the rows `fno mux pane keeper list --json` prints. An
    /// unparseable row is DROPPED rather than guessed at: a keeper this
    /// cannot read is a keeper the classifier must not claim to have found.
    pub fn from_json(rows: &serde_json::Value) -> Vec<Self> {
        let Some(rows) = rows.as_array() else {
            return Vec::new();
        };
        rows.iter()
            .filter_map(|row| {
                Some(KeeperSighting {
                    socket: row.get("socket")?.as_str()?.to_string(),
                    keeper_pid: u32::try_from(row.get("keeper_pid")?.as_u64()?).ok()?,
                    child_pid: u32::try_from(row.get("child_pid")?.as_u64()?).ok()?,
                    cwd: row
                        .get("cwd")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    argv: row
                        .get("argv")
                        .and_then(serde_json::Value::as_array)
                        .map(|argv| {
                            argv.iter()
                                .filter_map(serde_json::Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    stale: row
                        .get("stale")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    // An older listing names no lane. Absent reads `pane`,
                    // which is the shape every keeper had before the thread
                    // lane existed.
                    lane: row
                        .get("lane")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("pane")
                        .to_string(),
                })
            })
            .collect()
    }
}

/// One live pane, as the pane listing reports it. Mirrors
/// `pane_stop::PaneSighting`, which is crate-private to that module.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneRead {
    pub session: String,
    pub pane_id: u64,
    pub child_pid: Option<u32>,
}

/// The rule that decides which strategies need a keeper behind the pane.
/// One place, so a new keeper-lane harness needs no second edit.
fn requires_keeper(strategy: &str) -> bool {
    strategy == "keeper-rebind"
}

/// Classify a conversion request. Pure: every world fact arrives as an
/// argument, so the caller re-runs this under the agent lock against a
/// fresh read and gets the same answer or a fresh refusal.
pub fn classify(
    entry: &RegistryEntry,
    contract: &ResolvedConversion,
    panes: &[PaneRead],
    keepers: &[KeeperSighting],
) -> Result<ConvertPlan, ConvertRefusal> {
    let name = entry.name.clone();
    let harness = entry.harness_name().to_string();
    let session_id = entry
        .harness_session_id
        .clone()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            ConvertRefusal::Refused(format!(
                "{name} records no harness session id; there is no identity to carry onto the \
                 thread lane. Re-spawn the worker."
            ))
        })?;

    // Idempotence first: a row already on the thread lane under the same id
    // is the state the caller asked for. Answering this before the pane read
    // keeps a second request cheap and keeps a concurrent caller, which
    // arrives here after the first released the lock, from refusing on a
    // pane that is correctly gone.
    if entry.substrate.as_deref() == Some("thread") && entry.mux.is_none() {
        return Err(ConvertRefusal::AlreadyAThread { name, session_id });
    }

    if contract.strategy == "unsupported" {
        return Err(ConvertRefusal::Refused(format!(
            "{name} runs on {harness}, which declares no pane-to-thread conversion: {}",
            contract.refusal
        )));
    }

    if entry.substrate.as_deref() != Some("pane") {
        return Err(ConvertRefusal::Refused(format!(
            "{name} is not a pane row (substrate {}); conversion moves a live pane onto the \
             thread lane and has nothing to move here",
            entry.substrate.as_deref().unwrap_or("unrecorded")
        )));
    }

    // The pane is found by CHILD PID, never by the row's stored pane id: the
    // server re-mints pane ids when it re-adopts a keeper, and a stored id
    // that no longer resolves would read as "no pane" on a live session.
    let child_pid = entry.pid.ok_or_else(|| {
        ConvertRefusal::Refused(format!(
            "{name} carries no verified pid, so no live pane can be matched to it; \
             run `fno agent registry reconcile` and retry"
        ))
    })?;
    // A hand-off that landed releases the pane, so the pane listing stops
    // naming this child. That is NOT "no running session": the keeper is
    // live on the thread lane and the child never stopped. Recognise it and
    // finish the flip, because the alternative refusal points the operator
    // at `fno agent session resume`, which starts a SECOND writer over that child.
    // Only the keeper lane hands a socket off, so only it can leave this
    // shape behind. A handoff strategy that finds no pane genuinely has no
    // session to convert, and must not be handed a host that seats none.
    let resumable = (requires_keeper(&contract.strategy)
        && panes.iter().all(|pane| pane.child_pid != Some(child_pid)))
    .then(|| {
        keepers.iter().find(|keeper| {
            keeper.child_pid == child_pid && keeper.stale.is_none() && keeper.lane == "thread"
        })
    })
    .flatten();
    if let Some(keeper) = resumable {
        return Ok(ConvertPlan {
            name,
            harness,
            strategy: contract.strategy.clone(),
            preserves_id: contract.preserves_id,
            session_id,
            host: ConvertHost::HandedOffKeeper {
                keeper_socket: keeper.socket.clone(),
                keeper_pid: keeper.keeper_pid,
                child_pid,
            },
            steps: vec![
                format!(
                    "the keeper for child {child_pid} is already on the thread lane at {}; the \
                     hand-off landed and only the row was left behind",
                    keeper.socket
                ),
                "re-read the keeper and flip the row to the thread shape".to_string(),
            ],
        });
    }

    let pane = panes
        .iter()
        .find(|pane| pane.child_pid == Some(child_pid))
        .ok_or_else(|| {
            ConvertRefusal::Refused(format!(
                "no live pane hosts {name}'s child pid {child_pid}, and no keeper holds it on \
                 the thread lane; there is no running session to convert. Resume it first: \
                 fno agent session resume {name}"
            ))
        })?;

    let keeper = keepers
        .iter()
        .find(|keeper| keeper.child_pid == child_pid && keeper.stale.is_none());

    if requires_keeper(&contract.strategy) {
        let keeper = keeper.ok_or_else(|| {
            ConvertRefusal::Refused(format!(
                "{name} runs the {} strategy, which moves the keeper that holds the pane, but no \
                 live keeper holds child pid {child_pid}. Relaunch it keeper-hosted first: \
                 fno agent session stop {name}, then fno agent session resume {name}, then convert.",
                contract.strategy
            ))
        })?;
        // The keeper's own word on WHICH session it holds, and where. A
        // keeper that answers a different id than the row is not this row's
        // keeper, and rebinding it would hand the row someone else's session.
        let keeper_session = keeper.session_id().ok_or_else(|| {
            ConvertRefusal::Refused(format!(
                "the keeper holding {name} answers no session id (its child argv names none), so \
                 the rebound row could not be proven to carry session {session_id}"
            ))
        })?;
        if keeper_session != session_id {
            return Err(ConvertRefusal::Refused(format!(
                "the keeper holding {name}'s child pid {child_pid} answers session \
                 {keeper_session}, but the row records {session_id}; refusing rather than \
                 rebinding the row onto another session"
            )));
        }
        if !keeper.cwd.is_empty() && keeper.cwd != entry.cwd {
            return Err(ConvertRefusal::Refused(format!(
                "the keeper holding {name} answers cwd {}, but the row records {}; refusing \
                 rather than rebinding a row onto a session in another directory",
                keeper.cwd, entry.cwd
            )));
        }
        let host = ConvertHost::KeeperPane {
            session: pane.session.clone(),
            pane_id: pane.pane_id,
            keeper_socket: keeper.socket.clone(),
            keeper_pid: keeper.keeper_pid,
            child_pid,
        };
        let steps = vec![
            format!(
                "hand the keeper socket off to the thread dir, leaving child {child_pid} running"
            ),
            "probe the moved socket and assert the same session id and child pid".to_string(),
            format!("flip {name} to substrate=thread with the keeper as its host"),
        ];
        return Ok(ConvertPlan {
            name,
            harness,
            strategy: contract.strategy.clone(),
            preserves_id: contract.preserves_id,
            session_id,
            host,
            steps,
        });
    }

    // The handoff strategies. A keeper may or may not sit behind the pane;
    // either way the CHILD owns its session in-process and must be gone
    // before a resume, so the host read records what is there and the stop
    // is confirmed by ESRCH rather than assumed.
    let host = match keeper {
        Some(keeper) => ConvertHost::KeeperPane {
            session: pane.session.clone(),
            pane_id: pane.pane_id,
            keeper_socket: keeper.socket.clone(),
            keeper_pid: keeper.keeper_pid,
            child_pid,
        },
        None => ConvertHost::BarePane {
            session: pane.session.clone(),
            pane_id: pane.pane_id,
            child_pid,
        },
    };
    let resume_step = match contract.strategy.as_str() {
        "server-resume" => format!(
            "resume session {session_id} through the shared app-server and host it on the \
             thread lane"
        ),
        _ => format!(
            "relaunch session {session_id} detached and read the resumed id back before \
             accepting it"
        ),
    };
    let steps = vec![
        "re-pin every claim this writer holds to the daemon, so none goes stale mid-move"
            .to_string(),
        format!("stop pane child {child_pid} and confirm it is gone"),
        resume_step,
        "re-pin the claims to the new writer".to_string(),
    ];
    Ok(ConvertPlan {
        name,
        harness,
        strategy: contract.strategy.clone(),
        preserves_id: contract.preserves_id,
        session_id,
        host,
        steps,
    })
}

#[cfg(test)]
#[path = "convert_tests.rs"]
mod tests;
