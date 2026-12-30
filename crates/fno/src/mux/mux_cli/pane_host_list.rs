//! `fno mux pane ls --all`: the host-wide live-pane list.
//!
//! One source of truth for "which panes are live, and who holds them".
//! Every session's server is asked for its pane table (`PaneLs`, the same
//! fan-out `workspace prune`'s `live_tabs` uses), and a session whose
//! server did not answer falls back to its keeper sockets, where a
//! surviving keeper still holds the pty child. A pane whose server
//! answered wins over its keeper row: the same pane holds BOTH rows while
//! its server lives (measured 2026-11-30 - keeper rows outnumber server
//! rows on a live host, so the keeper tier also adds panes no server can
//! name). Moved out of mux_cli under the file-budget gate, like the
//! keeper listing beside it.

use super::*;
use crate::pid::Pid;
use crate::pty::keeper_identify_over;
use serde::Serialize;

/// One row of the host-wide list. `pane` is `None` only for a
/// session-level `unqueryable` row: its server answered nothing and no
/// keeper names a pane, so no pane id is knowable, and a listing that
/// invented one would be guessing in the column a reader filters on.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct HostPaneRow {
    pub session: String,
    pub pane: Option<u64>,
    /// `live` (its server answered), `keeper` (its server did not, a
    /// keeper holds the child alive), `stale` (keeper socket, child gone),
    /// or `unqueryable` (no server answer, no keeper row). A pane
    /// mid-teardown still reads `live` from its server; the word does not
    /// hide that leg, the server's own contract names it.
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub holder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_pid: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale_reason: Option<String>,
}

/// One keeper socket row the union consumes, already decoded and
/// classified by the caller (the caller owns the sockets; this stays
/// pure). `lane` rides along so the union can refuse a lane that hosts no
/// pane instead of trusting the walker.
pub(crate) struct KeeperPaneRow {
    pub lane: &'static str,
    pub session: String,
    pub pane: Option<u64>,
    pub child_pid: Option<u64>,
    pub cwd: Option<String>,
    /// Set by the caller when the child pid is gone (the same probe the
    /// keeper listing prints), or when the keeper reported no child at
    /// all, which is a fact about the keeper, never a liveness verdict.
    pub stale_reason: Option<String>,
}

/// The typed fields the union reads from a keeper Identify reply, parsed
/// once. The reply's remaining fields are the keeper listing's business.
#[derive(serde::Deserialize)]
struct KeeperReply {
    #[serde(default)]
    child_pid: Option<u64>,
    #[serde(default)]
    cwd: Option<String>,
}

/// The union: server rows win their panes, keeper rows fill the sessions
/// the servers could not answer, and a session with neither reads as one
/// `unqueryable` row naming the probe cause. Pure, so the single-count
/// invariant and the state words are unit-testable without sockets.
pub(crate) fn union_rows(
    answered: Vec<(String, Vec<proto::PaneInfo>)>,
    keeper: Vec<KeeperPaneRow>,
    unanswered: Vec<(String, &'static str, String)>,
    holders: &[(String, u64, String)],
) -> Vec<HostPaneRow> {
    let mut rows: Vec<HostPaneRow> = Vec::new();
    let mut answered_sessions: Vec<String> = Vec::new();
    for (session, panes) in answered {
        for p in panes {
            rows.push(HostPaneRow {
                session: session.clone(),
                pane: Some(p.pane_id),
                state: "live",
                holder: p.fno_id.clone(),
                child_pid: p.child_pid.map(u64::from),
                cwd: Some(p.cwd.clone()),
                title: p.title.clone(),
                tab: p.tab_name.clone(),
                stale_reason: None,
            });
        }
        answered_sessions.push(session);
    }
    for k in keeper {
        // A lane that hosts no pane is not a pane: the threads dir carries
        // pane-less thread keepers, and a pane listing must not count one.
        if k.lane != "pane" {
            continue;
        }
        // The server row wins. The same pane holds a server row AND a
        // keeper socket while its server answers; emitting both would
        // double-count one pane under one question.
        if answered_sessions.iter().any(|s| *s == k.session) {
            continue;
        }
        let holder = k.pane.and_then(|pane| {
            holders
                .iter()
                .find(|(s, p, _)| *s == k.session && *p == pane)
                .map(|(_, _, name)| name.clone())
        });
        rows.push(HostPaneRow {
            session: k.session,
            pane: k.pane,
            state: if k.stale_reason.is_some() {
                "stale"
            } else {
                "keeper"
            },
            holder,
            child_pid: k.child_pid,
            cwd: k.cwd,
            title: None,
            tab: None,
            stale_reason: k.stale_reason,
        });
    }
    for (session, cause, detail) in unanswered {
        if answered_sessions.iter().any(|s| *s == session) {
            continue;
        }
        if rows
            .iter()
            .any(|r| r.session == session && r.pane.is_some())
        {
            // A keeper row already spoke for this session's panes.
            continue;
        }
        rows.push(HostPaneRow {
            session,
            pane: None,
            state: "unqueryable",
            holder: None,
            child_pid: None,
            cwd: None,
            title: None,
            tab: None,
            stale_reason: Some(if detail.is_empty() {
                cause.to_string()
            } else {
                format!("{cause}: {detail}")
            }),
        });
    }
    rows.sort_by(|a, b| (&a.session, a.pane).cmp(&(&b.session, b.pane)));
    rows
}

/// The keeper socket files under the panes dir (the pane lane). The
/// threads lane hosts no pane, so a pane listing never walks it.
fn keeper_socket_files() -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(crate::pty::keeper_dir()) else {
        return Vec::new();
    };
    let mut out: Vec<std::path::PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "sock").unwrap_or(false))
        .collect();
    out.sort();
    out
}

/// (session, pane id, agent name) rows for keeper-row holder naming, from
/// the registry's own `mux` join. The registry is enrichment, never the
/// answer: an unreadable or absent registry empties the column with one
/// stderr line, it never fails the listing.
fn holder_joins() -> Vec<(String, u64, String)> {
    let raw = match crate::registry_read::registry_text(&crate::agents_view::registry_path()) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("fno mux pane: registry unreadable ({e}); holder stays empty");
            return Vec::new();
        }
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let Some(rows) = crate::agents_view::derive_rows(&raw, now) else {
        eprintln!("fno mux pane: registry malformed; holder stays empty");
        return Vec::new();
    };
    rows.into_iter()
        .filter_map(|r| r.mux.map(|(s, p)| (s, p, r.name)))
        .collect()
}

/// Keeper rows for the sessions the servers could not answer: walk the
/// pane-lane keeper sockets whose stem names an unanswered session, probe
/// each keeper, and classify the child's liveness with the same probe the
/// keeper listing prints. A keeper holding no child is a fact about the
/// keeper; it is never a liveness verdict.
fn keeper_rows_for(unreachable: &[(String, &'static str, String)]) -> Vec<KeeperPaneRow> {
    let unanswered_sessions: Vec<String> = unreachable.iter().map(|(s, _, _)| s.clone()).collect();
    let mut keeper: Vec<KeeperPaneRow> = Vec::new();
    for path in keeper_socket_files() {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let Some((session, key)) = stem.rsplit_once('-') else {
            continue;
        };
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if !unanswered_sessions.iter().any(|s| *s == session) {
            continue;
        }
        let pane = key.parse::<u64>().ok();
        let reply = std::os::unix::net::UnixStream::connect(&path)
            .ok()
            .and_then(keeper_identify_over)
            .and_then(|v| serde_json::from_value::<KeeperReply>(v).ok());
        let (child_pid, cwd, stale_reason) = match reply {
            None => (
                None,
                None,
                Some("no identify answer inside the timeout".to_string()),
            ),
            Some(r) => {
                let stale_reason = match r.child_pid {
                    // Signal 0 is the existence probe, the same one the
                    // keeper listing prints.
                    Some(pid) if Pid::try_from(pid).is_ok_and(|p| !p.probe()) => {
                        Some(format!("child pid {pid} is gone"))
                    }
                    None => Some("keeper reported no child pid".to_string()),
                    _ => None,
                };
                (r.child_pid, r.cwd, stale_reason)
            }
        };
        keeper.push(KeeperPaneRow {
            lane: "pane",
            session: session.to_string(),
            pane,
            child_pid,
            cwd,
            stale_reason,
        });
    }
    keeper
}

/// `fno mux pane ls --all`: one row per pane across every session on this
/// host. Read-only. Exits 0 even when rows are stale or unqueryable, like
/// `mux ls`; only an unreadable session dir exits nonzero.
pub(crate) fn pane_host_list(
    json: bool,
    fno_id: Option<&str>,
    session_filter: Option<&str>,
) -> i32 {
    let names = match session_names() {
        Ok(n) => n,
        Err(e) => {
            eprintln!("fno: {e}");
            return EXIT_ERROR;
        }
    };
    let mut answered: Vec<(String, Vec<proto::PaneInfo>)> = Vec::new();
    let mut unreachable: Vec<(String, &'static str, String)> = Vec::new();
    for name in names {
        let sock = match proto::socket_path(&name) {
            Ok(p) => p,
            Err(e) => {
                unreachable.push((name, "unprobeable", e));
                continue;
            }
        };
        match control_roundtrip(&sock, &name, ControlCommand::PaneLs) {
            Ok(ServerMsg::PaneList { panes }) => answered.push((name, panes)),
            _ => {
                // The same classification the prune sweep prints: the
                // cause word, the detail only when the failure was ours.
                let (cause, detail) = match probe(&sock) {
                    Probe::Stale => ("stale", String::new()),
                    Probe::Wedged => ("wedged", String::new()),
                    // It answers Query but not PaneLs (an older build):
                    // alive, so the word says so without a kill command.
                    Probe::Live { .. } | Probe::Unqueryable => ("unqueryable", String::new()),
                    Probe::Unprobeable(e) => ("unprobeable", e),
                };
                unreachable.push((name, cause, detail));
            }
        }
    }
    // Keeper fallback only for sessions the servers could not answer.
    let keeper = keeper_rows_for(&unreachable);
    let holders = holder_joins();
    let mut rows = union_rows(answered, keeper, unreachable, &holders);
    if let Some(want) = fno_id {
        // The row's holder IS its registry identity (server-joined on
        // live rows, registry-joined on keeper rows), so the filter is
        // holder equality.
        rows.retain(|r| r.holder.as_deref() == Some(want));
    }
    if let Some(want) = session_filter {
        rows.retain(|r| r.session == want);
    }
    if json {
        println!(
            "{}",
            serde_json::to_string(&rows).unwrap_or_else(|_| "[]".into())
        );
    } else if rows.is_empty() {
        println!("no panes");
    } else {
        for r in &rows {
            let pane = r.pane.map(|p| p.to_string()).unwrap_or_else(|| "-".into());
            let holder = r.holder.as_deref().unwrap_or("-");
            let pid = r
                .child_pid
                .map(|p| p.to_string())
                .unwrap_or_else(|| "-".into());
            let cwd = r.cwd.as_deref().unwrap_or("-");
            let tab = r.tab.as_deref().unwrap_or("-");
            let title = r.title.as_deref().unwrap_or("-");
            let reason = r
                .stale_reason
                .as_deref()
                .map(|s| format!(" ({s})"))
                .unwrap_or_default();
            println!(
                "session {} pane {} state {} holder {} pid {} cwd {} tab {} title {}{}",
                r.session, pane, r.state, holder, pid, cwd, tab, title, reason
            );
        }
    }
    EXIT_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One live-server pane row. Only the fields the union reads are
    /// set; the rest stay at the type's defaults-by-hand.
    fn pane(id: u64, fno: Option<&str>) -> proto::PaneInfo {
        proto::PaneInfo {
            pane_id: id,
            squad_id: 0,
            squad_name: None,
            tab_id: 1,
            cwd: "/main".into(),
            pane_cwd: None,
            child_pid: Some(1000 + id as u32),
            title: None,
            pristine_idle_shell: false,
            shell_idle: false,
            tab_name: None,
            tab_ordinal: None,
            fno_id: fno.map(|s| s.to_string()),
            orphaned_worker: false,
            release: None,
            harness_session_id: None,
            predecessor_session_ids: Vec::new(),
            forked_from_session_id: None,
            name: None,
            portal: None,
            host: None,
        }
    }

    fn keeper(session: &str, pane_id: u64, lane: &'static str) -> KeeperPaneRow {
        KeeperPaneRow {
            lane,
            session: session.to_string(),
            pane: Some(pane_id),
            child_pid: Some(9),
            cwd: None,
            stale_reason: None,
        }
    }

    /// AC3-HP: the union reads every source once, the server row wins
    /// its pane, and each state word lands where the sources say.
    #[test]
    fn all_union_dedups_and_classifies() {
        let answered = vec![(
            "main".to_string(),
            vec![pane(1000, Some("t-abc")), pane(1010, None)],
        )];
        // A keeper row for the ANSWERED session is the double-count case.
        let mut dead_pane = keeper("dead", 55, "pane");
        dead_pane.child_pid = Some(9);
        let mut dead_stale = keeper("dead", 56, "pane");
        dead_stale.stale_reason = Some("child pid 7 is gone".to_string());
        let rows = union_rows(
            answered,
            vec![keeper("main", 1000, "pane"), dead_pane, dead_stale],
            vec![("gone".to_string(), "stale", String::new())],
            &[("dead".to_string(), 55, "t-worker".to_string())],
        );
        assert_eq!(
            rows.len(),
            5,
            "2 live + 1 keeper + 1 stale + 1 session-level unqueryable; the answered session's keeper row is dropped: {rows:?}"
        );
        let live: Vec<_> = rows.iter().filter(|r| r.state == "live").collect();
        assert_eq!(live.len(), 2);
        assert!(live.iter().all(|r| r.session == "main"));
        assert_eq!(
            live.first().and_then(|r| r.holder.as_deref()),
            Some("t-abc")
        );
        let held = rows.iter().find(|r| r.pane == Some(55)).unwrap();
        assert_eq!(held.state, "keeper");
        assert_eq!(
            held.holder.as_deref(),
            Some("t-worker"),
            "registry join names the holder"
        );
        let stale = rows.iter().find(|r| r.pane == Some(56)).unwrap();
        assert_eq!(stale.state, "stale");
        assert_eq!(
            rows.iter()
                .find(|r| r.state == "unqueryable")
                .map(|r| (r.session.as_str(), r.pane)),
            Some(("gone", None)),
            "an answered-nothing session with no keeper row reads as one session-level row"
        );
    }

    /// AC3-EDGE: a lane that hosts no pane emits nothing, and a
    /// thread-keeper session with no pane rows never leaks into the list.
    #[test]
    fn all_union_skips_thread_lane() {
        let rows = union_rows(Vec::new(), vec![keeper("ag", 3, "thread")], Vec::new(), &[]);
        assert!(rows.is_empty(), "thread rows are not panes: {rows:?}");
    }
}
