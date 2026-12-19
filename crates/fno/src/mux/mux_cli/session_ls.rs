//! `fno mux ls`: the per-session listing and the probe words it prints.
//!
//! Moved out of mux_cli under the file-budget gate (mux_cli.rs is over the
//! 5,000-line cap and shrink-only). The re-exports in mux_cli.rs keep every
//! existing caller path working: main.rs, the sibling modules that glob
//! super::*, and the tests.

use super::*;
use crate::mux_rows::{pid_from_sidecar, read_wire_version};

/// One enumerated session: its name and what a probe learned. Shared by
/// `ls` and the pre-attach picker (Locked 8) so both see the same live/stale
/// verdict from the same code.
pub(crate) struct SessionRow {
    pub(crate) name: String,
    pub(crate) probe: Probe,
    /// The wire version the server stamped in its `.ver` sidecar, or
    /// `None` when absent (a pre-sidecar server, i.e. an older build). Only
    /// meaningful for a `Live` row.
    pub(crate) wire_version: Option<u32>,
}

impl SessionRow {
    pub(crate) fn is_live(&self) -> bool {
        matches!(self.probe, Probe::Live { .. })
    }

    /// A LIVE server this client cannot attach to. Floor-admitting
    /// binaries ([`proto::FLOOR_SINCE_PROTO`] and newer) accept any client at
    /// or above their floor, so a sidecar at or above that generation is
    /// compatible, including a newer server. Older sidecars predate the
    /// floor: those binaries gate attach with `client_proto == PROTO_VERSION`
    /// and refuse this client outright, so they read as stale (spared while
    /// they hold panes, auto-healed when pane-less). A missing sidecar
    /// (`None`) also predates the floor. Non-live rows are never "wire
    /// stale" (they are dead/wedged).
    pub(crate) fn wire_stale(&self) -> bool {
        self.is_live()
            && self
                .wire_version
                .is_none_or(|version| version < proto::FLOOR_SINCE_PROTO)
    }
}

/// Enumerate `*.sock` stems in the mux dir, sorted. `Err` is an unreadable dir
/// the caller must distinguish from "no sessions" (a permissions/IO error must
/// never read as empty); `NotFound` returns an empty list (no session ever
/// started here, AC6-FR). A graph keeper's `<graph>.store.sock` sibling is never a session: probing it with a mux frame reads as unreachable and poisons the fold (the e2e sandboxes put the graph inside the mux dir). Shared by `ls`/picker, `doctor` and the sweep so all see the same session set, and each heals a dead server's leftover files ([`dead_session::heal_if_dead`]).
pub(crate) fn session_names() -> Result<Vec<String>, String> {
    let dir = proto::mux_dir();
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", dir.display())),
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let p = e.path();
            let is_session = p.extension().and_then(|x| x.to_str()) == Some("sock")
                && !p.to_string_lossy().ends_with(".store.sock");
            let name = p.file_stem()?.to_string_lossy().into_owned();
            (is_session && !dead_session::heal_if_dead(&name, &p)).then_some(name)
        })
        .collect();
    names.sort();
    Ok(names)
}

/// Enumerate sessions and probe each (`Query`/`Info`) for the live/stale verdict
/// `ls` and the picker render.
pub(crate) fn session_rows() -> Result<Vec<SessionRow>, String> {
    let dir = proto::mux_dir();
    Ok(session_names()?
        .into_iter()
        .map(|name| {
            let sock = dir.join(format!("{name}.sock"));
            let probe = probe(&sock);
            let wire_version = read_wire_version(&sock);
            SessionRow {
                name,
                probe,
                wire_version,
            }
        })
        .collect())
}

/// One `fno mux ls --json` row. The `state` string is the stable contract
/// `fno agent restart --mux` reads (a `wedged` row is what makes restart report a
/// non-zero exit); a wedged row also carries its `log` path so the operator can
/// find the stuck server. Pure, so the state contract is unit-testable.
pub(crate) fn session_row_json(row: &SessionRow) -> serde_json::Value {
    let stale = row.wire_stale();
    let SessionRow {
        name,
        probe,
        wire_version,
    } = row;
    match probe {
        Probe::Live {
            clients,
            squads,
            panes,
        } => serde_json::json!({
            "session": name, "state": "live",
            "clients": clients, "squads": squads, "panes": panes,
            // `stale` = live but on a wire this client cannot attach
            // to. Restart policy may auto-restart a pane-less server, but
            // spares live-pane servers. `wire_version` is null for a
            // pre-sidecar (older) server.
            "stale": stale, "wire_version": wire_version,
            // change 4: the census classifies the mux server's build
            // from this pid; null when the sidecar is absent or unparseable.
            "pid": pid_from_sidecar(name),
        }),
        Probe::Unqueryable => serde_json::json!({ "session": name, "state": "unqueryable" }),
        Probe::Wedged => {
            let log = proto::socket_path(name)
                .map(|p| p.with_extension("log").display().to_string())
                .unwrap_or_default();
            serde_json::json!({ "session": name, "state": "wedged", "log": log })
        }
        Probe::Stale => serde_json::json!({ "session": name, "state": "stale" }),
        Probe::Unprobeable(e) => {
            serde_json::json!({ "session": name, "state": "unprobeable", "error": e })
        }
    }
}

/// `fno mux ls`: one row per `*.sock` in the mux dir. A proven-dead session
/// is healed away first; a stale row left is one that proof refused. Exits 0
/// even when every row is stale or unqueryable; only "no sessions" is
/// distinguishable by text, not exit code, so scripts can `grep`.
pub fn ls(json: bool) -> i32 {
    let rows = match session_rows() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("fno: {e}");
            return EXIT_ERROR;
        }
    };
    // Any config warning recorded during resolution reaches stderr via
    // main.rs's exit_mux wrapper, which covers every non-TUI mux command.
    if json {
        // Stable per-row envelope: `state` is always present; live rows carry
        // the counts. An empty listing is `[]` (never the "no sessions" prose).
        let arr: Vec<_> = rows.iter().map(session_row_json).collect();
        println!("{}", serde_json::Value::Array(arr));
        return EXIT_OK;
    }
    if rows.is_empty() {
        println!("no sessions");
        return EXIT_OK;
    }
    for row in &rows {
        let stale = row.wire_stale();
        let SessionRow { name, probe, .. } = row;
        match probe {
            Probe::Live {
                clients,
                squads,
                panes,
            } => {
                // An incompatible live server is flagged with the fix
                // that actually applies: plain restart auto-heals a pane-less
                // one; a server holding panes needs the --mux lever.
                let tail = if stale {
                    if *panes > 0 {
                        " [incompatible wire - spared; `fno agent restart --mux` restarts it]"
                    } else {
                        " [incompatible wire - `fno agent restart` auto-heals it]"
                    }
                } else {
                    ""
                };
                println!("{name}: {clients} clients, {squads} workspaces, {panes} panes{tail}")
            }
            probe => {
                if let Some(text) = tab_prune::row_text(name, probe) {
                    println!("{text}");
                }
            }
        }
    }
    EXIT_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(name: &str) -> SessionRow {
        SessionRow {
            name: name.into(),
            probe: Probe::Live {
                clients: 1,
                squads: 2,
                panes: 3,
            },
            // A live server on the current wire (not stale).
            wire_version: Some(proto::PROTO_VERSION),
        }
    }

    fn stale(name: &str) -> SessionRow {
        SessionRow {
            name: name.into(),
            probe: Probe::Stale,
            wire_version: None,
        }
    }

    fn wedged(name: &str) -> SessionRow {
        SessionRow {
            name: name.into(),
            probe: Probe::Wedged,
            wire_version: None,
        }
    }

    #[test]
    fn mux_ls_json_state_contract() {
        // The `state` string is the contract `fno agent restart --mux` reads; a wedged
        // row is what flips restart to a non-zero exit, split from the
        // (still-live) unqueryable old-build row. The serialized form is the
        // assertion surface: the ratchet holds `["field"]` indexing and
        // `.get("field")` reads, so neither belongs in new test code.
        let row = |r: &SessionRow| serde_json::to_string(&session_row_json(r)).unwrap();
        let live_row = row(&live("s"));
        let stale_row = row(&stale("s"));
        let wedged_row = row(&wedged("s"));
        assert!(live_row.contains("\"state\":\"live\""));
        assert!(stale_row.contains("\"state\":\"stale\""));
        assert!(wedged_row.contains("\"state\":\"wedged\""));
        assert!(
            wedged_row.contains("\"log\""),
            "a wedged row carries its log path"
        );
        // A wedged row is NOT live: it must never be auto-attached.
        assert!(!wedged("s").is_live());
    }
}
