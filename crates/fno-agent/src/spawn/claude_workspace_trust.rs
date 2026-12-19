//! Workspace-trust preflight for claude spawns.
//!
//! Claude refuses an untrusted cwd with `Workspace not trusted. Run claude in
//! <dir> once and accept the trust prompt, then retry.` - but only AFTER the
//! spawn has paid the `max_live` queue and the routing, and the bg wrapper
//! then reports exit 0 over the harness's EXIT=1, so the refusal is easy to
//! miss twice. This preflight reads `projects[...]` trust flags from the
//! claude config the spawn resolves - the cwd, its canonical form, a linked
//! worktree's main checkout, and the nearest accepted ancestor, cwd and
//! every `--add-dir` grant alike (claude 2.1.340+ trust-checks added
//! folders, not just the cwd) - and refuses BEFORE the gate queue, naming
//! every untrusted directory. Print mode is the measured exception: claude
//! -p enforces no workspace trust check on 2.1.341, cwd or grants, which is
//! why the headless lane stays in the skip set below.
//!
//! Read-only by contract: fno never flips the flag. Trust is the user's to
//! accept.
//!
//! Leg boundary: the preflight runs in the fno-agent client, which every
//! `fno agent spawn` passes through, an `--account` run included.

use crate::harness::{AsHarness, Harness};
use std::path::{Path, PathBuf};

/// The config root whose `.claude.json` the launched claude reads: the
/// account record's own dir when it pins one, else the ambient
/// `CLAUDE_CONFIG_DIR`, else `$HOME`.
///
/// Known limit: a managed account with no `config_dir` rides the shared slot
/// and Python pins `CLAUDE_CONFIG_DIR=$HOME/.claude` for it; this resolution
/// reads `$HOME` there, so a machine that keeps those two trust stores in
/// disagreement can pass or refuse one rung off. The refusal names the file
/// it read, so the remedy stays actionable.
pub fn resolved_config_root(account: Option<&str>) -> PathBuf {
    if let Some(dir) = account
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .and_then(account_record_config_dir)
    {
        return dir;
    }
    if let Some(cfg) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(cfg);
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// The `config_dir` of one account record, read from the GLOBAL config only:
/// Python's `--account` resolver calls `load_providers(repo_root=None)`, so a
/// project-local accounts block never reaches it, and the preflight that
/// predicts the pinned dir must not read one either.
fn account_record_config_dir(id: &str) -> Option<PathBuf> {
    let records =
        crate::accounts::records::layer_records(&crate::agents_config::global_config_path()?);
    for record in records.iter().rev() {
        // Last wins, matching Python's by_id dict on a duplicate id.
        if record.get("id").and_then(|v| v.as_str()) == Some(id) {
            return record
                .get("config_dir")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(expand_home);
        }
    }
    None
}

fn expand_home(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(raw)
}

/// Why the preflight stays silent: a non-claude harness has no trust dialog,
/// a pane can answer it interactively (that IS the remedy), headless runs
/// `claude -p`, which never asks for trust (probed on 2.1.296 with tool calls
/// in a dir with no trust entry; re-probed on 2.1.341 against the added
/// 2.1.340 grant check: with neither the cwd nor the `--add-dir` grant
/// carrying a trust flag, the run starts, reads the granted dir, and writes
/// no trust flag), and a cwd that never resolves names a dir the spawn would
/// refuse on its own.
#[derive(Debug)]
pub enum Skip {
    NotClaude,
    InteractivePane,
    PrintMode,
    UnresolvableCwd,
}

/// The skip set as one predicate, the single spelling both readers use: the
/// preflight below, and the spawn seam's cwd choice, which must know whether
/// the refusal it predicts would fire before it points claude at a tree
/// minted this second. `thread` and its normalized `bg` spelling read the
/// same way; only `pane` and `headless` skip.
pub fn checks_workspace(provider: &str, substrate: &str) -> bool {
    skip_reason(provider, substrate).is_none()
}

fn skip_reason(provider: &str, substrate: &str) -> Option<Skip> {
    if provider.as_harness() != Harness::Claude {
        return Some(Skip::NotClaude);
    }
    if substrate == "pane" {
        return Some(Skip::InteractivePane);
    }
    if substrate == "headless" {
        return Some(Skip::PrintMode);
    }
    None
}

#[derive(Debug)]
pub enum Verdict {
    Trusted,
    /// `dirs` are every directory judged untrusted: the cwd first, then the
    /// grants in order, each resolved against the caller when the spawn
    /// named none, so the remedy names real paths.
    Untrusted {
        config_json: String,
        dirs: Vec<String>,
    },
}

/// The main checkout of a git linked worktree: `<cwd>/.git` is a regular
/// file whose line reads `gitdir: <main>/.git/worktrees/<name>`, so the
/// main repo is string surgery on that line, no git subprocess. A plain
/// checkout (`.git` is a directory) or a missing file yields None.
fn worktree_main_repo(cwd: &Path) -> Option<PathBuf> {
    let gitfile = cwd.join(".git");
    if !gitfile.is_file() {
        return None;
    }
    let content = std::fs::read_to_string(&gitfile).ok()?;
    let line = content.lines().next()?.trim();
    let target = line.strip_prefix("gitdir:")?.trim();
    let idx = target.find("/.git/worktrees/")?;
    let main = &target[..idx];
    if main.is_empty() {
        return None;
    }
    Some(PathBuf::from(main))
}

/// Read the trust flags for `cwd` plus every granted dir out of
/// `root/.claude.json`. Each directory is accepted under both the path as
/// given and its canonicalized form: claude stores the resolved absolute
/// path, and the caller may have passed a symlinked spelling. A directory
/// whose canonical form one earlier entry already carries is the same
/// directory, so it is judged once. Untrusted carries every miss, cwd
/// first, then the grants in order.
pub fn check_dirs(root: &Path, cwd: &Path, grants: &[String]) -> Verdict {
    let config_json = root.join(".claude.json");
    // One read, one parse: the candidates below retest keys, not the file.
    let parsed: Option<serde_json::Value> = std::fs::read_to_string(&config_json)
        .ok()
        .and_then(|data| serde_json::from_str(&data).ok());
    let trusted = |key: &str| -> Option<bool> {
        parsed
            .as_ref()?
            .get("projects")?
            .get(key)?
            .get("hasTrustDialogAccepted")
            .and_then(|v| v.as_bool())
    };
    let mut misses: Vec<String> = Vec::new();
    let mut canon_seen: Vec<String> = Vec::new();
    for dir in std::iter::once(cwd.to_string_lossy().to_string()).chain(grants.iter().cloned()) {
        let canon = std::fs::canonicalize(Path::new(&dir))
            .ok()
            .map(|p| p.to_string_lossy().to_string());
        if let Some(canon) = &canon {
            if canon_seen.contains(canon) {
                continue;
            }
            canon_seen.push(canon.clone());
        }
        // Per-directory candidate walk, mirroring claude's own coverage
        // resolution: the dir as given, its canonical form, a linked
        // worktree's main checkout (worktrees whose main repo was accepted
        // open with no prompt of their own), then the nearest-first
        // ancestors. The first explicit flag decides: true admits, an
        // explicit false refuses (a nearer deny must beat a farther grant,
        // or the walk would admit a worktree the store itself records as
        // unaccepted), absence defers outward.
        let mut keys: Vec<String> = vec![dir.clone()];
        if let Some(canon) = &canon {
            keys.push(canon.clone());
        }
        if let Some(main) = worktree_main_repo(Path::new(&dir)) {
            keys.push(main.to_string_lossy().to_string());
            if let Ok(main_canon) = std::fs::canonicalize(&main) {
                keys.push(main_canon.to_string_lossy().to_string());
            }
        }
        let base = match &canon {
            Some(canon) => PathBuf::from(canon),
            None => PathBuf::from(dir.as_str()),
        };
        let mut ancestor = base.as_path();
        while let Some(parent) = ancestor.parent() {
            keys.push(parent.to_string_lossy().to_string());
            ancestor = parent;
        }
        if keys.iter().find_map(|key| trusted(key)) != Some(true) {
            misses.push(dir.clone());
        }
    }
    if misses.is_empty() {
        Verdict::Trusted
    } else {
        Verdict::Untrusted {
            config_json: config_json.display().to_string(),
            dirs: misses,
        }
    }
}

/// The cwd-only verdict the node launch-dir choice reads: does claude trust
/// this one directory, grants aside.
pub fn check(root: &Path, cwd: &Path) -> Verdict {
    check_dirs(root, cwd, &[])
}

/// One call for the spawn seam: `None` skips the check, a verdict decides it.
pub fn preflight(
    provider: &str,
    substrate: &str,
    account: Option<&str>,
    cwd: &str,
) -> Result<Verdict, Skip> {
    if let Some(skip) = skip_reason(provider, substrate) {
        return Err(skip);
    }
    let dir = PathBuf::from(cwd);
    let dir = if dir.is_absolute() {
        dir
    } else {
        // A relative `--cwd` resolves against the caller at exec time; mirror
        // that so the key matches what claude will store.
        match std::env::current_dir() {
            Ok(base) => base.join(dir),
            Err(_) => return Err(Skip::UnresolvableCwd),
        }
    };
    let root = resolved_config_root(account);
    // The argv carries one `--add-dir` per grant the seam publishes, and
    // claude 2.1.340+ trust-checks each one, so the preflight judges the
    // same set the argv builder emits: none when the eval is sealed.
    let sealed = std::env::var_os(crate::spawn_seam::EVALS_SEALED_ENV).is_some_and(|v| v == "1");
    let grants = crate::spawn_seam::granted_dirs(&dir, sealed);
    Ok(check_dirs(&root, &dir, &grants))
}

/// The spawn seam's one-line entry: `true` means the refusal is already
/// printed and the caller must exit 2. Sits before the gate queue so an
/// untrusted workspace costs no queue wait and no routing, and the refusal
/// is one loud stderr line instead of a paid-then-silent harness death.
/// Takes the params OBJECT: a non-object value reads as fieldless, and every
/// skip below fires the same way it would for a missing provider.
pub fn spawn_preflight_refuses(params: &serde_json::Value, substrate: &str) -> bool {
    // FNO_SPAWN_GATE=0 is the operator bypass both gate implementations
    // honor. This preflight is gate-adjacent: the bypass excuses it the same
    // way, so a lane exercised under the bypass keeps its own refusal order.
    if std::env::var_os("FNO_SPAWN_GATE").is_some_and(|v| v == "0") {
        return false;
    }
    let provider = params
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or("codex");
    let Ok(Verdict::Untrusted { config_json, dirs }) = preflight(
        provider,
        substrate,
        params.get("account").and_then(|v| v.as_str()),
        params
            .get("cwd")
            .and_then(|v| v.as_str())
            .unwrap_or_default(),
    ) else {
        return false;
    };
    eprintln!(
        "Workspace not trusted. Run claude in each directory once and accept the trust prompt, \
         then retry: {}. (trust read from {config_json})",
        dirs.join(", ")
    );
    true
}

#[cfg(test)]
#[path = "claude_workspace_trust_tests.rs"]
mod tests;
