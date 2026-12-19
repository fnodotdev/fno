//! Screen-manifest scrape sweep: the fallback rung of the badge lattice
//! (pane-exit > inside-leg hook > **screen-manifest** > liveness).
//!
//! G4 deleted grid screen-scraping, so an agent that never emits the per-turn
//! inside-leg hook (foreign CLIs, partial-lifecycle agents) dropped to bare
//! alive/dead. This module restores a screen-read fallback: for each
//! registry row that is mux-hosted AND hook-less, the daemon reads the pane's
//! rendered screen through the mux script API (`fno mux pane ls/read --json`,
//! the same one-shot control commands scripts use - no mux proto change, no
//! fno-agent<->fno crate dependency in either direction), evaluates the
//! provider's detection manifest ([`crate::manifest`]) against it, and stores
//! the verdict as [`state::ScreenStateReport`] on the row.
//!
//! Arbitration follows the harness capability declaration: hookless rows
//! are scraped, and rows with a hook report remain scrapable when their
//! wiring declares `screen_backstop` or no blocked producer. Readers merge
//! only a fresh blocked verdict over the hook's working/done state. The
//! locked write re-checks that declaration and the pane binding, so a stale
//! scrape cannot land on a re-homed row or a row without a backstop.
//!
//! Registry writes are change-gated: a verdict is written when the detected
//! state differs from the stored one, or when the stored stamp is due a
//! freshness refresh (half the reader TTL) - never per sweep per pane. A pane
//! that vanishes (or a mux that stops answering: panes live in the server
//! process, an unreachable server means no panes) clears the stored verdict,
//! so the badge degrades to liveness rather than pinning a stale state; a
//! dead daemon's last verdict ages out via the reader-side TTL.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use std::collections::BTreeMap;
use std::process::Command;

use serde_json::json;

use crate::events::EventEmitter;
use crate::manifest::{load_manifest, AnswerablePrompt, Manifest, Verdict};
use crate::paths::AgentsHome;
use crate::readiness::ScreenView;
use crate::state::{self, Registry, ScreenStateReport};
use crate::AgentStatus;

/// Reader-trust TTL stamped into every verdict (`ScreenStateReport::ttl_ms`).
/// Generous next to the sweep cadence (the daemon's 5s idle tick) so a live
/// daemon always refreshes well before it lapses; tight next to a human
/// glancing at a sideline after the daemon died.
pub const SCREEN_STATE_TTL_MS: u64 = 120_000;

/// Refresh a steady (unchanged) verdict's stamp once it is older than this -
/// half the TTL, so freshness never races the reader's aging gate.
const REFRESH_AFTER_SECS: u64 = SCREEN_STATE_TTL_MS / 2 / 1000;

/// One row the sweep will scrape: mux-hosted, hook-less, not terminal.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrapeTarget {
    pub name: String,
    pub provider: String,
    pub session: String,
    pub pane_id: u64,
    pub last: Option<ScreenStateReport>,
}

/// The eligibility filter (per-capability arbitration). Pure over a loaded
/// registry so the gate is unit-testable without a daemon or a mux.
pub fn scrape_targets(reg: &Registry) -> Vec<ScrapeTarget> {
    reg.entries
        .iter()
        .filter(|e| {
            // A declared screen backstop covers missing blocked hook events.
            // Non-live rows never badge from their last rendered screen.
            (e.inside_leg.is_none()
                || crate::harness_capabilities::session_state_names_no_blocked_producer(
                    e.harness_name(),
                ))
                && !matches!(
                    e.status,
                    AgentStatus::Exited
                        | AgentStatus::PermanentDead
                        | AgentStatus::Orphaned
                        | AgentStatus::Failed
                )
        })
        .filter_map(|e| {
            e.mux.as_ref().map(|m| ScrapeTarget {
                name: e.name.clone(),
                provider: e.harness_name().to_string(),
                session: m.session.clone(),
                pane_id: m.pane_id,
                last: e.screen_state.clone(),
            })
        })
        .collect()
}

/// What the sweep decided for one target.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// Nothing to write (verdict unchanged and fresh, or no evidence yet).
    Hold,
    /// Clear the stored verdict (pane gone / unreadable).
    Clear,
    /// Store this verdict.
    Write(ScreenStateReport),
}

/// True when a stored verdict's stamp is due a freshness refresh. An
/// unparseable stamp counts as due (rewriting it repairs the row).
fn stamp_due_refresh(last: &ScreenStateReport, now_secs: u64) -> bool {
    match state::rfc3339_like_to_secs(&last.at) {
        Some(at) => now_secs.saturating_sub(at) > REFRESH_AFTER_SECS,
        None => true,
    }
}

/// The write-on-change core: fold an evaluation outcome into a [`Decision`].
/// Pure so every branch is unit-testable.
///
/// - No rule matched: hold. The engine never guesses (readiness Open Question
///   #9); the stored verdict stays and ages out via its TTL if the screen
///   never matches again.
/// - `skip_state_update` rule matched (e.g. claude's ctrl+o pager): hold the
///   current state, refreshing its stamp if due so a held state does not age
///   out mid-pager.
/// - State changed: write. State unchanged: write only when the stamp is due
///   a refresh.
pub fn decide(
    last: Option<&ScreenStateReport>,
    verdict: Option<Verdict<'_>>,
    answerable: Option<AnswerablePrompt>,
    now_secs: u64,
    now_stamp: &str,
) -> Decision {
    let Some(v) = verdict else {
        return Decision::Hold;
    };
    if v.skip_state_update {
        return match last {
            // Hold: `..l.clone()` carries the prior answerable through a pager
            // hold, so the queue keeps the last-good payload while state is held.
            Some(l) if stamp_due_refresh(l, now_secs) => Decision::Write(ScreenStateReport {
                at: now_stamp.to_string(),
                seq: l.seq + 1,
                ..l.clone()
            }),
            _ => Decision::Hold,
        };
    }
    match last {
        // A changed answer payload (same blocked state, different options)
        // rewrites too, so the queue reflects a re-prompt without waiting for the
        // stamp refresh. The send-time fingerprint is still the safety authority.
        Some(l)
            if l.state == v.state
                && l.answerable == answerable
                && !stamp_due_refresh(l, now_secs) =>
        {
            Decision::Hold
        }
        _ => Decision::Write(ScreenStateReport {
            state: v.state.to_string(),
            rule: v.rule_id.to_string(),
            seq: last.map_or(1, |l| l.seq + 1),
            at: now_stamp.to_string(),
            ttl_ms: Some(SCREEN_STATE_TTL_MS),
            answerable,
        }),
    }
}

/// A lib unit test gets only the porcelain it declared: the same rule
/// `AgentsHome::from_env` applies to `$HOME` (docs/architecture/test-hermeticity.md).
/// A raw `cargo test` inherits the calling session's identity, and the installed
/// fno would act on it - its parent push mails that session a false alarm.
pub(crate) const UNDECLARED_FNO: &str =
    "/nonexistent/fno-undeclared-in-this-unit-test--set-FNO_BIN";

/// Answer `declared` when set. Otherwise `fno` in every shipped build, and a
/// path that cannot exec under `cfg!(test)` - every caller treats a spawn
/// failure as "fno missing, skip", so the refusal costs a test one skipped
/// shellout, never a production behavior change.
pub(crate) fn declared_fno<T: From<&'static str>>(declared: Option<T>) -> T {
    declared.unwrap_or_else(|| {
        if cfg!(test) {
            T::from(UNDECLARED_FNO)
        } else {
            T::from("fno")
        }
    })
}

/// The `fno` front-door binary (the Rust mux owner), same resolution as the
/// active-backlog supervisor and the Python spawn back half: `FNO_BIN`
/// overrides for tests and non-PATH installs, then the sibling of this
/// binary (every complete install ships `fno` and `fno-agent` in one bin
/// dir), then bare `fno`. `var_os` (not `var`) so a path with non-UTF-8 bytes passes through
/// to `Command` unmangled (gemini MEDIUM).
pub fn fno_bin() -> std::ffi::OsString {
    if let Some(declared) = std::env::var_os("FNO_BIN") {
        return declared;
    }
    if !cfg!(test) {
        if let Some(sibling) = std::env::current_exe()
            .ok()
            .and_then(|exe| binary_beside(&exe, "fno"))
        {
            return sibling.into_os_string();
        }
    }
    declared_fno(None)
}

/// The sibling `<name>` in `exe`'s directory, if any. `exe` is a parameter so
/// the leg is testable (bootstrap.rs's `resolve_via_sibling` does the same);
/// production passes `current_exe`. A file that cannot run yields to the next
/// leg, never answering a spawn that fails later.
fn binary_beside(exe: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    let sibling = exe.parent()?.join(name);
    is_executable_file(&sibling).then_some(sibling)
}

fn is_executable_file(p: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// One row of `fno mux pane ls --json`: the pane id, its OSC title, and the
/// registry identity the mux joined to it.
pub(crate) struct PaneLsRow {
    pub pane_id: u64,
    pub title: Option<String>,
    pub fno_id: Option<String>,
}

/// `fno mux pane ls --server <s> --json` -> one row per pane. `session: None`
/// resolves the ambient/default server (the lead-checkin prompt reader reads
/// the shared fleet server without naming it). `None` comes back when the
/// server is unreachable (no server, skewed binary, bad output) - the caller
/// treats that as "no panes", which clears verdicts: panes live in the server
/// process, so an unanswerable server has no live panes to badge.
///
/// ponytail: no subprocess timeout - the mux CLI bounds its own socket
/// reads/writes, so a wedged server errors instead of hanging; a hung
/// FNO_BIN stalls only this sweep thread (the in-flight gate skips further
/// sweeps rather than piling them up).
pub(crate) fn mux_pane_ls(bin: &std::ffi::OsStr, session: Option<&str>) -> Option<Vec<PaneLsRow>> {
    // One socket round trip, no `fno` launch; the subprocess below answers
    // only when the client could not (dir unset, server unreachable).
    if let Some(panes) = crate::runtime::mux_client::pane_ls(session) {
        return Some(
            panes
                .into_iter()
                .map(|p| PaneLsRow {
                    pane_id: p.pane_id,
                    title: p.title,
                    fno_id: p.fno_id.filter(|s| !s.is_empty()),
                })
                .collect(),
        );
    }
    let mut cmd = Command::new(bin);
    cmd.arg("mux").arg("pane").arg("ls");
    if let Some(session) = session {
        cmd.arg("--server").arg(session);
    }
    cmd.arg("--json");
    let out = cmd.output_bounded(LOCAL_SECS).ok()?;
    if !out.status.success() {
        return None;
    }
    let panes: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).ok()?;
    Some(
        panes
            .iter()
            .filter_map(|p| {
                Some(PaneLsRow {
                    pane_id: p.get("pane_id")?.as_u64()?,
                    title: p.get("title").and_then(|t| t.as_str()).map(String::from),
                    fno_id: p
                        .get("fno_id")
                        .and_then(|t| t.as_str())
                        .filter(|s| !s.is_empty())
                        .map(String::from),
                })
            })
            .collect(),
    )
}

/// `fno mux pane read <pane> [--server <s>] --json` -> the pane's rendered
/// grid text. `None` on any failure (dead pane, unreachable server).
pub(crate) fn mux_pane_read(
    bin: &std::ffi::OsStr,
    session: Option<&str>,
    pane: u64,
) -> Option<String> {
    if let Some(text) = crate::runtime::mux_client::pane_read(session, pane) {
        return Some(text);
    }
    let mut cmd = Command::new(bin);
    cmd.arg("mux").arg("pane").arg("read").arg(pane.to_string());
    if let Some(session) = session {
        cmd.arg("--server").arg(session);
    }
    cmd.arg("--json");
    let out = cmd.output_bounded(LOCAL_SECS).ok()?;
    if !out.status.success() {
        return None;
    }
    let reply: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    reply.get("text")?.as_str().map(String::from)
}

/// What the locked write should do for one row, re-checked under the registry
/// lock against the state the row is in NOW (not the snapshot the sweep read).
#[derive(Debug, Clone, PartialEq, Eq)]
enum WriteDisposition {
    /// A capability flip landed since the snapshot: the hook is senior, clear
    /// any scrape verdict so it can never shadow the hook.
    HookFlip,
    /// The row still points at the pane we scraped: apply the verdict.
    Apply,
    /// The row was re-homed or removed+recreated with the same name since the
    /// snapshot (its mux ref no longer matches what we scraped): skip, so the
    /// old pane's verdict never lands on the current pane (codex P2).
    Skip,
}

/// Decide the locked-write disposition for one row. Pure so the arbitration
/// re-checks (hook flip, mux-ref match) are unit-testable without a daemon.
fn write_disposition(e: &state::RegistryEntry, expect_ref: &(String, u64)) -> WriteDisposition {
    if e.inside_leg.is_some()
        && !crate::harness_capabilities::session_state_names_no_blocked_producer(e.harness_name())
    {
        return WriteDisposition::HookFlip;
    }
    let cur_ref = e.mux.as_ref().map(|m| (m.session.clone(), m.pane_id));
    if cur_ref.as_ref() == Some(expect_ref) {
        WriteDisposition::Apply
    } else {
        WriteDisposition::Skip
    }
}

/// One sweep pass: load -> filter -> read screens -> evaluate -> batch the
/// changed rows into one locked registry write. Synchronous by design (file
/// IO + subprocesses); the daemon runs it under `spawn_blocking` off the
/// idle tick, gated so at most one sweep is in flight.
///
/// `notify_on_blocked` (config.mux.notify_on_blocked) fires one OS
/// notification when a scraped verdict ENTERS `blocked`; the manifest path has
/// no `done`, so notify_on_done is not plumbed here.
pub fn scrape_sweep(home: &AgentsHome, emitter: &EventEmitter, notify_on_blocked: bool) {
    let Ok(reg) = state::load_registry(&home.registry_json()) else {
        return;
    };
    let targets = scrape_targets(&reg);
    if targets.is_empty() {
        return;
    }
    let bin = fno_bin();
    let override_dir = home.manifests_dir();
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let now_stamp = crate::daemon::now_rfc3339_like();

    // Per-provider manifest cache (a parse-bad manifest logs once per sweep,
    // not once per pane) and per-session pane listing (one `ls` per session).
    let mut manifests: BTreeMap<String, Option<Manifest>> = BTreeMap::new();
    let mut sessions: BTreeMap<String, Option<Vec<PaneLsRow>>> = BTreeMap::new();

    // (name, expected-mux-ref, verdict). The ref is re-verified under the
    // lock so a row removed+recreated (or re-homed to a new pane) with the
    // same name since the snapshot never gets the old pane's verdict (codex P2).
    let mut changes: Vec<(String, (String, u64), Option<ScreenStateReport>)> = Vec::new();
    for t in &targets {
        let manifest = manifests.entry(t.provider.clone()).or_insert_with(|| {
            match load_manifest(&t.provider, Some(&override_dir)) {
                Some(Ok(m)) => Some(m),
                Some(Err(e)) => {
                    // Present-but-malformed (a bad hand-authored override)
                    // fails loud in the event log, never silently falls back.
                    let _ = emitter.emit(
                        "screen_state_change",
                        &json!({"provider": t.provider, "error": e.to_string()}),
                    );
                    None
                }
                // Unknown provider: no manifest, never scraped (liveness-only).
                None => None,
            }
        });
        let Some(manifest) = manifest else {
            continue;
        };
        let panes = sessions
            .entry(t.session.clone())
            .or_insert_with(|| mux_pane_ls(&bin, Some(&t.session)));
        let evidence = panes
            .as_ref()
            .and_then(|p| p.iter().find(|r| r.pane_id == t.pane_id))
            .map(|row| {
                (
                    row.title.clone(),
                    mux_pane_read(&bin, Some(&t.session), t.pane_id),
                )
            });
        let decision = match evidence {
            // Pane absent from the listing, or its read failed: no screen to
            // trust. Clear a stored verdict; a never-badged row stays silent.
            None | Some((_, None)) => {
                if t.last.is_some() {
                    Decision::Clear
                } else {
                    Decision::Hold
                }
            }
            Some((title, Some(text))) => {
                let view = ScreenView {
                    visible_text: &text,
                    // The manifest engine reads regions of text + OSC strings;
                    // cursor position is a readiness-detector concern.
                    cursor_row: 0,
                    cursor_col: 0,
                    osc_title: title.as_deref(),
                    // The mux surfaces titles (PaneInfo.title) but not OSC 9;4
                    // progress; no bundled rule reads osc_progress today.
                    osc_progress: None,
                };
                let (verdict, answerable) = match manifest.evaluate_answerable(&view) {
                    Some((v, a)) => (Some(v), a),
                    None => (None, None),
                };
                decide(t.last.as_ref(), verdict, answerable, now_secs, &now_stamp)
            }
        };
        let expect_ref = (t.session.clone(), t.pane_id);
        match decision {
            Decision::Hold => {}
            Decision::Clear => changes.push((t.name.clone(), expect_ref, None)),
            Decision::Write(rep) => changes.push((t.name.clone(), expect_ref, Some(rep))),
        }
    }
    if changes.is_empty() {
        return;
    }
    // Badge-transition notify intents: (agent name, matched rule).
    // Captured under the flock from prev-vs-new screen_state; fired after the
    // write so a slow notifier can never stall the sweep.
    let mut blocked_notifs: Vec<(String, String)> = Vec::new();
    let write = state::update_registry(&home.registry_json(), |r| {
        for (name, expect_ref, rep) in &changes {
            if let Some(e) = r.find_mut(name) {
                match write_disposition(e, expect_ref) {
                    WriteDisposition::HookFlip => e.screen_state = None,
                    WriteDisposition::Apply => {
                        if notify_on_blocked {
                            if let Some(new_rep) = rep {
                                let prev_blocked = e
                                    .screen_state
                                    .as_ref()
                                    .is_some_and(|s| s.state == "blocked");
                                if new_rep.state == "blocked" && !prev_blocked {
                                    blocked_notifs.push((name.clone(), new_rep.rule.clone()));
                                }
                            }
                        }
                        e.screen_state = rep.clone();
                    }
                    WriteDisposition::Skip => {}
                }
            }
        }
    });
    if write.is_err() {
        return; // nothing published; next sweep retries
    }
    for (name, rule) in blocked_notifs {
        crate::daemon::notify_transition(name, rule);
    }
    for (name, _, rep) in &changes {
        let _ = emitter.emit(
            "screen_state_change",
            &json!({
                "name": name,
                "state": rep.as_ref().map(|r| r.state.clone()),
                "rule": rep.as_ref().map(|r| r.rule.clone()),
                "seq": rep.as_ref().map(|r| r.seq),
                "cleared": rep.is_none(),
            }),
        );
    }
}

/// The authority `detect explain` names for a row, folded through the shared
/// [`crate::wait::effective_state`] lattice the daemon waits on, so this
/// diagnostic cannot report hook or liveness where a fresh screen blocked
/// verdict outranks the leg for a no-blocked-producer harness. Under an
/// inside-leg report, `"screen"` is always that merge.
pub(crate) fn explain_rung(e: &state::RegistryEntry, now_secs: u64) -> &'static str {
    if matches!(e.status, AgentStatus::Exited | AgentStatus::PermanentDead) {
        return "pane-exit";
    }
    let (_, authority) = crate::wait::effective_state(e, now_secs);
    authority
}

/// The hidden `fno-agent detect` debug command (precedent: the hidden `claim`
/// command - matched with `matches!` in bin/client.rs, out of CLIENT_COMMAND_USAGE
/// and the routable-command parity guard). `detect explain <agent>` prints which
/// authority currently badges the agent and, for screen-manifest, the matched
/// rule + stored verdict + age. Read-only over the registry; no live
/// re-evaluation in v1.
pub fn run_detect(args: &[String]) -> i32 {
    let (Some("explain"), Some(name)) = (args.first().map(String::as_str), args.get(1)) else {
        eprintln!("usage: fno-agent detect explain <agent>");
        return 2;
    };
    let home = AgentsHome::from_env();
    let reg = match state::load_registry(&home.registry_json()) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("fno-agent: detect: registry read failed: {e}");
            return 1;
        }
    };
    let Some(entry) = reg.find(name) else {
        eprintln!("fno-agent: detect: no such agent: {name}");
        return 1;
    };
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let age = |stamp: &str| -> String {
        match state::rfc3339_like_to_secs(stamp) {
            Some(at) => format!("{}s", now_secs.saturating_sub(at)),
            None => format!("unparseable stamp {stamp:?}"),
        }
    };
    println!("agent: {} (provider {})", entry.name, entry.harness_name());
    // Authority names fold through the shared effective_state lattice
    // (explain_rung): pane-exit tops the ladder, and the inside-leg branch
    // defers its decision so a fresh screen blocked verdict for a
    // no-blocked-producer harness reports as "screen".
    if matches!(
        entry.status,
        AgentStatus::Exited | AgentStatus::PermanentDead
    ) {
        println!("authority: pane-exit (status {:?})", entry.status);
    } else if let Some(leg) = &entry.inside_leg {
        if explain_rung(entry, now_secs) == "screen" {
            let Some(ss) = &entry.screen_state else {
                // Unreachable: effective_state answers "screen" under a leg
                // only for a fresh blocked verdict, which requires the row.
                return 1;
            };
            println!(
                "authority: screen (rule {:?} -> {}, seq {}, age {}, ttl {:?}ms; \
                 outranks the {:?} inside-leg report for a harness whose \
                 wiring names no blocked producer)",
                ss.rule,
                ss.state,
                ss.seq,
                age(&ss.at),
                ss.ttl_ms,
                leg.state
            );
        } else if leg.is_live_at(now_secs) {
            println!(
                "authority: hook (inside-leg report: state {:?}, seq {}, age {})",
                leg.state,
                leg.seq,
                age(&leg.received_at)
            );
        } else {
            let no_producer = crate::harness_capabilities::session_state_names_no_blocked_producer(
                entry.harness_name(),
            );
            println!(
                "authority: liveness (hook report lapsed: seq {}, age {}; {})",
                leg.seq,
                age(&leg.received_at),
                if no_producer {
                    "the screen rung owns blocked for this harness, but no \
                     fresh blocked verdict stands here"
                } else {
                    "row is hook-capable so the screen-manifest rung stays off"
                }
            );
        }
    } else if let Some(ss) = &entry.screen_state {
        if ss.is_live_at(now_secs) {
            println!(
                "authority: screen-manifest (rule {:?} -> state {:?}, seq {}, age {}, ttl {:?}ms)",
                ss.rule,
                ss.state,
                ss.seq,
                age(&ss.at),
                ss.ttl_ms
            );
        } else {
            println!(
                "authority: liveness (scrape verdict lapsed: rule {:?}, age {})",
                ss.rule,
                age(&ss.at)
            );
        }
    } else {
        println!("authority: liveness (no hook report, no scrape verdict)");
    }
    0
}

#[cfg(test)]
#[path = "scrape_tests.rs"]
mod tests;
