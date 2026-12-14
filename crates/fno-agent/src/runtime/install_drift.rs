//! install-drift: one lead-beat reading that flags a deployed fno-agent
//! binary whose build predates crates/ commits on origin/main (or on the
//! source checkout, when that is ahead of it).
//!
//! The specimen (lead-cf20 retro, w11 08:04:03): gate fixes merged while this
//! machine's deployed binary predated them, and nothing surfaced the gap
//! until a lead diagnosed it by hand. Doctor answers the same question on
//! demand; this reading answers it in the beat the lead already reads. The
//! probe is four bounded subprocess calls: resolve the deployed binary, read
//! its self-reported `crates_rev`, resolve the source checkout through the
//! source-pin ladder, then compare subtree revs with ancestry direction.

use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::lead_checkin_beat_budget::ReadResult;

/// The wall clock for one bounded git or version probe. The probes answer
/// single revs, far below any pipe buffer; the bound exists for a wedged
/// filesystem, not for output volume.
const PROBE_BUDGET_S: u64 = 5;

/// The typed payload the beat journals, renders, and diffs. `status` is
/// `fresh | stale | diverged | unknown`; the other fields name the evidence
/// or, on unknown, the reason.
#[derive(Deserialize, Default, Debug)]
pub(crate) struct Drift {
    pub(crate) status: Option<String>,
    pub(crate) behind_n: Option<i64>,
    pub(crate) binary_rev: Option<String>,
    pub(crate) source_rev: Option<String>,
    pub(crate) detail: Option<String>,
}

#[derive(Deserialize)]
struct BinaryVersion {
    #[serde(default)]
    crates_rev: Option<String>,
}

/// The beat reading. A hard failure (no deployed binary at all) is
/// `Err`, so the beat prints READER FAILED; every measured state, including
/// "unmeasurable on this machine", lands as a payload.
pub(crate) fn reading(cwd: &Path) -> ReadResult {
    let home = crate::paths::AgentsHome::from_env();
    let cache = crate::reclaim::reclaim_state_root(&home)
        .join("install")
        .join("source-path");
    reading_from(
        resolve_installed_binary(),
        cwd,
        Some(cache.to_string_lossy().into_owned()),
    )
}

fn reading_from(binary: Option<String>, cwd: &Path, cache: Option<String>) -> ReadResult {
    let binary = binary.ok_or_else(|| {
        "installed fno-agent binary not found beside the running exe or on PATH".to_string()
    })?;
    let binary_rev = match version_rev(&binary) {
        Ok(rev) => rev,
        Err(probe) => return Ok(unknown(&binary, None, None, &probe.detail())),
    };
    let Some(root) = source_root(cwd, cache) else {
        return Ok(unknown(
            &binary,
            Some(&binary_rev),
            None,
            "no fno source checkout resolved",
        ));
    };
    let Some(source_rev) = source_tip_rev(&root) else {
        return Ok(unknown(
            &binary,
            Some(&binary_rev),
            None,
            "the source checkout's crates/ subtree rev is unreadable",
        ));
    };
    if source_rev == binary_rev {
        return Ok(payload(
            "fresh",
            &binary,
            Some(&binary_rev),
            Some(&source_rev),
            None,
            None,
        ));
    }
    match is_ancestor(&root, &binary_rev, &source_rev) {
        Some(true) => {
            let behind = behind_count(&root, &binary_rev, &source_rev);
            Ok(payload(
                "stale",
                &binary,
                Some(&binary_rev),
                Some(&source_rev),
                behind,
                None,
            ))
        }
        Some(false) => Ok(payload(
            "diverged",
            &binary,
            Some(&binary_rev),
            Some(&source_rev),
            behind_count(&root, &binary_rev, &source_rev),
            None,
        )),
        None => Ok(unknown(
            &binary,
            Some(&binary_rev),
            Some(&source_rev),
            "git merge-base --is-ancestor could not run",
        )),
    }
}

fn payload(
    status: &str,
    binary: &str,
    binary_rev: Option<&str>,
    source_rev: Option<&str>,
    behind_n: Option<i64>,
    detail: Option<&str>,
) -> Value {
    json!({
        "status": status,
        "behind_n": behind_n,
        "binary": binary,
        "binary_rev": binary_rev,
        "source_rev": source_rev,
        "detail": detail,
    })
}

fn unknown(
    binary: &str,
    binary_rev: Option<&str>,
    source_rev: Option<&str>,
    detail: &str,
) -> Value {
    payload(
        "unknown",
        binary,
        binary_rev,
        source_rev,
        None,
        Some(detail),
    )
}

/// The deployed set only: sibling of the running exe, then PATH. The cargo
/// dev target and `$FNO_AGENT_BIN` are deliberately absent, matching the
/// doctor resolver's installed-first contract.
fn resolve_installed_binary() -> Option<String> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("fno-agent");
            if sibling.is_file() {
                return Some(sibling.to_string_lossy().into_owned());
            }
        }
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join("fno-agent");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

/// Why the `version --json` probe gave no rev. Each probe step is its own
/// variant, so the reading names the step that failed.
#[derive(Debug, PartialEq)]
enum VersionProbeError {
    /// The probe never answered: it failed to run or hit the time budget.
    NoAnswer { binary: String },
    /// The probe exited non-zero.
    ExitStatus {
        binary: String,
        code: String,
        head: String,
    },
    /// The probe exited zero but its stdout was not JSON.
    NotJson { binary: String, head: String },
    /// The JSON parsed but carried no usable `crates_rev`.
    NoRev {
        binary: String,
        code: String,
        head: String,
        human: String,
    },
}

impl VersionProbeError {
    /// The one-line detail the reading carries.
    fn detail(&self) -> String {
        match self {
            Self::NoAnswer { binary } => format!("{binary} version --json failed or timed out"),
            Self::ExitStatus { binary, code, head } => {
                join_detail(&[format!("{binary} version --json exit {code}"), head.clone()])
            }
            Self::NotJson { binary, head } => join_detail(&[
                format!("{binary} version --json output is not JSON"),
                head.clone(),
            ]),
            Self::NoRev {
                binary,
                code,
                head,
                human,
            } => join_detail(&[
                "installed binary reports no crates/ rev".to_string(),
                format!("{binary} version --json exit {code}"),
                head.clone(),
                human.clone(),
            ]),
        }
    }
}

/// The binary's crates rev, or the step that failed to produce one.
fn version_rev(binary: &str) -> Result<String, VersionProbeError> {
    let Some(out) = version_json_raw(binary) else {
        return Err(VersionProbeError::NoAnswer {
            binary: binary.to_string(),
        });
    };
    // A probe the time budget killed leaves no exit code: it never answered.
    let Some(code) = out.status.code() else {
        return Err(VersionProbeError::NoAnswer {
            binary: binary.to_string(),
        });
    };
    let code = code.to_string();
    if !out.status.success() {
        return Err(VersionProbeError::ExitStatus {
            binary: binary.to_string(),
            code,
            head: stdout_head(&out.stdout),
        });
    }
    let Ok(version) = serde_json::from_slice::<BinaryVersion>(&out.stdout) else {
        return Err(VersionProbeError::NotJson {
            binary: binary.to_string(),
            head: stdout_head(&out.stdout),
        });
    };
    match version
        .crates_rev
        .filter(|rev| !rev.is_empty() && rev != "unknown")
    {
        Some(rev) => Ok(rev),
        None => {
            let human = match human_version_line(binary) {
                Some(line) => format!("--version: {line}"),
                None => "--version: unreadable".to_string(),
            };
            Err(VersionProbeError::NoRev {
                binary: binary.to_string(),
                code,
                head: stdout_head(&out.stdout),
                human,
            })
        }
    }
}

fn join_detail(parts: &[String]) -> String {
    parts
        .iter()
        .filter(|p| !p.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("; ")
}

/// The first 160 characters of a probe's stdout, one line.
fn stdout_head(stdout: &[u8]) -> String {
    let head: String = String::from_utf8_lossy(stdout).chars().take(160).collect();
    let head = flatten_line(&head);
    if head.is_empty() {
        String::new()
    } else {
        format!("stdout: {head}")
    }
}

/// The unfiltered `version --json` answer, kept raw so a rev-less answer
/// can name its evidence instead of reading blind.
fn version_json_raw(binary: &str) -> Option<std::process::Output> {
    let mut cmd = Command::new(binary);
    cmd.arg("version").arg("--json");
    crate::bounded_cmd::output_with_timeout(cmd, PROBE_BUDGET_S)
}

/// The human `--version` line. A failure-path probe: it runs only when the
/// json read gave no rev. Whitespace collapses, because the answer feeds a
/// one-line beat line whatever the binary printed.
fn human_version_line(binary: &str) -> Option<String> {
    let mut cmd = Command::new(binary);
    cmd.arg("--version");
    let out = crate::bounded_cmd::output_with_timeout(cmd, PROBE_BUDGET_S)?;
    if !out.status.success() {
        return None;
    }
    let line = flatten_line(&String::from_utf8_lossy(&out.stdout));
    if line.is_empty() {
        None
    } else {
        Some(line)
    }
}

/// One line out of possibly many: whitespace runs collapse to single
/// spaces, so a banner-printing binary cannot split the beat line.
fn flatten_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The source checkout through the same ladder an update installs from:
/// the main checkout owning `cwd` first, the install cache second. No
/// override, no candidates: this is a read, never an install decision.
fn source_root(cwd: &Path, cache: Option<String>) -> Option<PathBuf> {
    let checkout = crate::paths::canonical_repo_root(cwd)
        .map(|root| root.join("cli").to_string_lossy().into_owned());
    let answer = crate::source_pin::resolve_for_health(checkout, cache);
    let cli = answer.path?;
    Path::new(&cli).parent().map(Path::to_path_buf)
}

/// One bounded git probe at the checkout root.
fn git_out(root: &Path, args: &[&str]) -> Option<std::process::Output> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(root);
    for arg in args {
        cmd.arg(arg);
    }
    crate::bounded_cmd::output_with_timeout(cmd, PROBE_BUDGET_S)
}

/// The last commit at `at` that touched crates/ (doctor's
/// `rust_subtree_rev` probe: Python-era commits never flag the rust bins
/// stale). `at` is a rev or ref name; `HEAD` reads the checked-out tree.
fn subtree_rev(root: &Path, at: &str) -> Option<String> {
    let out = git_out(root, &["log", "-1", "--format=%H", at, "--", "crates/"])?;
    if !out.status.success() {
        return None;
    }
    let rev = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if rev.is_empty() {
        None
    } else {
        Some(rev)
    }
}

/// The crates/ rev the binary is measured against. A local checkout that
/// stopped pulling reads its own HEAD as current, so a binary built there
/// read `fresh` while origin/main carried 66 newer commits. The remote
/// tip wins when `origin/main` resolves; the local HEAD wins only when it
/// is strictly ahead of that tip (unpushed work), and is the fallback
/// when there is no `origin/main` ref at all. No fetch runs here: the
/// beat reads the ref as other sessions last left it.
fn source_tip_rev(root: &Path) -> Option<String> {
    let local = subtree_rev(root, "HEAD");
    let Some(remote) = subtree_rev(root, "origin/main") else {
        return local;
    };
    match local {
        Some(local) if local != remote && is_ancestor(root, &remote, &local) == Some(true) => {
            Some(local)
        }
        _ => Some(remote),
    }
}

/// Some(true) when `binary_rev` is an ancestor of `source_rev` (the binary
/// predates merged work), Some(false) when git proves it is not, None when
/// the instrument cannot answer, so the caller refuses to guess.
fn is_ancestor(root: &Path, binary_rev: &str, source_rev: &str) -> Option<bool> {
    let out = git_out(
        root,
        &["merge-base", "--is-ancestor", binary_rev, source_rev],
    )?;
    match out.status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

/// The crates/ commits the binary lacks.
fn behind_count(root: &Path, binary_rev: &str, source_rev: &str) -> Option<i64> {
    let range = format!("{binary_rev}..{source_rev}");
    let out = git_out(root, &["rev-list", "--count", &range, "--", "crates/"])?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

fn short8(rev: Option<&str>) -> String {
    rev.and_then(|r| r.get(..8).map(str::to_string))
        .unwrap_or_else(|| "?".to_string())
}

/// Lenient parse of one reading's payload, the way the beat renders it.
pub(crate) fn parse_drift(value: &Value) -> Drift {
    serde_json::from_value(value.clone()).unwrap_or_default()
}

/// One beat line. Fresh stays quiet; every other state names its evidence
/// and, on stale, the remedy.
pub(crate) fn beat_line(drift: &Drift) -> String {
    match drift.status.as_deref() {
        Some("fresh") => "install: fresh".to_string(),
        Some("stale") => format!(
            "install: STALE - lacks {} merged crates/ commit(s); remedy: fno doctor update",
            drift
                .behind_n
                .map(|n| n.to_string())
                .unwrap_or_else(|| "?".to_string())
        ),
        Some("diverged") => format!(
            "install: diverged (binary {} is not an ancestor of source {}; lacks {} crates/ commit(s))",
            short8(drift.binary_rev.as_deref()),
            short8(drift.source_rev.as_deref()),
            count(drift.behind_n)
        ),
        _ => format!(
            "install: unmeasured ({})",
            drift.detail.as_deref().unwrap_or("reason unnamed")
        ),
    }
}

fn count(n: Option<i64>) -> String {
    n.map(|n| n.to_string()).unwrap_or_else(|| "?".to_string())
}

/// The derived-diff attention line: attention outranks "no change", so a
/// silent beat still surfaces the gap. Stale always raises it. Diverged
/// raises it when the binary lacks one or more merged crates/ commits: a
/// binary built off a side branch runs pre-HEAD bytes just as a stale one
/// does, and only an empty gap means its crates/ code is current.
pub(crate) fn attention_line(drift: &Drift) -> Option<String> {
    match drift.status.as_deref() {
        Some("stale") => {}
        Some("diverged") if drift.behind_n.is_some_and(|n| n > 0) => {
            return Some(format!(
                "deployed fno-agent is diverged and lacks {} merged crates/ commit(s) (binary {} is not an ancestor of source {}); hooks and gates run pre-HEAD bytes; remedy: fno doctor update",
                count(drift.behind_n),
                short8(drift.binary_rev.as_deref()),
                short8(drift.source_rev.as_deref())
            ));
        }
        _ => return None,
    }
    Some(format!(
        "deployed fno-agent lacks {} merged crates/ commit(s) (built {}..{}); hooks and gates run pre-HEAD bytes; remedy: fno doctor update",
        drift
            .behind_n
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".to_string()),
        short8(drift.binary_rev.as_deref()),
        short8(drift.source_rev.as_deref())
    ))
}

#[cfg(test)]
#[path = "install_drift_tests.rs"]
mod tests;
