//! `spawn-remote`: the cross-host spawn relay command. One ssh hop runs the
//! spawn ON the target host: the remote machine's own `fno agent spawn`
//! answers with its own gate, registry, config, and lanes, and its output
//! and exit code pass through byte-verbatim. A target whose host normalizes
//! to this machine strips the `@host` and execs the local front door, so
//! the local command's refusals stay the only voice. No store lane and no
//! queue: a spawn is a command execution, not a payload; an unreachable
//! host fails loudly and the caller retries.
//!
//! The sending machine's spawn gate admits the caller before the claim,
//! and a held fleet incident stop refuses the relay before the hop,
//! journaling the same row every lane emits. A `--cwd` or `--add-dir`
//! value names a path ON THE TARGET HOST: the relay forwards
//! byte-verbatim and the remote command validates.

use crate::mail_remote::fno_binary;
use fno_mail::address::normalize_host;
use fno_mail::address::{split_target, TargetError};
use std::ffi::OsString;
use std::process::Command;

/// What the relay execs, decided without touching the network. Pure, so the
/// same-host and cross-host shapes are testable without ssh.
pub struct SpawnPlan {
    /// The target host, normalized.
    pub host: String,
    /// True when the target is this machine: exec the stripped argv locally.
    pub same_host: bool,
    /// The remote (or local-forward) command words, beginning `agents spawn`.
    pub words: Vec<String>,
}

/// Build the plan from the relay tail (everything after `spawn-remote`).
/// `local_host` arrives pre-resolved, so tests pin the shapes without env
/// reads. The address rides in one of two slots: a `--name` value with an
/// `@host` part, or a bare `--machine <host>` pin, which keeps the
/// default name. `--machine` beside a plain `--name` is legal: the name
/// rides and the pin carries the host. Every other word rides in order.
/// `--name @<host>` drops the flag from the exec'd words, so the remote slug
/// mint answers and no recursion survives the strip.
pub fn spawn_plan(args: &[String], local_host: &str) -> Result<SpawnPlan, String> {
    let mut name_at: Option<(usize, String, usize)> = None;
    let mut machine_at: Option<(usize, String, usize)> = None;
    let mut i = 0;
    while i < args.len() {
        let word = args[i].as_str();
        // `taken` is the flag's argv span: the bare form is two slots
        // (flag, value), the typer equals spelling is one.
        let mut hit = |v: &str, taken: usize| -> Result<(), String> {
            if v.contains('@') && name_at.is_some() {
                return Err("spawn takes one cross-host --name".to_string());
            }
            if v.contains('@') {
                name_at = Some((i, v.to_string(), taken));
            }
            Ok(())
        };
        let mut pin = |v: &str, taken: usize| -> Result<(), String> {
            if machine_at.is_some() {
                return Err("spawn takes one --machine".to_string());
            }
            machine_at = Some((i, v.to_string(), taken));
            Ok(())
        };
        if word == "--name" {
            let value = args
                .get(i + 1)
                .ok_or_else(|| "--name needs a value".to_string())?;
            hit(&value, 2)?;
            i += 2;
        } else if let Some(v) = word.strip_prefix("--name=") {
            hit(v, 1)?;
            i += 1;
        } else if word == "--machine" {
            let value = args
                .get(i + 1)
                .ok_or_else(|| "--machine needs a host".to_string())?;
            pin(&value, 2)?;
            i += 2;
        } else if let Some(v) = word.strip_prefix("--machine=") {
            pin(v, 1)?;
            i += 1;
        } else {
            i += 1;
        }
    }
    if name_at.is_some() && machine_at.is_some() {
        return Err("spawn takes one cross-host address: --machine <host> or \
             --name <name>@<host>, not both"
            .to_string());
    }
    let machine_pin = machine_at.is_some();
    let Some((idx, value, taken)) = name_at.or(machine_at) else {
        return Err(
            "usage: fno agent spawn --machine <host> | --name <name>@<host> \
             [args...] <prompt>"
                .to_string(),
        );
    };
    let (name, host) = if machine_pin {
        if value.is_empty() || value.contains('@') {
            return Err(format!("--machine takes a bare host, got {value:?}"));
        }
        (String::new(), value)
    } else if let Some(rest) = value.strip_prefix('@') {
        if rest.is_empty() {
            return Err(TargetError { target: value }.to_string());
        }
        (String::new(), rest.to_string())
    } else {
        split_target(&value)?
    };
    let host = normalize_host(&host);
    let same_host = host == normalize_host(local_host);
    // The --name value loses its @host part; the flag disappears when the
    // name is empty. Every other word keeps its order byte-verbatim.
    let mut words: Vec<String> = vec!["agents".to_string(), "spawn".to_string()];
    for (i, word) in args.iter().enumerate() {
        if i == idx {
            if !name.is_empty() {
                words.push("--name".to_string());
                words.push(name.clone());
            }
        } else if !(taken == 2 && i == idx + 1) {
            words.push(word.clone());
        }
    }
    Ok(SpawnPlan {
        host,
        same_host,
        words,
    })
}

/// The relay words that carry a parent session across the ssh hop, empty
/// when no edge resolved. One flag: the child row reads the session id; the
/// parent's harness and cwd stay local facts.
fn parent_edge_args(session: Option<&str>) -> Vec<String> {
    match session.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => vec!["--spawned-by".to_string(), s.to_string()],
        None => Vec::new(),
    }
}

/// Binary-direct entry from `fno-agent spawn-remote <tail...>`, where the
/// tail is the spawn argv after the command word. This road skips the
/// client's placement relay, so a thread's placement refuses before the hop:
/// the far host would open the portal in its own mux.
pub fn run_direct(args: &[String]) -> i32 {
    // The incident stop refuses and journals before the placement guard:
    // a held stop must leave its row for every relay-shaped entry, even
    // one the placement check would answer exit 2. The admit arm is a
    // pure read, so run()'s own gate call below is a no-op on the way
    // through.
    let (name, substrate) = relay_identity(args);
    if let Err(code) = crate::spawn_gate::incident_launch_gate(&name, &substrate, None) {
        return code;
    }
    let local_host = crate::name_ledger::local_bus_host();
    if let Ok(plan) = spawn_plan(args, &local_host) {
        if !plan.same_host {
            if let Some(flag) = thread_placement_flag(args) {
                eprintln!(
                    "fno agent spawn: {flag} places the worker in this machine's mux; \
                     spell the host as --machine {} with a plain --name",
                    plan.host
                );
                return 2;
            }
        }
    }
    run(args)
}

/// The first caller-side placement flag of a spawn tail that is not a pane.
fn thread_placement_flag(args: &[String]) -> Option<&str> {
    let mut found = None;
    let mut words = args.iter().map(String::as_str).take_while(|w| *w != "--");
    while let Some(word) = words.next() {
        let (flag, inline) = word
            .split_once('=')
            .map_or((word, None), |(flag, value)| (flag, Some(value)));
        if matches!(flag, "--as" | "--substrate") {
            if inline.or_else(|| words.next()) == Some("pane") {
                return None;
            }
        } else if crate::spawn_place::THREAD_STRIP.contains(&flag) && found.is_none() {
            found = Some(flag);
        }
    }
    found
}

/// The launch-gate identity of a relay spawn, read before any validation:
/// the tail's cross-host name's local half and placement substrate, with
/// the background defaults. The scan never reaches a host; it only names
/// the refusal row.
fn relay_identity(args: &[String]) -> (String, String) {
    let mut name = "spawn-remote".to_string();
    let mut substrate = "bg".to_string();
    let mut words = args.iter().map(String::as_str).take_while(|w| *w != "--");
    while let Some(word) = words.next() {
        let (flag, inline) = word
            .split_once('=')
            .map_or((word, None), |(flag, value)| (flag, Some(value)));
        if flag == "--name" {
            let value = inline.or_else(|| words.next()).unwrap_or("");
            if let Some(local) = value.split('@').next().filter(|l| !l.is_empty()) {
                name = local.to_string();
            }
        } else if matches!(flag, "--as" | "--substrate") {
            let value = inline.or_else(|| words.next()).unwrap_or("");
            if !value.is_empty() {
                substrate = value.to_string();
            }
        }
    }
    (name, substrate)
}

/// The relay itself, also the client's after it stripped the placement.
pub fn run(args: &[String]) -> i32 {
    let (name, substrate) = relay_identity(args);
    if let Err(code) = crate::spawn_gate::incident_launch_gate(&name, &substrate, None) {
        return code;
    }
    let local_host = crate::name_ledger::local_bus_host();
    let plan = match spawn_plan(args, &local_host) {
        Ok(plan) => plan,
        Err(e) => {
            eprintln!("fno agent spawn: {e}");
            return 2;
        }
    };
    if plan.same_host {
        let mut argv: Vec<OsString> = vec![fno_binary()];
        for word in &plan.words {
            argv.push(OsString::from(word));
        }
        // No @ name rides, so the front door forwards, never re-enters.
        return crate::mail_remote::exec_forward(&argv, "fno agent spawn", false);
    }
    // An ssh hop forwards no caller environment, so the far side's ambient
    // parent capture resolves nothing and its row records no edge. Carry the
    // spawner's session id across as an explicit argument instead; a local
    // forward keeps the inherited environment and needs no flag.
    let (session, _harness, _cwd) = crate::claims::ambient_parent_edge();
    let mut words = plan.words.clone();
    words.extend(parent_edge_args(session.as_deref()));
    let argv = crate::mail_remote::ssh_argv(&plan.host, &words);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    match cmd.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("fno agent spawn: ssh to {} failed: {e}", plan.host);
            1
        }
    }
}

#[cfg(test)]
#[path = "spawn_remote_tests.rs"]
mod tests;
