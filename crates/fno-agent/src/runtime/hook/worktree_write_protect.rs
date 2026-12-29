//! fold of `hooks/worktree-write-protect.sh` into `gate.rs`'s chain, for
//! Claude's Edit/Write PreToolUse. Same decision, same block wording as the
//! bash guard; its `guard_decision` row now commits through `gate.rs`'s
//! batch pass (`super::batched_guard_rows`) instead of forking a separate
//! `fno doctor event emit-envelope` per call. Codex still runs the
//! bash script directly (`hooks/codex-hooks.json`); this leg never replaces
//! it there, and the bash script and its test suite stay as Codex's own
//! implementation.

use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize, Default)]
#[serde(default)]
struct Payload {
    tool_name: Option<String>,
    cwd: Option<String>,
    tool_input: ToolInput,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ToolInput {
    file_path: Option<String>,
    command: Option<String>,
}

pub fn run(_args: &[String]) -> i32 {
    let raw = super::read_stdin();
    let payload: Payload = serde_json::from_str(raw.trim()).unwrap_or_default();
    let tool = payload.tool_name.unwrap_or_default();
    let cwd = payload.cwd.unwrap_or_default();
    let cwd_path = Path::new(&cwd);
    if cwd.is_empty() || !cwd_path.is_dir() {
        return finish(&cwd, &tool, None);
    }

    let file_path = payload.tool_input.file_path.unwrap_or_default();
    let command = payload.tool_input.command.unwrap_or_default();
    let targets = super::write_gate::write_targets(&file_path, &command);

    if targets.is_empty() {
        return finish(&cwd, &tool, canonical_protected(cwd_path));
    }

    let Some(protected_root) = crate::paths::canonical_repo_root(cwd_path) else {
        return finish(&cwd, &tool, canonical_protected(cwd_path));
    };

    for t in &targets {
        let abs = absolute(t, &cwd);
        let safe = physical_path(&abs).is_some_and(|phys| target_safe(&phys, &protected_root));
        if !safe {
            return finish(&cwd, &tool, canonical_protected(&protected_root));
        }
    }
    finish(&cwd, &tool, None)
}

/// `branch` is the guard's own canonical-protected verdict: `Some(branch)`
/// blocks with that branch named (an empty string reads as "checkout", the
/// bash default); `None` approves.
fn finish(cwd: &str, tool: &str, branch: Option<String>) -> i32 {
    super::emit_guard_decision(
        Path::new(cwd),
        "worktree-write-protect",
        tool,
        branch.is_some(),
    );
    match branch {
        Some(b) => super::emit_block(&deny_canonical_reason(&b)),
        None => super::emit_allow(),
    }
}

fn deny_canonical_reason(branch: &str) -> String {
    let name = if branch.is_empty() {
        "checkout"
    } else {
        branch
    };
    format!(
        "Canonical {name} is shared; edit blocked before it lands. For a footnote target, run \
         `fno do target start <node>`, then continue in a relocated or new Codex session from \
         the `worktree=` path in its receipt. Or use Codex Worktree mode or Handoff before \
         retrying."
    )
}

pub(crate) fn absolute(t: &str, cwd: &str) -> PathBuf {
    if t.starts_with('/') {
        PathBuf::from(t)
    } else {
        Path::new(cwd).join(t)
    }
}

fn git_out(dir: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = fno_proto::git::git_at(dir);
    cmd.args(args);
    let out = crate::bounded_cmd::output_with_timeout(cmd, 10)?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git_ok(dir: &Path, args: &[&str]) -> bool {
    let mut cmd = fno_proto::git::git_at(dir);
    cmd.args(args);
    crate::bounded_cmd::output_with_timeout(cmd, 10).is_some_and(|o| o.status.success())
}

/// Port of `check-impl-location.sh`'s verdict, read directly for `dir`: is
/// `dir`'s own toplevel the canonical checkout (git-dir == git-common-dir,
/// both-empty included - a corrupt HEAD), and is HEAD main, master, detached
/// (`HEAD`), or unreadable (empty)? `None` on every other case (a linked
/// worktree, a feature branch, a genuinely unborn fresh repo, or no git at
/// all). The branch name returned is the bash default's own input: an empty
/// string reads as "checkout" at the call site, exactly as `${1:-checkout}`
/// did.
///
/// A `worktree.policy = "never"` project makes working on the canonical
/// checkout the policy itself (an Obsidian vault whose working tree IS the
/// product), so a protected verdict here is overridden back to `None` -
/// exactly the carve-out `check-impl-location.sh` applies via `fno agent
/// workspace worktree policy --repo`, resolved in-process instead of
/// shelled out. Fails CLOSED: an unresolvable policy stays protected.
fn canonical_protected(dir: &Path) -> Option<String> {
    // Bash resolves the toplevel FIRST (`git rev-parse --show-toplevel`,
    // `pwd` fallback) and only then tests `.git` AT THAT ROOT. Testing
    // `.git` at `dir` itself reads a subdirectory of a real repo as
    // non-git (no `.git` entry down there), which would wrongly approve a
    // write from inside a protected checkout's own subtree. A `dir` that
    // is not a directory at all (unresolvable cwd) has no toplevel to find
    // and is not protected, mirroring the bash caller's failed `cd`.
    if !dir.is_dir() {
        return None;
    }
    let root_str = git_out(dir, &["rev-parse", "--show-toplevel"])
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dir.display().to_string());
    let root = Path::new(&root_str);
    if !root.join(".git").exists() {
        return None;
    }
    let git_dir = git_out(root, &["rev-parse", "--git-dir"]).unwrap_or_default();
    let git_common_dir = git_out(root, &["rev-parse", "--git-common-dir"]).unwrap_or_default();
    let resolved = |rel: &str| -> String {
        if rel.is_empty() {
            return String::new();
        }
        std::fs::canonicalize(root.join(rel))
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    };
    if resolved(&git_dir) != resolved(&git_common_dir) {
        return None;
    }
    let branch = git_out(root, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    let head_sym = git_out(root, &["symbolic-ref", "--quiet", "HEAD"]).unwrap_or_default();
    let unborn =
        !head_sym.is_empty() && !git_ok(root, &["rev-parse", "--verify", "--quiet", &head_sym]);
    if unborn {
        return None;
    }
    let protected = match branch.as_str() {
        "main" | "master" | "HEAD" | "" => Some(branch),
        _ => None,
    };
    protected.filter(|_| !never_worktree_policy(root))
}

/// `true` only when `root`'s resolved worktree policy is exactly `"never"`.
/// Any resolution error reads as not-never, matching the bash carve-out's
/// fail-closed line (`empty != never`). No `--harness` is passed, mirroring
/// the bash call, which names none either.
fn never_worktree_policy(root: &Path) -> bool {
    crate::runtime::worktree::policy::resolve(root, None).is_ok_and(|pol| pol.policy == "never")
}

/// Port of `fno_physical_path`: dereference a leaf symlink chain (bounded at
/// 40 hops, a loop refuses), then resolve the deepest existing ancestor
/// physically and re-append the not-yet-existing tail unresolved. Unlike
/// `write_gate::physicalize`, this dereferences the LEAF itself first: a
/// symlink pointing at tracked content must resolve to that content, not to
/// its own path, or an ignored symlink alias could launder a write onto the
/// canonical branch.
pub(crate) fn physical_path(path: &Path) -> Option<PathBuf> {
    let mut cur = path.to_path_buf();
    let mut hops = 0;
    while cur.is_symlink() {
        hops += 1;
        if hops > 40 {
            return None;
        }
        let link = std::fs::read_link(&cur).ok()?;
        cur = if link.is_absolute() {
            link
        } else {
            cur.parent().unwrap_or_else(|| Path::new("/")).join(link)
        };
    }
    let mut tail = PathBuf::new();
    let mut dir = cur;
    loop {
        if dir.is_dir() {
            break;
        }
        let name = dir.file_name()?;
        tail = if tail.as_os_str().is_empty() {
            PathBuf::from(name)
        } else {
            Path::new(name).join(&tail)
        };
        let parent = dir.parent()?;
        if parent == dir {
            return None;
        }
        dir = parent.to_path_buf();
    }
    let real = std::fs::canonicalize(&dir).ok()?;
    Some(if tail.as_os_str().is_empty() {
        real
    } else {
        real.join(tail)
    })
}

/// Port of `_target_safe`: the physical destination decides. Outside the
/// protected root is always safe; inside it, only a positively git-ignored
/// path is safe, and an ignored path that is a hard link or symlink alias of
/// TRACKED content is not - that resolution already happened in
/// `physical_path`, so a tracked target always lands as the tracked path
/// itself here.
fn target_safe(phys: &Path, protected_root: &Path) -> bool {
    let s = phys.to_string_lossy();
    if s.contains("/../") || s.ends_with("/..") {
        return false;
    }
    let root_s = protected_root.to_string_lossy();
    let prefixed = format!("{s}/");
    if !prefixed.starts_with(&format!("{root_s}/")) {
        return true;
    }
    if phys == protected_root {
        return false;
    }
    if !git_ok(protected_root, &["check-ignore", "-q", "--", &s]) {
        return false;
    }
    if !phys.is_file() {
        return true;
    }
    let Some(links) = nlink(phys) else {
        return false;
    };
    if links <= 1 {
        return true;
    }
    matches!(shares_inode_with_tracked(phys, protected_root), Some(false))
}

fn nlink(p: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).ok().map(|m| m.nlink())
}

/// `None` is the bash function's "unanswerable" status (2): the caller
/// treats it as unsafe, same as a positive alias.
fn shares_inode_with_tracked(phys: &Path, protected_root: &Path) -> Option<bool> {
    use std::os::unix::fs::MetadataExt;
    let target_meta = std::fs::metadata(phys).ok()?;
    let (tdev, tino) = (target_meta.dev(), target_meta.ino());
    let mut cmd = fno_proto::git::git_at(protected_root);
    cmd.args(["ls-files", "-z", "--cached"]);
    let out = crate::bounded_cmd::output_with_timeout(cmd, 30)?;
    if !out.status.success() {
        return None;
    }
    for rel in out.stdout.split(|&b| b == 0) {
        if rel.is_empty() {
            continue;
        }
        let rel = String::from_utf8_lossy(rel);
        let candidate = protected_root.join(rel.as_ref());
        if let Ok(m) = std::fs::metadata(&candidate) {
            if m.dev() == tdev && m.ino() == tino {
                return Some(true);
            }
        }
    }
    Some(false)
}

#[cfg(test)]
#[path = "worktree_write_protect_tests.rs"]
mod tests;
