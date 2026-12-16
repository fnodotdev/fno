//! Deployed-component convergence verdict.
//!
//! Pure decision over probe data: classify each deployed component (the
//! four cargo binaries, plus fno-app when doctor asks) as Fresh, Updated, Stale,
//! Missing, Failed or Unknown, and name the executable repair command for
//! each. The probes (`<bin> version --json`, the installed-rev marker) are
//! instruments the update runs; the classification lives here so
//! `fno doctor update` and `fno doctor` cannot fork it. A no-op success or an
//! attempted build is never convergence: only a post-effect probe matching
//! the expected revision proves a component.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const MUX_FRONT_DOOR: &str = "fno";
pub const AGENTS_CLIENT: &str = "fno-agent";
pub const AGENTS_DAEMON: &str = "fno-agent-daemon";
pub const AGENTS_WORKER: &str = "fno-agent-worker";
/// The desktop app. `fno doctor update` never installs it, so only doctor
/// asks for its row (`--include-app`), and only when the binary is present.
pub const DESKTOP_APP: &str = "fno-app";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Fresh,
    Updated,
    Stale,
    Missing,
    Failed,
    Unknown,
}

impl Status {
    fn as_str(&self) -> &'static str {
        match self {
            Status::Fresh => "fresh",
            Status::Updated => "updated",
            Status::Stale => "stale",
            Status::Missing => "missing",
            Status::Failed => "failed",
            Status::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct ComponentProbe {
    pub component: String,
    #[serde(default)]
    pub expected_rev: Option<String>,
    #[serde(default)]
    pub executable: Option<String>,
    #[serde(default)]
    pub pre_rev: Option<String>,
    #[serde(default)]
    pub post_rev: Option<String>,
    /// Positive evidence the reported rev is a NEWER git descendant of the
    /// expected rev (`git merge-base --is-ancestor`). A deploy that lands a
    /// build newer than the rev this pass expected is not behind; only a
    /// proven descendant passes on a mismatched rev. Absent means not proven,
    /// so a mismatched rev without it stays Stale/Failed.
    #[serde(default)]
    pub observed_is_descendant: Option<bool>,
    /// Why the post-effect probe could not answer (named instrument, AC3-HP).
    #[serde(default)]
    pub instrument_error: Option<String>,
    /// Positive evidence that contradicts a matching revision (the installed
    /// bytes differ while a marker reads fresh). Stale wins over the rev.
    #[serde(default)]
    pub contradicting_evidence: Option<String>,
    #[serde(default)]
    pub effect_attempted: bool,
    #[serde(default)]
    pub effect_ok: Option<bool>,
    /// Positive evidence that a probe answered only after the inode repair:
    /// names the classification that triggered it. Rendered even on a fresh
    /// row so a repair is never invisible in the update output.
    #[serde(default)]
    pub repair_evidence: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct VerdictRequest {
    /// Default expected revision: the crates/ subtree rev for cargo bins.
    /// A probe may override it.
    pub expected_rev: String,
    #[serde(default)]
    pub crates_agents_dir: Option<String>,
    #[serde(default)]
    pub crates_mux_dir: Option<String>,
    #[serde(default)]
    pub crates_app_dir: Option<String>,
    pub components: Vec<ComponentProbe>,
}

#[derive(Debug, Serialize)]
pub struct ComponentVerdict {
    pub component: String,
    pub status: Status,
    pub expected_rev: Option<String>,
    pub observed_rev: Option<String>,
    pub executable: Option<String>,
    pub repair: Option<String>,
    pub detail: Option<String>,
    /// The operator-facing one-liner (no log prefix). Built beside the verdict
    /// so every surface renders the evidence identically.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
}

/// The one-liner for a non-fresh row: status, both revs, the named instrument
/// or failure detail, and the executable repair command.
fn render_line(v: &ComponentVerdict) -> String {
    let rev_text = match &v.observed_rev {
        Some(r) => format!("rev {}", &r[..r.len().min(12)]),
        None => "no revision reported".to_string(),
    };
    let exp_text = match &v.expected_rev {
        Some(e) => format!("expected {}", &e[..e.len().min(12)]),
        None => "unknown expected rev".to_string(),
    };
    let mut line = format!(
        "component {}: {} ({}, {})",
        v.component,
        v.status.as_str(),
        rev_text,
        exp_text
    );
    if let Some(d) = &v.detail {
        line.push_str(&format!("; {d}"));
    }
    if let Some(r) = &v.repair {
        line.push_str(&format!("; repair: {r}"));
    }
    line
}

#[derive(Debug, Serialize)]
pub struct VerdictReport {
    pub converged: bool,
    pub components: Vec<ComponentVerdict>,
}

/// Shell-quote a path for display inside a repair command, so a source
/// checkout with spaces or metacharacters renders an executable command.
fn shell_quote(path: &str) -> String {
    let safe = !path.is_empty()
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c));
    if safe {
        path.to_string()
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

fn repair_command(component: &str, req: &VerdictRequest) -> Option<String> {
    match component {
        MUX_FRONT_DOOR => Some(match &req.crates_mux_dir {
            Some(dir) => format!("cargo install --path {} --bins", shell_quote(dir)),
            None => "fno doctor update --rust".to_string(),
        }),
        AGENTS_CLIENT | AGENTS_DAEMON | AGENTS_WORKER => Some(match &req.crates_agents_dir {
            Some(dir) => format!("cargo install --path {} --bins", shell_quote(dir)),
            None => "fno doctor update --rust".to_string(),
        }),
        DESKTOP_APP => Some(format!(
            "cargo install --path {} --bins",
            shell_quote(req.crates_app_dir.as_deref().unwrap_or("crates/fno-app"))
        )),
        _ => None,
    }
}

/// The per-component decision. Order matters: an instrument that could not
/// answer gates everything (a probe failure must never collapse into fresh or
/// missing), then presence, then revision match. Fresh and Updated rows need
/// no one-liner; every other row renders beside its verdict.
pub fn classify(probe: &ComponentProbe, req: &VerdictRequest) -> ComponentVerdict {
    let expected = probe
        .expected_rev
        .clone()
        .unwrap_or_else(|| req.expected_rev.clone());
    let observed = probe.post_rev.clone().or_else(|| probe.pre_rev.clone());
    let mut v = ComponentVerdict {
        component: probe.component.clone(),
        status: Status::Unknown,
        expected_rev: Some(expected.clone()),
        observed_rev: observed,
        executable: probe.executable.clone(),
        repair: None,
        detail: None,
        line: None,
    };
    if let Some(err) = &probe.instrument_error {
        v.detail = Some(err.clone());
        v.line = Some(render_line(&v));
        return v;
    }
    if let Some(ev) = &probe.contradicting_evidence {
        v.status = Status::Stale;
        v.detail = Some(ev.clone());
        v.line = Some(render_line(&v));
        return v;
    }
    v.repair = repair_command(&probe.component, req);
    let attempted = probe.effect_attempted;
    let deployed = match &probe.executable {
        None => {
            // Nothing on disk: an attempted deploy that left nothing is a
            // failed deploy, not a missing component.
            v.status = if attempted {
                Status::Failed
            } else {
                Status::Missing
            };
            if attempted {
                v.detail = Some("deploy attempted but no executable landed".to_string());
            }
            v.line = Some(render_line(&v));
            return v;
        }
        Some(_) => probe.post_rev.clone(),
    };
    match deployed {
        Some(rev) if rev == expected => {
            v.status = if attempted {
                Status::Updated
            } else {
                Status::Fresh
            };
        }
        Some(rev) if probe.observed_is_descendant == Some(true) && rev != expected => {
            // A deployed build NEWER than the rev this pass expected is not
            // behind (a second deploy landed mid-flight, or the source moved
            // between the expected-rev read and the post-deploy probe). The
            // descendant proof is named in the detail so a converged verdict
            // with differing revs is never a silent pass.
            v.status = if attempted {
                Status::Updated
            } else {
                Status::Fresh
            };
            v.detail = Some(format!(
                "deployed rev {rev} is a newer descendant of the expected rev; accepted as newer"
            ));
        }
        Some(_) => {
            v.status = if attempted {
                Status::Failed
            } else {
                Status::Stale
            };
            if attempted {
                v.detail = Some(
                    "deployed revision still differs from source after the refresh".to_string(),
                );
            }
            v.line = Some(render_line(&v));
        }
        None => {
            // Present but silent: fail toward repair, never toward fresh.
            v.status = if attempted {
                Status::Failed
            } else {
                Status::Stale
            };
            v.detail = Some("executable present but does not self-report a revision".to_string());
            v.line = Some(render_line(&v));
        }
    }
    // AC1-RECEIPT: a probe that answered only after the inode repair renders
    // its evidence even when the re-probe made the row fresh.
    if let Some(ev) = &probe.repair_evidence {
        let note = format!("path repaired after {ev}");
        v.detail = Some(match v.detail.take() {
            Some(d) => format!("path repaired after {ev}; {d}"),
            None => note,
        });
        v.line = Some(render_line(&v));
    }
    v
}

/// Converged only when every component proves Fresh or Updated from its own
/// post-effect observation (AC2-EDGE).
pub fn verdict(req: &VerdictRequest) -> VerdictReport {
    let components: Vec<ComponentVerdict> =
        req.components.iter().map(|p| classify(p, req)).collect();
    let converged = !components.is_empty()
        && components
            .iter()
            .all(|c| matches!(c.status, Status::Fresh | Status::Updated));
    VerdictReport {
        converged,
        components,
    }
}

/// One probe of a deployed executable through the shared exec-prover: it
/// classifies the exec, repairs a poisoned path at most once (the kill-shaped
/// classifications), and re-probes. Returns (rev, instrument_error,
/// repair_evidence): the error names the instrument so an
/// unanswerable probe lands at the classifier as Unknown (never collapsed into
/// fresh or missing), and the evidence names the classification that triggered
/// a repair so a healed path is visible in the verdict.
fn probe_binary(
    path: &std::path::Path,
    timeout: Duration,
) -> (Option<String>, Option<String>, Option<String>) {
    let outcome =
        crate::install_verify::verify_and_repair(path, timeout, crate::install_verify::probe_exec);
    (
        outcome.rev,
        outcome.instrument_error,
        outcome.repaired_after,
    )
}

/// True when `observed` is a git descendant of `expected` (expected is an
/// ancestor of observed): the deployed build is NEWER than the rev this pass
/// expected, which is convergence, not staleness. `None` when git cannot
/// answer (no repo, unknown or ambiguous rev) - the caller then fails toward
/// the exact-match rule, never toward a false fresh. `repo_dir` anchors the
/// git call at the source checkout the revs belong to; prefixes are accepted
/// when unambiguous.
fn rev_is_descendant(expected: &str, observed: &str, repo_dir: &Path) -> Option<bool> {
    if expected == observed || expected.is_empty() || observed.is_empty() {
        return None;
    }
    let out = std::process::Command::new("git")
        .args([
            "-C",
            repo_dir.to_str()?,
            "merge-base",
            "--is-ancestor",
            expected,
            observed,
        ])
        .output_bounded(LOCAL_SECS)
        .ok()?;
    match out.status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

struct ProbeArgs {
    bindir: PathBuf,
    expected: String,
    attempted: bool,
    include_mux: bool,
    include_app: bool,
    agents_dir: Option<String>,
    mux_dir: Option<String>,
}

fn parse_probe_args(args: &[String]) -> Result<ProbeArgs, String> {
    let mut p = ProbeArgs {
        bindir: PathBuf::new(),
        expected: String::new(),
        attempted: false,
        include_mux: false,
        include_app: false,
        agents_dir: None,
        mux_dir: None,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| -> Result<String, String> {
            it.next()
                .ok_or_else(|| format!("{name} needs a value"))
                .cloned()
        };
        match a.as_str() {
            "--attempted" => p.attempted = true,
            "--include-mux" => p.include_mux = true,
            "--include-app" => p.include_app = true,
            "--bindir" => p.bindir = PathBuf::from(value("--bindir")?),
            "--expected" => p.expected = value("--expected")?,
            "--agents-dir" => p.agents_dir = Some(value("--agents-dir")?),
            "--mux-dir" => p.mux_dir = Some(value("--mux-dir")?),
            other => return Err(format!("unknown flag: {other}")),
        }
    }
    if p.bindir.as_os_str().is_empty() {
        return Err("--bindir is required".to_string());
    }
    if p.expected.is_empty() {
        return Err("--expected is required".to_string());
    }
    Ok(p)
}

/// Probe the cargo components in `bindir` (plus the mux front door when
/// requested) and classify. Converged only when every
/// row proves Fresh or Updated from its own probe.
fn verdict_from_probe(p: &ProbeArgs) -> VerdictReport {
    let probe_timeout = Duration::from_secs(20);
    let exe = if cfg!(windows) { ".exe" } else { "" };
    let mut components: Vec<ComponentProbe> = Vec::new();
    for (name, stem) in [
        (format!("fno-agent{exe}"), AGENTS_CLIENT),
        (format!("fno-agent-daemon{exe}"), AGENTS_DAEMON),
        (format!("fno-agent-worker{exe}"), AGENTS_WORKER),
    ] {
        let path = p.bindir.join(&name);
        let present = path.is_file();
        let (rev, err, evidence) = if present {
            probe_binary(&path, probe_timeout)
        } else {
            (None, None, None)
        };
        components.push(ComponentProbe {
            component: stem.to_string(),
            expected_rev: None,
            executable: if present {
                Some(path.to_string_lossy().into_owned())
            } else {
                None
            },
            pre_rev: None,
            post_rev: rev,
            instrument_error: err,
            contradicting_evidence: None,
            effect_attempted: p.attempted,
            effect_ok: None,
            observed_is_descendant: None,
            repair_evidence: evidence,
        });
    }
    if p.include_mux {
        let path = p.bindir.join(format!("fno{exe}"));
        let present = path.is_file();
        let (rev, err, evidence) = if present {
            probe_binary(&path, probe_timeout)
        } else {
            (None, None, None)
        };
        components.push(ComponentProbe {
            component: MUX_FRONT_DOOR.to_string(),
            expected_rev: None,
            executable: if present {
                Some(path.to_string_lossy().into_owned())
            } else {
                None
            },
            pre_rev: None,
            post_rev: rev,
            instrument_error: err,
            contradicting_evidence: None,
            effect_attempted: p.attempted,
            effect_ok: None,
            observed_is_descendant: None,
            repair_evidence: evidence,
        });
    }
    let app_path = p.bindir.join(format!("fno-app{exe}"));
    if p.include_app && app_path.is_file() {
        components.push(app_probe(&app_path, probe_timeout));
    }
    stamp_newer_descendants(&mut components, &p.expected, p.agents_dir.as_deref());
    let crates_app_dir = p.agents_dir.as_deref().and_then(|d| {
        let dir = Path::new(d).parent()?.join("fno-app");
        dir.is_dir().then(|| dir.to_string_lossy().into_owned())
    });
    let req = VerdictRequest {
        expected_rev: p.expected.clone(),
        crates_agents_dir: p.agents_dir.clone(),
        crates_mux_dir: p.mux_dir.clone(),
        crates_app_dir,
        components,
    };
    verdict(&req)
}

/// The fno-app row. An app built before it learned `version --json` exits
/// cleanly nonzero on the unknown subcommand: that is a binary that does not
/// self-report a revision, which classifies Stale, not an instrument failure.
fn app_probe(path: &Path, timeout: Duration) -> ComponentProbe {
    use crate::install_verify::{probe_exec, verify_and_repair, Probe};
    let last = std::cell::RefCell::new(None);
    let outcome = verify_and_repair(path, timeout, |p, t| {
        let probe = probe_exec(p, t);
        *last.borrow_mut() = Some(probe.clone());
        probe
    });
    let silent = matches!(
        last.into_inner(),
        Some(Probe::Exit { code, .. }) if code != 137
    );
    ComponentProbe {
        component: DESKTOP_APP.to_string(),
        expected_rev: None,
        executable: Some(path.to_string_lossy().into_owned()),
        pre_rev: None,
        post_rev: outcome.rev,
        instrument_error: if silent {
            None
        } else {
            outcome.instrument_error
        },
        contradicting_evidence: None,
        effect_attempted: false,
        effect_ok: None,
        observed_is_descendant: None,
        repair_evidence: outcome.repaired_after,
    }
}

/// Stamp `observed_is_descendant` on every cargo row whose reported rev
/// differs from the expected rev. The triad bins share one build, so the
/// ancestry answer is computed once per DISTINCT observed rev and reused;
/// a missing `--agents-dir` (no repo to anchor the git call) leaves the
/// field unset and the mismatch stale, exactly as before.
fn stamp_newer_descendants(
    components: &mut [ComponentProbe],
    expected_rev: &str,
    agents_dir: Option<&str>,
) {
    let Some(repo_dir) = agents_dir.map(std::path::Path::new) else {
        return;
    };
    if !repo_dir.is_dir() {
        return;
    }
    let mut cache: std::collections::HashMap<(String, String), Option<bool>> =
        std::collections::HashMap::new();
    for probe in components.iter_mut() {
        let Some(rev) = probe.post_rev.clone() else {
            continue;
        };
        let expected = probe
            .expected_rev
            .clone()
            .unwrap_or_else(|| expected_rev.to_string());
        if rev == expected {
            continue;
        }
        let answer = *cache
            .entry((expected.clone(), rev.clone()))
            .or_insert_with(|| rev_is_descendant(&expected, &rev, repo_dir));
        if answer == Some(true) {
            probe.observed_is_descendant = Some(true);
        }
    }
}

/// `fno-agent component-verdict`: probe + classify + print. Exit 0 whenever a
/// verdict was computed - a not-converged fleet is data, not an error; exit 2
/// on malformed args.
pub fn run_component_verdict(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "usage: fno-agent component-verdict --bindir <dir> --expected <rev>\n\
             [--attempted] [--include-mux] [--include-app] [--agents-dir <dir>] [--mux-dir <dir>]"
        );
        return 0;
    }
    let p = match parse_probe_args(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("fno-agent component-verdict: {e}");
            return 2;
        }
    };
    match serde_json::to_string(&verdict_from_probe(&p)) {
        Ok(s) => {
            println!("{s}");
            0
        }
        Err(e) => {
            eprintln!("fno-agent component-verdict: serialization error: {e}");
            1
        }
    }
}

#[cfg(test)]
#[path = "component_update_tests.rs"]
mod tests;
