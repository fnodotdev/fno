use crate::harness::{AsHarness, Harness};
use crate::harness_capabilities::HarnessContract;
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResumeRoute {
    ClientResume,
    ServerResume,
    TerminalExec,
    /// An exited thread row whose keeper lane carries a proven same-id
    /// revival (`resume_session_id`): the door routes it to
    /// `keeper_revival::revive`.
    KeeperRevive,
    /// An exited muse thread row: the fno-owned `muse serve` host relaunches
    /// on the same session id after the probe proves the old host is gone
    /// (`muse::thread::revive`).
    MuseHostResume,
    Refused(String),
}

/// Whether the packaged contract gives this harness's keeper lane a proven
/// same-id revival: `[harness.<h>.keeper]` lists `resume_session_id`. The
/// one read the manual resume door and the boot pass share, so they cannot
/// disagree.
pub(crate) fn keeper_carries_revival(contract: &HarnessContract, harness: &str) -> bool {
    contract
        .capabilities(harness)
        .ok()
        .and_then(|caps| caps.keeper.as_ref())
        .map(|keeper| {
            keeper
                .carries
                .iter()
                .any(|axis| axis == "resume_session_id")
        })
        .unwrap_or(false)
}

pub(crate) fn resume_route(
    harness: &str,
    substrate: Option<&str>,
    has_mux_ref: bool,
    caller_has_terminal: bool,
    name: &str,
    session_id: &str,
    contract: &HarnessContract,
) -> ResumeRoute {
    let conversion = match contract.conversion(harness) {
        Ok(conversion) => conversion,
        Err(_) => {
            return ResumeRoute::Refused(format!(
                "fno agent session resume: harness {} resume not supported by this fno version.",
                crate::client_commands::py_repr_str(harness)
            ));
        }
    };

    if substrate == Some("thread") {
        return match conversion.strategy.as_str() {
            "client-resume" => ResumeRoute::ClientResume,
            "server-resume" => ResumeRoute::ServerResume,
            "unsupported" => ResumeRoute::Refused(format!(
                "fno agent session resume: {name}: {}",
                conversion.refusal
            )),
            "keeper-rebind" => {
                let carries_revival = keeper_carries_revival(contract, harness);
                if carries_revival {
                    return ResumeRoute::KeeperRevive;
                }
                let form = contract
                    .render_session_argv_raw(harness, "interactive_resume", Some(session_id))
                    .map(|argv| argv.join(" "))
                    .unwrap_or_else(|_| format!("{harness} interactive_resume"));
                ResumeRoute::Refused(format!(
                    "fno agent session resume: {name}: the {harness} keeper lane has no proven \
                     same-id revival yet ([harness.{harness}.keeper] does not carry \
                     resume_session_id); from a terminal, {form} resumes it by hand"
                ))
            }
            "host-resume" => ResumeRoute::MuseHostResume,
            strategy => ResumeRoute::Refused(format!(
                "fno agent session resume: {name}: unknown {harness} resume strategy {strategy:?}"
            )),
        };
    }

    if caller_has_terminal {
        ResumeRoute::TerminalExec
    } else if !has_mux_ref && conversion.strategy == "client-resume" {
        // No terminal needed: the wake route attaches a live session or
        // relaunches an exited one on a thread.
        ResumeRoute::ClientResume
    } else if has_mux_ref {
        ResumeRoute::Refused(format!(
            "fno agent session resume: {name}: this exited row still records a mux pane; run fno agent session resume {name} from a terminal"
        ))
    } else {
        ResumeRoute::Refused(format!(
            "fno agent session resume: {name}: the {harness} resume form is a terminal program and this caller has no terminal; run fno agent session resume {name} from a terminal"
        ))
    }
}

/// Which harnesses the resume door can render an in-terminal resume form
/// for, read off the packaged contract - the same read the route resolver
/// and the identity check key on, so they cannot disagree.
pub(crate) fn interactive_resume_supported(provider: &str) -> bool {
    crate::harness_capabilities::HarnessContract::packaged()
        .ok()
        .and_then(|contract| {
            contract.capabilities(provider).ok().and_then(|caps| {
                caps.resume_strategy
                    .forms
                    .get("interactive_resume")
                    .map(|form| form.kind != "unsupported")
            })
        })
        .unwrap_or(false)
}

/// The folder that a session without a client resume comes back in. For codex
/// it is the sandbox's workspace, so the row alone does not name it.
pub(crate) fn recorded_folder(harness: &str, entry: &Value, shown: &str) -> Result<String, i32> {
    let session = crate::client_commands::resume_session_id(entry, harness);
    if harness.as_harness() != Harness::Codex || session.is_empty() || shown.is_empty() {
        return Ok(shown.to_string());
    }
    crate::launch_access::folder(session, shown).map_err(|why| {
        eprintln!(
            "fno agent session resume: the folder of codex session {session} is unread ({why}); \
             name it with --cwd <path>"
        );
        13
    })
}

pub(crate) fn print_resume_command(
    name: &str,
    entry: &Value,
    harness: &str,
    form_session_id: &str,
    cwd_override: Option<&str>,
    home: &crate::paths::AgentsHome,
    contract: &HarnessContract,
    route: &ResumeRoute,
) -> i32 {
    let form_session_id = if harness.as_harness() == Harness::Claude {
        // Claude's short id is a transport key; its resume command needs the UUID.
        entry
            .get("claude_session_uuid")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .or_else(|| {
                entry
                    .get("harness_session_id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
            })
            .unwrap_or(form_session_id)
    } else {
        form_session_id
    };
    if form_session_id.is_empty() {
        eprintln!(
            "fno agent session resume: agent {} has no recorded session_id for harness {}.",
            crate::client_commands::py_repr_str(name),
            crate::client_commands::py_repr_str(harness)
        );
        return 13;
    }
    let row_name = entry
        .get("name")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(name);
    let client_resume = contract
        .conversion(harness)
        .map(|conversion| conversion.strategy.as_str() == "client-resume")
        .unwrap_or(false);
    let recorded_cwd = entry.get("cwd").and_then(Value::as_str).unwrap_or("");
    let cwd = if let Some(asked) = cwd_override {
        asked.to_string()
    } else if client_resume {
        let claude_uuid = entry
            .get("claude_session_uuid")
            .and_then(Value::as_str)
            .unwrap_or("");
        crate::reentry::resolve_resume_cwd(
            &crate::claude_ask::ClaudeHome::from_env(),
            recorded_cwd,
            claude_uuid,
        )
        .to_string_lossy()
        .into_owned()
    } else {
        match recorded_folder(harness, entry, recorded_cwd) {
            Ok(folder) => folder,
            Err(code) => return code,
        }
    };
    if cwd.is_empty() {
        return crate::resume_gate::missing_cwd_refusal(name, form_session_id);
    }
    let argv = if harness.as_harness() == Harness::Codex {
        crate::pane_relaunch::build_resume_argv_tokens_split(
            harness,
            form_session_id,
            Some(&cwd),
            true,
        )
    } else {
        contract
            .render_session_argv_raw(harness, "interactive_resume", Some(form_session_id))
            .ok()
    };
    let Some(mut argv) = argv else {
        if let ResumeRoute::Refused(line) = route {
            eprintln!("{line}");
        } else {
            eprintln!(
                "fno agent session resume: harness {} resume contract is invalid.",
                crate::client_commands::py_repr_str(harness)
            );
        }
        return 13;
    };
    let codex_route_outcome =
        crate::codex_route::resume_route(harness, entry, Path::new(&cwd), &mut argv);
    if let Some(code) = crate::codex_route::resume_verdict(&codex_route_outcome, entry, row_name) {
        return code;
    }
    let mut print_env = match &codex_route_outcome {
        Some(Ok(Some(route))) => route.env_masked(),
        _ => Vec::new(),
    };
    if client_resume {
        match crate::reentry::resolve_reentry(
            &home.registry_json(),
            row_name,
            crate::reentry::ReentryTransition::Resume,
            None,
            Some(&cwd),
        ) {
            Ok(plan) => {
                let plan = plan.carry_pins(&mut argv);
                carry_recorded_mode(&mut argv, entry);
                if let Some(path) = plan.route_settings_path.as_deref() {
                    if !path.is_empty() && !argv.iter().any(|token| token == "--settings") {
                        argv.splice(1..1, ["--settings".to_string(), path.to_string()]);
                    }
                }
                print_env.extend(
                    plan.env
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone())),
                );
            }
            Err(reason) => {
                let reason = reason.lines().next().unwrap_or("re-entry plan unavailable");
                eprintln!(
                    "fno agent session resume: {reason}; printing the declared contract command only."
                );
            }
        }
    }
    let identity = if client_resume || codex_route_outcome.is_some() {
        match crate::pane_relaunch::mesh_identity_assignments(
            entry.get("name").and_then(Value::as_str).unwrap_or(name),
            harness,
            entry.get("node").and_then(Value::as_str),
        ) {
            Ok(identity) => identity,
            Err(reason) => {
                eprintln!("fno agent session resume: {reason}; refusing an unattributable resume");
                return 13;
            }
        }
    } else {
        Vec::new()
    };
    let mut printable = Vec::new();
    if !identity.is_empty() || !print_env.is_empty() {
        printable.push("env".to_string());
    }
    printable.extend(identity);
    printable.extend(crate::pane_relaunch::env_prefixed(&print_env, &argv));
    let printable = if harness.as_harness() == Harness::Codex {
        match crate::harness_capabilities::compose_pre_exec(
            harness,
            "interactive_resume",
            printable,
        ) {
            Ok(argv) => argv,
            Err(_) => {
                eprintln!(
                    "fno agent session resume: harness {} resume contract is invalid.",
                    crate::client_commands::py_repr_str(harness)
                );
                return 13;
            }
        }
    } else {
        printable
    };
    crate::pane_relaunch::print_relaunch_command(None, &cwd, &printable, &[], row_name);
    0
}

/// A respawn plan's argv holds no mode to copy, yet the printed line is a
/// `claude --resume` that starts on the ambient mode, so read the row itself.
fn carry_recorded_mode(argv: &mut Vec<String>, entry: &Value) {
    if argv.iter().any(|token| token == "--permission-mode") {
        return;
    }
    let mode = entry
        .get("requested_permission_mode")
        .and_then(Value::as_str)
        .filter(|mode| !mode.is_empty());
    if let Some(mode) = mode {
        argv.push("--permission-mode".to_string());
        argv.push(mode.to_string());
    }
}

#[cfg(test)]
#[path = "resume_route_tests.rs"]
mod tests;
