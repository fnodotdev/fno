//! `fno config setup auto-wire`: wire the fno plugin into every agent CLI on
//! PATH, no questions asked. `fno.sh` runs it right after a verified install,
//! so the CLI and the plugin arrive together and the first agent session
//! starts whole. The wizard (`fno do wizard`) stays for anyone who wants to
//! choose.
//!
//! codex, opencode, pi and agy install through fno-agent doors; codex
//! converges onto the release channel. Every outcome prints; nothing
//! is silent. Best-effort by design: a harness that fails to wire never fails
//! the CLI install that already succeeded, so the command always exits 0.

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::process_admission::output_with_timeout;

/// The marketplace the integrations install from. The catalog on main pins
/// the fno entry to the release tag with its sha, so the bare add serves
/// release-pinned content; see the catalog pins in .claude-plugin/marketplace.json.
const MARKETPLACE: &str = "fnodotdev/fno";
const REPO_URL: &str = "https://github.com/fnodotdev/fno";
/// The skills-dir fallback drop's directory name under ~/.claude/skills.
/// A named constant rather than a literal: the seam-crossings ratchet reads
/// a bare join("fno") as a porcelain resolver site, and this joins a
/// directory, not the binary.
pub(crate) const SKILLS_DROP: &str = "fno";

/// The one argv this command claims, lexically, before clap: exactly
/// `fno config setup auto-wire`, no flags. Everything else forwards to the
/// Python `config setup` namespace untouched.
pub fn classify(args: &[OsString]) -> Option<()> {
    let words: Vec<&str> = args.iter().filter_map(|a| a.to_str()).collect();
    if words.len() != args.len() {
        return None;
    }
    match words.as_slice() {
        ["config", "setup", "auto-wire"] => Some(()),
        _ => None,
    }
}

/// One harness wiring outcome. `manual` is NOT installed: a step succeeded
/// but the integration needs a human finish, so it never prints as installed.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Installed(String),
    Already(String),
    Manual(String),
    Failed(String),
}

/// The summary line one harness renders. Pure, so the tests pin the wording
/// the wizard's echo side has taught users to expect.
pub fn outcome_line(label: &str, outcome: &Outcome) -> String {
    match outcome {
        Outcome::Installed(note) if note.is_empty() => format!("  {label}: installed"),
        Outcome::Installed(note) => format!("  {label}: installed ({note})"),
        Outcome::Already(note) if note.is_empty() => format!("  {label}: already installed"),
        Outcome::Already(note) => format!("  {label}: already installed ({note})"),
        Outcome::Manual(note) => format!("  {label}: needs a manual finish - {note}"),
        Outcome::Failed(note) => format!("  {label}: FAILED ({})", one_line(note)),
    }
}

/// The longest reason a FAILED line carries; the full detail goes to the log.
const REASON_MAX: usize = 240;

/// One plain line out of a failure detail. A captured run's detail is its
/// "`cmd` exited N" header plus the whole stderr, warnings first, so the
/// last line is the one that names the failure. The command echo is
/// dropped: the label already names the harness, a wrapped argv runs past
/// the cap, and the full command stays in the failure log.
pub fn one_line(detail: &str) -> String {
    let lines: Vec<&str> = detail
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let line = match lines.as_slice() {
        [] => String::new(),
        [only] => drop_command(only).to_string(),
        [first, .., last] => match drop_command(first).split_once(": ") {
            Some((head, _)) if head.starts_with("exited ") => format!("{head}: {last}"),
            _ => (*last).to_string(),
        },
    };
    if line.chars().count() <= REASON_MAX {
        return line;
    }
    let cut: String = line.chars().take(REASON_MAX).collect();
    format!("{cut}...")
}

/// "`cmd` exited N: why" -> "exited N: why"; any other line is unchanged.
fn drop_command(line: &str) -> &str {
    line.strip_prefix('`')
        .and_then(|rest| rest.find("` exited ").and_then(|i| rest.get(i + 2..)))
        .unwrap_or(line)
}

/// The receipt in a `--json` door's stdout: the last line that parses as a
/// JSON object. A door can print human lines (hook trust, warnings) ahead
/// of its receipt, and whole-stdout parsing read those runs as failures.
fn receipt_json(out: &str) -> Option<Value> {
    serde_json::from_str::<Value>(out.trim())
        .ok()
        .filter(Value::is_object)
        .or_else(|| {
            out.lines().rev().find_map(|l| {
                serde_json::from_str::<Value>(l.trim())
                    .ok()
                    .filter(Value::is_object)
            })
        })
}

/// A captured subprocess: exit code plus both streams, lossy-UTF-8. `Err`
/// carries the command and its stderr so a summary line names what failed.
type Run<'a> = &'a dyn Fn(&[&str]) -> Result<String, String>;

/// The most one harness-wiring subprocess may run. Every command here can
/// touch the network (a marketplace clone, a plugin download), and one
/// wedged call parked the whole auto-wire run and its `setup run` parent
/// for hours. 120s covers a depth-1 clone on a slow link; a wedged
/// call dies as that harness's FAILED line instead of holding the run.
const SUBPROCESS_TIMEOUT_SECS: u64 = 120;

/// The codex door runs several codex commands in a row, first in a throwaway
/// CODEX_HOME and then in the real one, each allowed 120s, so its one outer
/// call needs more than a single command's cap.
const CODEX_TIMEOUT_SECS: u64 = 600;

fn run_capped(argv: &[&str], timeout_secs: u64) -> Result<String, String> {
    let program = argv.first().copied().unwrap_or_default();
    let mut cmd = fno_proto::git::tool_in(program, argv.get(1..).unwrap_or_default(), ".");
    let bounded =
        output_with_timeout(&mut cmd, timeout_secs).map_err(|e| format!("{program}: {e}"))?;
    if bounded.timed_out {
        return Err(format!(
            "timed out after {timeout_secs}s: {}",
            argv.join(" ")
        ));
    }
    let out = bounded.output;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    Err(exit_error(argv, &out))
}

/// The failure half of a captured run: stderr detail, falling back to stdout,
/// inside the summary-line shape every wire renders.
fn exit_error(argv: &[&str], out: &std::process::Output) -> String {
    let mut detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if detail.is_empty() {
        detail = String::from_utf8_lossy(&out.stdout).trim().to_string();
    }
    format!(
        "`{}` exited {}: {detail}",
        argv.join(" "),
        out.status.code().unwrap_or(-1)
    )
}

pub(crate) fn on_path(name: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|dir| {
        std::fs::metadata(dir.join(name))
            .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
            .unwrap_or(false)
    })
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

// --- claude -----------------------------------------------------------------

/// Whether `claude plugin list --json` output names a footnote plugin: rows
/// carry an "id" of the form "<plugin>@<marketplace>", so any id starting
/// "fno@" is ours (mirrors _claude_is_installed in integration.py).
pub fn claude_list_has_fno(list_json: &str) -> bool {
    serde_json::from_str::<Value>(list_json)
        .ok()
        .and_then(|v| v.as_array().map(|rows| rows.iter().any(id_starts_fno)))
        .unwrap_or(false)
}

/// The version of the release-marketplace `fno@fno` row, when one is listed.
pub fn claude_fno_version(list_json: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Row {
        #[serde(default)]
        id: String,
        #[serde(default)]
        version: Option<String>,
    }
    serde_json::from_str::<Vec<Row>>(list_json)
        .ok()?
        .into_iter()
        .find(|row| row.id == "fno@fno")?
        .version
}

fn id_starts_fno(row: &Value) -> bool {
    row.get("id")
        .and_then(Value::as_str)
        .map(|id| id.starts_with("fno@"))
        .unwrap_or(false)
}

/// A release candidate has its own catalog name, so the public `fno`
/// registration and `claude plugin marketplace add fnodotdev/fno` keep working.
const CANDIDATE_MARKETPLACE: &str = "fno-rc";
const CANDIDATE_ID: &str = "fno@fno-rc";
const STABLE_ID: &str = "fno@fno";

/// Present while fno itself holds `fno@fno` off for a candidate, so a stable
/// program never turns on a plugin a person turned off.
fn stable_off_record(home: &Path) -> PathBuf {
    home.join(".fno/install/claude-stable-off")
}

fn record_stable_off(home: &Path) {
    let path = stable_off_record(home);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    if let Err(e) = std::fs::write(&path, "fno turned fno@fno off for a candidate\n") {
        eprintln!("  claude: could not record that {STABLE_ID} is off ({e}); a later stable install may leave it off: claude plugin enable {STABLE_ID}");
    }
}

/// `v1.2.3rc4` for an rc version in either spelling (`1.2.3-rc.4`,
/// `1.2.3rc4`); None for anything else.
pub fn candidate_tag(version: &str) -> Option<String> {
    let version = version.trim_start_matches('v').replace("-rc.", "rc");
    let (core, n) = version.split_once("rc")?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (core.split('.').count() == 3 && core.split('.').all(digits) && digits(n))
        .then(|| format!("v{version}"))
}

#[derive(serde::Deserialize)]
struct PluginRow {
    #[serde(default)]
    id: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
}

impl PluginRow {
    /// A row with no flag counts as on.
    fn is_on(&self) -> bool {
        self.enabled != Some(false)
    }
}

fn plugin_rows(list_json: &str) -> Vec<PluginRow> {
    serde_json::from_str(list_json).unwrap_or_default()
}

/// The ref the `fno-rc` marketplace is registered at: None when it is not
/// registered, Some(None) when it is registered with no ref.
fn candidate_registration(home: &Path) -> Option<Option<String>> {
    #[derive(serde::Deserialize)]
    struct Known {
        #[serde(rename = "fno-rc")]
        candidate: Option<Entry>,
    }
    #[derive(serde::Deserialize)]
    struct Entry {
        source: Source,
    }
    #[derive(serde::Deserialize)]
    struct Source {
        #[serde(rename = "ref")]
        git_ref: Option<String>,
    }
    let dir = fno_agent::plugin_install::claude_config_dir_in(home);
    let text = std::fs::read_to_string(dir.join("plugins/known_marketplaces.json")).ok()?;
    let known: Known = serde_json::from_str(&text).ok()?;
    known.candidate.map(|entry| entry.source.git_ref)
}

/// A ref a person set by hand on `fno-rc`: registered, and not an rc tag.
fn hand_set(registration: &Option<Option<String>>) -> Option<String> {
    match registration {
        Some(Some(r)) if candidate_tag(r).is_none() => Some(r.clone()),
        Some(None) => Some("its default branch".into()),
        _ => None,
    }
}

/// Install this candidate as `fno@fno-rc`. `fno@fno` goes off only after the
/// candidate installed, so a failed step leaves the stable plugin on.
fn candidate_wire(home: &Path, tag: &str, rows: &[PluginRow], run: Run) -> Outcome {
    let registration = candidate_registration(home);
    if let Some(r) = hand_set(&registration) {
        return Outcome::Manual(format!(
            "the {CANDIDATE_MARKETPLACE} marketplace is set to {r} by hand, so it stays; this fno is {tag}"
        ));
    }
    let has_stable = rows.iter().any(|row| row.id == STABLE_ID);
    let installed = rows.iter().any(|row| {
        row.id == CANDIDATE_ID
            && row.version.as_deref().and_then(candidate_tag).as_deref() == Some(tag)
    });
    // A failed step turns the stable plugin on only where it was on, or
    // where fno itself turned it off.
    let may_enable = rows.iter().any(|row| row.id == STABLE_ID && row.is_on())
        || stable_off_record(home).exists();
    // A stable a person turned off stays as it is, and leaves no record.
    let mut stable_on = rows.iter().any(|row| row.id == STABLE_ID && row.is_on());
    if !installed {
        if registration.is_some() || rows.iter().any(|row| row.id == CANDIDATE_ID) {
            // An older candidate: the stable plugin is on while it is replaced.
            if has_stable && stable_off_record(home).exists() {
                run(&["claude", "plugin", "enable", STABLE_ID]).ok();
                stable_on = true;
            }
            run(&[
                "claude",
                "plugin",
                "marketplace",
                "remove",
                CANDIDATE_MARKETPLACE,
            ])
            .ok();
        }
        if let Some(e) = add_candidate(tag, run) {
            run(&[
                "claude",
                "plugin",
                "marketplace",
                "remove",
                CANDIDATE_MARKETPLACE,
            ])
            .ok();
            // The candidate that was there comes back first; the stable
            // plugin is the fallback.
            if let Some(old) = registration.clone().flatten() {
                if add_candidate(&old, run).is_none() {
                    if stable_on && run(&["claude", "plugin", "disable", STABLE_ID]).is_ok() {
                        record_stable_off(home);
                    }
                    return Outcome::Failed(format!(
                        "the candidate {tag} did not install, so {old} is back; {e}"
                    ));
                }
                run(&[
                    "claude",
                    "plugin",
                    "marketplace",
                    "remove",
                    CANDIDATE_MARKETPLACE,
                ])
                .ok();
            }
            let restored = restore_stable(has_stable, may_enable, run);
            std::fs::remove_file(stable_off_record(home)).ok();
            return Outcome::Failed(format!(
                "the candidate {tag} did not install; {restored}; {e}"
            ));
        }
    } else if rows
        .iter()
        .any(|row| row.id == CANDIDATE_ID && !row.is_on())
    {
        // Turned on only to take over from a stable plugin that is on.
        if !stable_on {
            return Outcome::Manual(format!(
                "{CANDIDATE_ID} is off, as you set it: claude plugin enable {CANDIDATE_ID}"
            ));
        }
        if let Err(e) = run(&["claude", "plugin", "enable", CANDIDATE_ID]) {
            if !e.contains("already enabled") {
                return Outcome::Failed(format!(
                    "{CANDIDATE_ID} did not turn on, so {STABLE_ID} stays on; {e}"
                ));
            }
        }
    }
    if stable_on {
        match run(&["claude", "plugin", "disable", STABLE_ID]) {
            Ok(_) => record_stable_off(home),
            Err(e) if e.contains("already disabled") => {}
            Err(e) => {
                run(&["claude", "plugin", "disable", CANDIDATE_ID]).ok();
                return Outcome::Failed(format!(
                    "{STABLE_ID} did not turn off, so {CANDIDATE_ID} is off; {STABLE_ID} is on; {e}"
                ));
            }
        }
    }
    let note = format!("candidate {tag} as {CANDIDATE_ID}; restart Claude Code");
    if installed {
        Outcome::Already(note)
    } else {
        Outcome::Installed(note)
    }
}

/// Register `fno-rc` at `tag` and install from it. `None` on success.
fn add_candidate(tag: &str, run: Run) -> Option<String> {
    let source = format!("{MARKETPLACE}#{tag}");
    let add = [
        "claude",
        "plugin",
        "marketplace",
        "add",
        &source,
        "--sparse",
        ".claude-plugin",
        "plugin-dist",
    ];
    retry_once(&add, run)
        .or_else(|| retry_once(&["claude", "plugin", "install", CANDIDATE_ID], run))
}

/// Turn the stable plugin on after a failed candidate step, installing it
/// first where this machine has none.
fn restore_stable(has_stable: bool, may_enable: bool, run: Run) -> String {
    if has_stable && !may_enable {
        return format!("{STABLE_ID} is off, as you set it: claude plugin enable {STABLE_ID}");
    }
    let result = if has_stable {
        run(&["claude", "plugin", "enable", STABLE_ID])
    } else {
        run(&["claude", "plugin", "marketplace", "add", MARKETPLACE])
            .and_then(|_| run(&["claude", "plugin", "install", STABLE_ID]))
    };
    match result {
        Ok(_) => "fno@fno is on".into(),
        Err(e) if e.contains("already enabled") => "fno@fno is on".into(),
        Err(e) => format!(
            "fno@fno could not be turned on ({}): {CLAUDE_INSTALL_FIX}",
            one_line(&e)
        ),
    }
}

/// A stable program on a machine that ran a candidate: the stable plugin
/// comes on first, and only then does the candidate go.
fn leave_candidate(home: &Path, want: &str, list_json: &str, run: Run) -> Outcome {
    let rows = plugin_rows(list_json);
    let stable = rows.iter().find(|row| row.id == STABLE_ID);
    let turned_off_by_fno = stable_off_record(home).exists();
    // On before the update, so a stable that sat off is updated as a live one.
    if let Some(row) = stable.filter(|_| turned_off_by_fno) {
        if let Err(e) = run(&["claude", "plugin", "enable", STABLE_ID]) {
            // With no stable plugin on, the candidate is the one that stays.
            if !row.is_on() && !e.contains("already enabled") {
                return Outcome::Failed(format!(
                    "{STABLE_ID} did not turn on, so the candidate stays; {e}"
                ));
            }
        }
    }
    let outcome = match stable.and_then(|row| row.version.as_deref()) {
        Some(old) if old != want => claude_upgrade(old, want, run),
        _ if stable.is_some() => Outcome::Already(String::new()),
        _ => match retry_once(
            &["claude", "plugin", "marketplace", "add", MARKETPLACE],
            run,
        )
        .or_else(|| retry_once(&["claude", "plugin", "install", STABLE_ID], run))
        {
            None => Outcome::Installed(String::new()),
            Some(e) => Outcome::Failed(format!("the candidate stays; {e}")),
        },
    };
    if stable.is_none() && matches!(outcome, Outcome::Failed(_)) {
        return outcome;
    }
    if turned_off_by_fno {
        if stable.is_none() {
            run(&["claude", "plugin", "enable", STABLE_ID]).ok();
        }
        std::fs::remove_file(stable_off_record(home)).ok();
    }
    let registration = candidate_registration(home);
    if hand_set(&registration).is_some() {
        run(&["claude", "plugin", "disable", CANDIDATE_ID]).ok();
    } else {
        run(&[
            "claude",
            "plugin",
            "marketplace",
            "remove",
            CANDIDATE_MARKETPLACE,
        ])
        .ok();
    }
    let left_off = !turned_off_by_fno && stable.is_some_and(|row| !row.is_on());
    match outcome {
        Outcome::Failed(m) => Outcome::Failed(m),
        _ if left_off => Outcome::Manual(format!(
            "left the candidate; {STABLE_ID} is off, as you set it: claude plugin enable {STABLE_ID}"
        )),
        _ => Outcome::Installed("left the candidate for fno@fno; restart Claude Code".into()),
    }
}

/// `want` is this binary's version: the release plugin ships with the same
/// number, so any other `fno@fno` version is stale, older or not (the
/// version scheme was reset once, so 0.4.x predates 0.0.x).
pub fn claude_wire(home: &Path, want: &str, run: Run) -> Outcome {
    // The skills-dir fallback drop loads as fno@skills-dir; detect it by the
    // plugin manifest it lands.
    let dest = home.join(".claude").join("skills").join(SKILLS_DROP);
    if dest.join(".claude-plugin").join("plugin.json").exists() {
        return Outcome::Already("skills-dir".into());
    }
    if let Ok(list) = run(&["claude", "plugin", "list", "--json"]) {
        let rows = plugin_rows(&list);
        // A dev stage is the one plugin that is on; neither channel moves it.
        if !rows.iter().any(|row| row.id == "fno@fno-dev") {
            if let Some(tag) = candidate_tag(want) {
                return candidate_wire(home, &tag, &rows, run);
            }
            if rows.iter().any(|row| row.id == CANDIDATE_ID) {
                return leave_candidate(home, want, &list, run);
            }
        }
        if claude_list_has_fno(&list) {
            return match claude_fno_version(&list) {
                Some(old) if old != want => claude_upgrade(&old, want, run),
                _ => Outcome::Already(String::new()),
            };
        }
    }
    // Preferred path: marketplace add + plugin install, each retried once on
    // a transient failure. An old `claude` lacks the `plugin` subcommand
    // entirely; route straight to skills-dir, with nothing to retry or report.
    if run(&["claude", "plugin", "--help"]).is_ok() {
        let add = &["claude", "plugin", "marketplace", "add", MARKETPLACE];
        let install = &["claude", "plugin", "install", "fno@fno"];
        let preferred_failure = retry_once(add, run).or_else(|| retry_once(install, run));
        return match preferred_failure {
            None => Outcome::Installed(String::new()),
            Some(e) => skills_dir_fallback(&dest, run, Some(e)),
        };
    }
    skills_dir_fallback(&dest, run, None)
}

/// Run `argv`, retrying once on failure. `None` on success; the second
/// attempt's error on failure, already carrying the command and its exit
/// detail, from `run`'s own error shape.
fn retry_once(argv: &[&str], run: Run) -> Option<String> {
    run(argv).err().and_then(|_| run(argv).err())
}

/// The command a person runs once their network or the marketplace is
/// healthy again, to move off the skills-dir fallback onto the updating path.
const CLAUDE_INSTALL_FIX: &str =
    "claude plugin marketplace add fnodotdev/fno && claude plugin install fno@fno";

/// The resilience leg: an old `claude` with no `plugin` subcommand, or a
/// marketplace add / plugin install that still failed after its retry.
/// `preferred_failure`, when given, names what failed, so the clone's
/// "Installed" note stays honest about the degraded path instead of
/// reading as a clean install.
fn skills_dir_fallback(dest: &Path, run: Run, preferred_failure: Option<String>) -> Outcome {
    // A prior clone that failed leaves a non-empty dest without a valid
    // plugin.json; git clone refuses to write into it. Clear it so a re-run
    // recovers.
    if dest.exists() {
        if let Err(e) = std::fs::remove_dir_all(dest) {
            return Outcome::Failed(format!(
                "could not clear the stale skills-dir clone at {}: {e}",
                dest.display()
            ));
        }
    }
    match run(&[
        "git",
        "clone",
        "--depth",
        "1",
        REPO_URL,
        &dest.display().to_string(),
    ]) {
        Ok(_) => Outcome::Installed(match preferred_failure {
            Some(fail) => format!(
                "skills-dir; no `claude plugin update`; {fail}; finish it yourself: `{CLAUDE_INSTALL_FIX}`"
            ),
            None => "skills-dir; no `claude plugin update`".into(),
        }),
        Err(e) => Outcome::Failed(e),
    }
}

/// Refresh the catalog, update the plugin, and re-read the version: a run
/// that leaves the old version names the command that finishes it.
fn claude_upgrade(old: &str, want: &str, run: Run) -> Outcome {
    const FIX: &str = "claude plugin marketplace update fno && claude plugin update fno@fno";
    for argv in [
        &["claude", "plugin", "marketplace", "update", "fno"][..],
        &["claude", "plugin", "update", "fno@fno"][..],
    ] {
        if let Err(e) = run(argv) {
            return Outcome::Failed(format!(
                "the fno plugin is {old} but this fno is {want}; run `{FIX}`; the update failed: {}",
                one_line(&e)
            ));
        }
    }
    match run(&["claude", "plugin", "list", "--json"])
        .ok()
        .and_then(|list| claude_fno_version(&list))
    {
        Some(now) if now == want => {
            Outcome::Installed(format!("upgraded {old} -> {want}; restart Claude Code"))
        }
        now => Outcome::Failed(format!(
            "the fno plugin is still {} after `claude plugin update` but this fno is {want}; run `{FIX}`",
            now.as_deref().unwrap_or("unreadable")
        )),
    }
}

/// The plugin tree the Claude leg left on disk: the `fno@fno` row of
/// `installed_plugins.json`, else the skills-dir drop. A CLI-only install
/// carries no checkout, so the gemini and opencode legs install from this
/// copy. `None` when Claude is absent or wired nothing.
pub fn claude_tree(home: &Path) -> Option<PathBuf> {
    claude_tree_for(home, env!("CARGO_PKG_VERSION"))
}

/// [`claude_tree`] for a named program version: a candidate reads the
/// `fno@fno-rc` row, and that row only.
pub fn claude_tree_for(home: &Path, version: &str) -> Option<PathBuf> {
    let id = if candidate_tag(version).is_some() {
        CANDIDATE_ID
    } else {
        STABLE_ID
    };
    #[derive(serde::Deserialize)]
    struct Registry {
        #[serde(default)]
        plugins: std::collections::BTreeMap<String, Vec<Row>>,
    }
    #[derive(serde::Deserialize)]
    struct Row {
        #[serde(rename = "installPath", default)]
        install_path: String,
    }
    let is_tree = |p: &Path| p.join(".claude-plugin").join("plugin.json").is_file();
    let registry = home.join(".claude/plugins/installed_plugins.json");
    let from_registry = std::fs::read_to_string(registry)
        .ok()
        .and_then(|text| serde_json::from_str::<Registry>(&text).ok())
        .and_then(|reg| {
            reg.plugins
                .get(id)?
                .iter()
                .map(|row| PathBuf::from(&row.install_path))
                .find(|p| is_tree(p))
        });
    from_registry.or_else(|| {
        let drop = home.join(".claude").join("skills").join(SKILLS_DROP);
        is_tree(&drop).then_some(drop)
    })
}

// --- gemini -----------------------------------------------------------------

pub fn gemini_wire(tree: Option<&Path>, run: Run) -> Outcome {
    if let Ok(list) = run(&["gemini", "extensions", "list"]) {
        if list.contains("footnote") {
            return Outcome::Already(String::new());
        }
    }
    // The install command layer hard-codes its y/n consent prompt on, with no
    // bypass flag, and at EOF stdin it exits 0 having installed NOTHING
    // (gemini-cli 0.7.0: piped `y` installs, /dev/null stdin no-ops). The
    // answer rides a printf pipe inside the command, so the bounded
    // nulled-stdin runner still feeds it; the pipeline's status is gemini's
    // own, which is what the leg decides on.
    //
    // A GitHub source cannot install: the release carries binary assets only,
    // so gemini falls back to the release's source tarball, extracts it
    // without stripping its top directory, and then looks for the manifest
    // at the wrong depth. The local tree Claude left installs by path; the
    // URL stays the answer for a machine with no Claude tree.
    let local = tree.filter(|t| t.join("gemini-extension.json").is_file());
    let outcome = match local {
        Some(t) => {
            let path = t.display().to_string();
            run(&[
                "sh",
                "-c",
                "printf 'y\\n' | gemini extensions install --path \"$1\"",
                "sh",
                path.as_str(),
            ])
        }
        None => {
            let install = format!("printf 'y\\n' | gemini extensions install {REPO_URL}");
            run(&["sh", "-c", install.as_str()])
        }
    };
    match outcome {
        Ok(_) => Outcome::Installed(String::new()),
        Err(e) => Outcome::Failed(e),
    }
}

// --- codex ------------------------------------------------------------------

/// Map the codex arm's `--json` receipt to an outcome. Pure.
pub fn parse_codex_receipt(out: &str) -> Outcome {
    let Some(v) = receipt_json(out) else {
        return Outcome::Failed("unreadable receipt from the codex arm".into());
    };
    let note = v
        .get("note")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    match v.get("status").and_then(Value::as_str) {
        Some("installed") => Outcome::Installed(note),
        Some("already-installed") => Outcome::Already(note),
        _ => Outcome::Failed(note),
    }
}

const CODEX_FINISH: &str = "fno config plugin install codex --release";

const CODEX_HOOKS_APPROVED: &str = "F[no] also approved its own hooks in Codex, so Codex does not ask you to review them. Your own hooks are untouched. The approvals are the `trusted_hash` lines in Codex's config.toml.";

/// The line that tells the person setup approved fno's own Codex hooks. None
/// when the plugin did not install, or when the note says the approval failed.
pub fn codex_hooks_line(outcome: &Outcome) -> Option<String> {
    match outcome {
        Outcome::Installed(note) | Outcome::Already(note)
            if !note.contains("codex hook trust FAILED") =>
        {
            Some(format!("  Codex CLI: {CODEX_HOOKS_APPROVED}"))
        }
        _ => None,
    }
}

/// A fresh install and any dev-channel install stay; anything else converges
/// onto release, through a candidate proven in a throwaway CODEX_HOME.
pub fn codex_wire(agents: &Path, run: Run) -> Outcome {
    match run(&[
        agents_str(agents),
        "plugin-install",
        "--json",
        "--release",
        "codex",
    ]) {
        Ok(out) => parse_codex_receipt(&out),
        Err(e) if e.starts_with("timed out after") => Outcome::Failed(format!(
            "timed out after {CODEX_TIMEOUT_SECS}s; finish it with `{CODEX_FINISH}`"
        )),
        Err(e) => Outcome::Failed(e),
    }
}

// --- opencode ---------------------------------------------------------------

/// The opencode receipt's `status` decides: installed/partial count as
/// installed. Pure.
pub fn parse_opencode_receipt(out: &str) -> Outcome {
    let Some(v) = receipt_json(out) else {
        return Outcome::Failed("unreadable install receipt".into());
    };
    let note = format!(
        "{} file(s) (footnote {}) -> {}",
        v.get("written").and_then(Value::as_u64).unwrap_or(0),
        v.get("version").and_then(Value::as_str).unwrap_or("?"),
        v.get("config_dir").and_then(Value::as_str).unwrap_or("?"),
    );
    match v.get("status").and_then(Value::as_str) {
        Some(s) if s == "installed" || s == "partial" => Outcome::Installed(note),
        _ => Outcome::Failed(note),
    }
}

pub fn opencode_wire(agents: &Path, tree: Option<&Path>, run: Run) -> Outcome {
    // The flags ride AHEAD of the harness word: a deployed binary older than
    // that change parses the first flag as the mode and refuses, so a stale
    // binary can answer a PROBE with an install, never the reverse.
    if let Ok(out) = run(&[
        agents_str(agents),
        "plugin-install",
        "--installed",
        "--json",
        "opencode",
    ]) {
        if let Some(v) = receipt_json(&out) {
            if v.get("status").and_then(Value::as_str) == Some("installed") {
                return Outcome::Already(String::new());
            }
        }
    }
    // A CLI-only install has no stage and no checkout; the door's plugin-root hint
    // names the Claude leg's copy instead of refusing with nothing to read.
    let hint = tree.map(|t| format!("CLAUDE_PLUGIN_ROOT={}", t.display()));
    // Exit 3 is the door's `partial`: installed, with the person's edited
    // files kept and named. The receipt on stdout decides, not the exit.
    let mut argv: Vec<&str> = vec![
        "sh",
        "-c",
        "\"$@\"; s=$?; [ \"$s\" -eq 3 ] && exit 0; exit \"$s\"",
        "sh",
    ];
    if let Some(h) = hint.as_deref() {
        argv.extend(["env", h]);
    }
    argv.extend([agents_str(agents), "plugin-install", "--json", "opencode"]);
    match run(&argv) {
        Ok(out) => parse_opencode_receipt(&out),
        Err(e) => Outcome::Failed(e),
    }
}

fn agents_str(agents: &Path) -> &str {
    // The resolved sibling path is valid UTF-8 on every supported host; a
    // non-UTF-8 PATH entry here means the run cannot name the binary anyway.
    agents.to_str().unwrap_or("fno-agent")
}

// --- pi ---------------------------------------------------------------------

const PI_EXTENSION_REL: &str = "cli/src/fno/setup/assets/pi/footnote.ts";

/// The pi extension shipped in this binary: a release-tarball install carries
/// binaries only, so a fresh install has no plugin tree when the wire runs.
/// Vendored from the repo asset; the drift assert in `setup_autowire_tests`
/// pins the copy byte-identical (the state-root TSV pattern).
pub const PI_EXTENSION_EMBEDDED: &str = include_str!("../assets/pi/footnote.ts");

/// The pi extension source: the plugin tree's copy when one exists, else the
/// install-asset copy this wire materializes from the shipped bytes. `None`
/// only when even the shipped copy cannot land, so the wire line fails by
/// name instead of guessing.
fn pi_extension_src() -> Option<String> {
    let tree = crate::cli_hooks::plugin_script(PI_EXTENSION_REL);
    pi_extension_src_at(&tree, &pi_asset_path()).map(|p| p.display().to_string())
}

/// [`pi_extension_src`] with the world passed in, so the fallback order is
/// assertable without env surgery.
pub fn pi_extension_src_at(tree_src: &Path, asset: &Path) -> Option<PathBuf> {
    if tree_src.is_file() {
        return Some(tree_src.to_path_buf());
    }
    materialize_pi_asset_at(asset, PI_EXTENSION_EMBEDDED)
}

/// Write the shipped extension into the install assets when it is missing or
/// stale, and return its path. The fno-agent door reads the same path as the
/// last `default_pi_extension_src` fallback, so its later status probes
/// compare the install against the bytes this wire served.
pub fn materialize_pi_asset_at(asset: &Path, embedded: &str) -> Option<PathBuf> {
    let fresh = std::fs::read(asset)
        .map(|bytes| bytes == embedded.as_bytes())
        .unwrap_or(false);
    if !fresh {
        std::fs::create_dir_all(asset.parent()?).ok()?;
        std::fs::write(asset, embedded).ok()?;
    }
    asset.is_file().then_some(asset.to_path_buf())
}

/// The install-asset copy's path: `$FNO_HOME/install/assets/pi/footnote.ts`,
/// anchored on the same FNO_HOME-then-`~/.fno` root the plugin-root readers
/// resolve (`cli_hooks::plugin_script`).
fn pi_asset_path() -> PathBuf {
    let root = crate::cli_hooks::env_path("FNO_HOME").unwrap_or_else(|| home_dir().join(".fno"));
    root.join("install/assets/pi/footnote.ts")
}

/// The two fields of the pi door's `--status` receipt this wire decides on.
#[derive(serde::Deserialize)]
struct PiStatus {
    installed: bool,
    #[serde(default)]
    skills: String,
}

/// Wire the pi extension into `harness` (pi, or omp, which loads the same
/// file from its own agent dir). `tree` is the Claude leg's plugin copy.
pub fn pi_wire(
    harness: &str,
    agents: &Path,
    src: Option<&str>,
    tree: Option<&Path>,
    run: Run,
) -> Outcome {
    let Some(src) = src else {
        return Outcome::Failed(format!(
            "no plugin tree carries {PI_EXTENSION_REL}; cannot locate the pi extension source"
        ));
    };
    if let Ok(out) = run(&[
        agents_str(agents),
        "plugin-install",
        harness,
        "--status",
        "--extension-src",
        src,
        "--json",
    ]) {
        if let Ok(s) = serde_json::from_str::<PiStatus>(out.trim()) {
            // An install whose skills do not resolve runs again once a tree
            // can supply them, and says so until then.
            let unresolved = s.skills.starts_with("unresolved");
            if s.installed && !(unresolved && tree.is_some()) {
                return Outcome::Already(if unresolved {
                    format!("skills: {}", s.skills)
                } else {
                    String::new()
                });
            }
        }
    }
    // The door persists the hinted tree as the plugin-root pointer when none
    // is set, so a later pi session finds its skills too.
    let hint = tree.map(|t| format!("CLAUDE_PLUGIN_ROOT={}", t.display()));
    let mut argv: Vec<&str> = Vec::new();
    if let Some(h) = hint.as_deref() {
        argv.extend(["env", h]);
    }
    argv.extend([
        agents_str(agents),
        "plugin-install",
        harness,
        "--extension-src",
        src,
        "--json",
    ]);
    match run(&argv) {
        Ok(out) => match serde_json::from_str::<Value>(out.trim()) {
            Ok(v) => {
                let note = v
                    .get("note")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                match v.get("status").and_then(Value::as_str) {
                    Some("installed") => Outcome::Installed(note),
                    Some(other) => Outcome::Failed(format!("{other}: {note}")),
                    None => Outcome::Failed("unreadable install receipt".into()),
                }
            }
            Err(_) => Outcome::Failed("unreadable install receipt".into()),
        },
        Err(e) => Outcome::Failed(format!("{e}; run `fno update --rust`")),
    }
}

// --- agy --------------------------------------------------------------------

/// The three plugin-shipped agy adapters (Stop adapter, role inject, lead
/// guard), empty when this CLI-only install carries none. The Stop adapter is
/// load-bearing: without it the wiring degrades to manual.
pub fn agy_paths() -> [String; 3] {
    let one = |rel: &str| {
        let path = crate::cli_hooks::plugin_script_durable(rel);
        if path.is_file() {
            path.display().to_string()
        } else {
            String::new()
        }
    };
    [
        one("hooks/footnote-agy-target-stop-hook.sh"),
        one("hooks/agy-team-inject.sh"),
        one("hooks/agy-pretool.sh"),
    ]
}

fn agy_wire(agents: &Path, paths: [String; 3], home: &Path, run: Run) -> Outcome {
    let [adapter, role, guard] = paths;
    if adapter.is_empty() {
        return Outcome::Manual(
            "not supported on this machine yet: the plugin files are not here; rerun \
             `fno config setup auto-wire` with network access"
                .into(),
        );
    }
    let release = fno_agent::plugin_tree::release_dir(&fno_agent::plugin_tree::fno_home());
    let root = Path::new(&adapter).parent().and_then(Path::parent);
    let tree = root
        .filter(|r| r.starts_with(&release))
        .map(Path::to_path_buf);
    let hooks_file = home.join(".gemini").join("config").join("hooks.json");
    let hooks = hooks_file.display().to_string();
    // Probe first: a stale fno-agent binary IGNORES unknown flags and would
    // fall through to the old full plugin install. A current one answers
    // --hooks-status with a JSON status object naming the file.
    let probe_ok = run(&[
        agents_str(agents),
        "plugin-install",
        "agy",
        "--hooks-status",
        "--hooks-file",
        &hooks,
        "--json",
    ])
    .ok()
    .and_then(|out| serde_json::from_str::<Value>(out.trim()).ok())
    .map(|v| v.get("file").is_some())
    .unwrap_or(false);
    if !probe_ok {
        return Outcome::Failed(
            "the fno-agent binary does not answer --hooks-status; run `fno update --rust`".into(),
        );
    }
    let mut argv = vec![
        agents_str(agents).to_string(),
        "plugin-install".into(),
        "agy".into(),
        "--hooks".into(),
        "--adapter".into(),
        adapter,
        "--hooks-file".into(),
        hooks,
    ];
    if !role.is_empty() {
        argv.push("--promote".into());
        argv.push(role);
    }
    if !guard.is_empty() {
        argv.push("--guard".into());
        argv.push(guard);
    }
    argv.push("--json".into());
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    match run(&refs) {
        Ok(out) => {
            let note = serde_json::from_str::<Value>(out.trim())
                .ok()
                .and_then(|v| v.get("note").and_then(Value::as_str).map(String::from))
                .unwrap_or_else(|| "Stop hook installed".into());
            agy_import(tree.as_deref(), note, run)
        }
        Err(e) => Outcome::Failed(e),
    }
}

/// Give agy the plugin from the release tree, which brings the skills, and
/// say what ran. It gets the three entries `scripts/install/agy-plugin.sh`
/// stages, never the tree: agy copies what it is handed with links followed,
/// and a bundled hooks file registers the stop gate a second time. A checkout
/// is never handed over at all.
pub fn agy_import(tree: Option<&Path>, hooks_note: String, run: Run) -> Outcome {
    let Some(tree) = tree else {
        return Outcome::Installed(hooks_note);
    };
    let real = std::fs::canonicalize(tree).unwrap_or_else(|_| tree.to_path_buf());
    let staging = std::env::temp_dir().join(format!("fno-agy-plugin-{}", std::process::id()));
    let payload = staging.join("footnote");
    let from = |name: &str| real.join(name).display().to_string();
    let to = payload.display().to_string();
    let imported = std::fs::create_dir_all(&payload)
        .map_err(|e| format!("{to}: {e}"))
        .and_then(|()| {
            run(&[
                "cp",
                "-R",
                &from("plugin.json"),
                &from("skills"),
                &from("agents"),
                &to,
            ])
        })
        .and_then(|_| run(&["agy", "plugin", "install", &to]));
    std::fs::remove_dir_all(&staging).ok();
    match imported {
        Ok(_) => Outcome::Installed(format!("plugin imported; {hooks_note}")),
        Err(e) => Outcome::Failed(format!("plugin import failed: {e}; {hooks_note}")),
    }
}

/// This release's own plugin files, fetched once when a tool that ships no
/// copy of them is here. None leaves the Claude leg's copy to the legs.
fn shared_tree(found: &[&Harness]) -> Option<PathBuf> {
    if !found
        .iter()
        .any(|h| matches!(h.name, "opencode" | "pi" | "omp" | "agy"))
    {
        return None;
    }
    match fno_agent::plugin_tree::ensure(env!("CARGO_PKG_VERSION")) {
        Ok(root) => root,
        Err(e) => {
            println!("  plugin files: not downloaded ({e})");
            None
        }
    }
}

// --- footnote ---------------------------------------------------------------

/// footnote loads `~/.footnote/plugins/fno` in place. The install links the
/// full stage there, and its receipt line names the link.
pub fn footnote_wire(agents: &Path, run: Run) -> Outcome {
    match run(&[agents_str(agents), "plugin-install", "footnote"]) {
        Ok(out) => Outcome::Installed(
            out.lines()
                .find_map(|l| l.strip_prefix("plugin install footnote: "))
                .unwrap_or_default()
                .to_string(),
        ),
        Err(e) => Outcome::Failed(e),
    }
}

// --- main -------------------------------------------------------------------

pub(crate) struct Harness {
    pub(crate) name: &'static str,
    pub(crate) label: &'static str,
}

pub(crate) const HARNESS_LIST: [Harness; 8] = [
    Harness {
        name: "claude",
        label: "Claude Code",
    },
    Harness {
        name: "gemini",
        label: "Gemini CLI",
    },
    Harness {
        name: "codex",
        label: "Codex CLI",
    },
    Harness {
        name: "opencode",
        label: "OpenCode",
    },
    Harness {
        name: "pi",
        label: "pi",
    },
    Harness {
        name: "omp",
        label: "oh-my-pi",
    },
    Harness {
        name: "agy",
        label: "Antigravity CLI",
    },
    Harness {
        name: "footnote",
        label: "footnote",
    },
];

/// Detect, wire, print. Always exit 0: the CLI install this follows already
/// succeeded, and every wiring outcome - installed, kept, manual, failed -
/// is named on its own line.
pub fn run() -> i32 {
    let home = home_dir();
    let agents = crate::digest_overlay::fno_agent_bin();
    let agents_ok = std::fs::metadata(&agents)
        .map(|m| m.is_file())
        .unwrap_or(false);
    let list: &'static [Harness] = &HARNESS_LIST;
    let (found, skipped): (Vec<&Harness>, Vec<&Harness>) =
        list.iter().partition(|h| on_path(h.name));
    fn labels(hs: &[&Harness]) -> String {
        hs.iter().map(|h| h.label).collect::<Vec<_>>().join(", ")
    }
    if found.is_empty() {
        println!("  no agent CLIs detected on PATH - nothing to wire.");
        return 0;
    }
    println!("found: {}", labels(&found));
    if !skipped.is_empty() {
        println!("  skipped (not on PATH): {}", labels(&skipped));
    }
    let want = env!("CARGO_PKG_VERSION");
    let mut failures: Vec<String> = Vec::new();
    // An unset HOME would resolve the claude/agy config paths against the
    // working directory; refuse those two rather than wire into the CWD.
    let home_missing = home.as_os_str().is_empty();
    let no_home =
        || Outcome::Failed("HOME is not set; cannot resolve the harness config dir".into());
    let real_run = |argv: &[&str]| run_capped(argv, SUBPROCESS_TIMEOUT_SECS);
    let codex_run = |argv: &[&str]| run_capped(argv, CODEX_TIMEOUT_SECS);
    let release = shared_tree(&found);
    let leg_tree = || release.clone().or_else(|| claude_tree(&home));
    for h in found {
        println!("  {}: wiring...", h.label);
        let outcome = match h.name {
            "claude" if home_missing => no_home(),
            "claude" => claude_wire(&home, want, &real_run),
            "gemini" => gemini_wire(claude_tree(&home).as_deref(), &real_run),
            "codex" if !agents_ok => {
                Outcome::Failed("the fno-agent binary is missing; run `fno update`".into())
            }
            "codex" => codex_wire(&agents, &codex_run),
            "opencode" => {
                if agents_ok {
                    opencode_wire(&agents, leg_tree().as_deref(), &real_run)
                } else {
                    Outcome::Failed("the fno-agent binary is missing; run `fno update`".into())
                }
            }
            "pi" | "omp" => {
                if !agents_ok {
                    Outcome::Failed("the fno-agent binary is missing; run `fno update`".into())
                } else {
                    let src = pi_extension_src();
                    pi_wire(
                        h.name,
                        &agents,
                        src.as_deref(),
                        leg_tree().as_deref(),
                        &real_run,
                    )
                }
            }
            "footnote" if home_missing => no_home(),
            "footnote" if !agents_ok => {
                Outcome::Failed("the fno-agent binary is missing; run `fno update`".into())
            }
            "footnote" => footnote_wire(&agents, &real_run),
            _ => {
                if home_missing {
                    no_home()
                } else if !agents_ok {
                    Outcome::Failed("the fno-agent binary is missing; run `fno update`".into())
                } else {
                    agy_wire(&agents, agy_paths(), &home, &real_run)
                }
            }
        };
        if let Outcome::Failed(detail) = &outcome {
            failures.push(format!("== {} ==\n{detail}\n", h.label));
        }
        println!("{}", outcome_line(h.label, &outcome));
        if h.name == "codex" {
            if let Some(line) = codex_hooks_line(&outcome) {
                println!("{line}");
            }
        }
    }
    if !failures.is_empty() {
        let log = failure_log();
        let written = log
            .parent()
            .is_some_and(|dir| std::fs::create_dir_all(dir).is_ok())
            && std::fs::write(&log, failures.concat()).is_ok();
        if written {
            println!("  full failure output: {}", log.display());
        }
    }
    0
}

/// Where the last auto-wire run keeps each failure's whole output, beside
/// the wizard's report.
fn failure_log() -> PathBuf {
    crate::state_layout::place(&crate::model_catalog::state_dir(), "sidecar")
        .join("auto-wire-failures.log")
}
