//! The stale-spaces lane of `fno-agent reclaim`. The spaces root holds one
//! dir per canonical checkout that ever resolved state, plus one
//! `worktrees/<name>` slice per worktree, and nothing removed them when the
//! source went away: reaped worktrees, job tmp dirs, and per-boot temp dirs
//! each left their space behind. Measured 2026-10-08 on one install: 12,220
//! dirs, 1.8 GB, most of it temp-dir slugs whose source is long gone.
//!
//! A space is judged dead only when its source dir is provably gone. The slug
//! is the canonical path with `/` swapped for `-`, and the swap is lossy when
//! a real segment contains a dash (`my-repo` decodes three ways), so decode
//! by descent: the slug names a live dir when ANY segmentation of it walks to
//! an existing directory. Every stat must answer; a failed read or a spent
//! probe budget keeps the space.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A space whose source is gone waits this long before the lane judges it:
/// long enough that no live session can still be writing its events store
/// through a deleted cwd, short enough that the backlog ages out in days.
pub(crate) const SPACE_GRACE_SECS: u64 = 24 * 3600;

/// Stat budget per slug. The descent can branch where a path has many dash
/// segments; a slug that spends this many probes without an answer is treated
/// as unprovable, never as dead.
const MAX_PROBES_PER_SLUG: usize = 8192;

pub(crate) struct SpacesReport {
    pub(crate) reaped: Vec<PathBuf>,
    pub(crate) bytes: u64,
    pub(crate) note: String,
}

/// The descent-decode verdict for one slug.
enum Decode {
    /// At least one segmentation names an existing dir. The vec holds every
    /// full decode found, since a dash segment can decode more than one way.
    Live(Vec<PathBuf>),
    /// Every probe answered cleanly and none named an existing dir.
    Gone,
    /// A probe failed with something other than not-found, or the budget ran
    /// out. Unknown is never evidence of absence.
    Unproven,
}

/// `Some(true)` when `path` is an existing dir, `Some(false)` when it is
/// provably absent, `None` when the stat failed for any other reason.
fn dir_probe(path: &Path, probes: &mut usize) -> Option<bool> {
    *probes += 1;
    match std::fs::metadata(path) {
        Ok(meta) => Some(meta.is_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

/// Decode a space slug by filesystem descent. The slug is the canonical path
/// with `/` swapped for `-`; the swap is lossy, so try every split and call
/// the slug live if any split walks to an existing directory.
fn decode_slug(slug: &str) -> Decode {
    let Some(first) = slug.strip_prefix('-') else {
        return Decode::Unproven;
    };
    let mut found: Vec<PathBuf> = Vec::new();
    let mut probes = 0usize;
    let mut stack: Vec<(PathBuf, &str)> = vec![(PathBuf::from("/"), first)];
    while let Some((prefix, rest)) = stack.pop() {
        if probes > MAX_PROBES_PER_SLUG {
            return Decode::Unproven;
        }
        if rest.is_empty() {
            match dir_probe(&prefix, &mut probes) {
                Some(true) => found.push(prefix),
                Some(false) => {}
                None => return Decode::Unproven,
            }
            continue;
        }
        let mut splits: Vec<(&str, &str)> = rest
            .match_indices('-')
            .map(|(i, _)| (&rest[..i], &rest[i + 1..]))
            .collect();
        splits.push((rest, ""));
        for (seg, tail) in splits {
            if seg.is_empty() || seg == "." || seg == ".." {
                continue;
            }
            let child = prefix.join(seg);
            match dir_probe(&child, &mut probes) {
                Some(true) => {
                    if tail.is_empty() {
                        found.push(child);
                    } else {
                        stack.push((child, tail));
                    }
                }
                Some(false) => {}
                None => return Decode::Unproven,
            }
            if probes > MAX_PROBES_PER_SLUG {
                return Decode::Unproven;
            }
        }
    }
    if found.is_empty() {
        Decode::Gone
    } else {
        Decode::Live(found)
    }
}

/// Every decode lands inside `state_root` (component-wise: `Path::starts_with`
/// never matches across a boundary, so `.fnoobar` is safe).
fn all_inside(paths: &[PathBuf], state_root: &Path) -> bool {
    paths.iter().all(|p| p.starts_with(state_root))
}

/// The state root the debris rule compares against: `FNO_STATE_DIR` when
/// pinned, else `$HOME/.fno`. Never the `FNO_SPACES_DIR` pin's parent: a
/// test or sandbox that moves the spaces root must not move the state root
/// with it, or every temp decode would read as debris.
fn state_root_dir() -> PathBuf {
    match std::env::var_os("FNO_STATE_DIR") {
        Some(pinned) if !pinned.is_empty() => PathBuf::from(pinned),
        _ => std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".fno"))
            .unwrap_or_else(|| PathBuf::from("/.fno")),
    }
}

/// A `tempfile`-style scratch dir name inside the spaces root.
fn is_scratch_name(name: &str) -> bool {
    name.starts_with(".tmp")
}

/// Dead for the pass's purposes: the decode proves no live source outside
/// the state root. `Gone` is the proof by descent; every decode landing
/// inside the state root is the debris ruling (the source was never a
/// checkout). `Unproven` keeps the space.
fn deceased_by_decode(slug: &str, state_root: &Path) -> bool {
    match decode_slug(slug) {
        Decode::Gone => true,
        Decode::Live(repos) => all_inside(&repos, state_root),
        Decode::Unproven => false,
    }
}

/// One walk over a candidate tree: the age of its newest entry and its total
/// bytes, or `None` when any stat failed. An unreadable probe is never
/// evidence of quiet, and the bytes of an unreadable tree are never promised.
fn probe_candidate(path: &Path, now: SystemTime) -> Option<(Duration, u64)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let mut newest = meta.modified().ok()?;
    let mut bytes = if meta.is_file() { meta.len() } else { 0 };
    let mut budget = 65_536usize;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).ok()?.flatten() {
            budget -= 1;
            if budget == 0 {
                return None;
            }
            let m = std::fs::symlink_metadata(entry.path()).ok()?;
            let modified = m.modified().ok()?;
            if modified > newest {
                newest = modified;
            }
            if m.is_file() {
                bytes += m.len();
            }
            if m.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    now.duration_since(newest).ok().map(|age| (age, bytes))
}

/// The worktree basenames registered by EVERY repo in `repos` that answers
/// `git worktree list --porcelain`, unioned. A slug with a dash segment can
/// decode to more than one live dir, and a slice is only spared when NO
/// answered repo registers its name, so trusting one repo's registry could
/// judge another's live slice dead. `None` when one of them gives no answer, or
/// none is a repository: git is the one authority on where a worktree lives,
/// and an unreadable authority keeps every slice.
fn registered_worktree_names(repos: &[PathBuf]) -> Option<Vec<String>> {
    let mut names: Vec<String> = Vec::new();
    let mut answered = false;
    for repo in repos {
        let out = fno_proto::git::git_at(repo)
            .args(["worktree", "list", "--porcelain"])
            .output_bounded(LOCAL_SECS);
        let Some(out) = out.ok().filter(|out| out.status.success()) else {
            if fno_proto::git::has_repository(repo) {
                return None;
            }
            continue;
        };
        answered = true;
        names.extend(
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|line| line.strip_prefix("worktree "))
                .filter_map(|p| {
                    Path::new(p)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                }),
        );
    }
    if answered {
        Some(names)
    } else {
        None
    }
}

/// Walk the spaces root and judge every dir. Dry run lists the dead ones;
/// `apply` removes them. A live source, an unprovable decode, a read error,
/// an entry inside the grace window, or a name that is not a path slug is
/// kept.
pub(crate) fn sweep(apply: bool, now: SystemTime) -> SpacesReport {
    let mut rep = SpacesReport {
        reaped: Vec::new(),
        bytes: 0,
        note: String::new(),
    };
    let root = crate::paths::spaces_root();
    let state_root = state_root_dir();
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(e) => {
            rep.note = format!("spaces root unreadable: {e}");
            return rep;
        }
    };
    let (mut kept_live, mut kept_grace, mut kept_unproven, mut kept_shape) =
        (0usize, 0usize, 0usize, 0usize);
    let mut live_spaces: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    let mut candidates: Vec<(PathBuf, u64)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            kept_shape += 1;
            continue;
        };
        // A `.tmp*` dir is scratch a run made inside the root (a test that
        // resolved the real root, a half-written move). It has no source to
        // decode, so the quiet window alone decides. A symlink is not a dir
        // here, so it is never walked.
        if is_scratch_name(&name) {
            if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                kept_shape += 1;
                continue;
            }
            match probe_candidate(&path, now) {
                Some((age, bytes)) if age.as_secs() >= SPACE_GRACE_SECS => {
                    candidates.push((path, bytes));
                }
                Some(_) => kept_grace += 1,
                None => kept_unproven += 1,
            }
            continue;
        }
        // Other names (`project-<hex>`) are not minted by `space_slug`, so
        // nothing here knows their source.
        if !name.starts_with('-') {
            kept_shape += 1;
            continue;
        }
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(_) => {
                kept_unproven += 1;
                continue;
            }
        };
        if !meta.is_dir() {
            kept_shape += 1;
            continue;
        }
        match decode_slug(&name) {
            Decode::Unproven => kept_unproven += 1,
            // Live for git's purposes: at least one decode names a real
            // checkout outside the state root.
            Decode::Live(repos) if !all_inside(&repos, &state_root) => {
                kept_live += 1;
                live_spaces.push((path, repos));
            }
            // Gone by descent, or debris: a slug whose every decode lands
            // inside the state root was minted by a session whose cwd was
            // the state root itself (the 13 debris spaces of 2026-10-13).
            // Its source can never be a checkout, so git's registry has
            // nothing to say for it; the quiet window alone decides.
            _ => match probe_candidate(&path, now) {
                Some((age, bytes)) if age.as_secs() >= SPACE_GRACE_SECS => {
                    candidates.push((path, bytes));
                }
                Some(_) => kept_grace += 1,
                None => kept_unproven += 1,
            },
        }
    }
    // Worktree slices of live spaces: the slice's source is the worktree dir,
    // registered by git wherever it lives. A slice whose name no registration
    // carries and whose files are quiet past the grace is the leftover of a
    // reaped tree.
    for (space, repos) in &live_spaces {
        let Ok(slices) = std::fs::read_dir(space.join("worktrees")) else {
            continue;
        };
        let Some(registered) = registered_worktree_names(repos) else {
            continue;
        };
        for slice in slices.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(slice.path()) else {
                continue;
            };
            if !meta.is_dir() {
                continue;
            }
            let sname = slice.file_name().to_string_lossy().into_owned();
            if registered.contains(&sname) {
                continue;
            }
            match probe_candidate(&slice.path(), now) {
                Some((age, bytes)) if age.as_secs() >= SPACE_GRACE_SECS => {
                    candidates.push((slice.path(), bytes));
                }
                Some(_) => kept_grace += 1,
                None => kept_unproven += 1,
            }
        }
    }
    for (_, bytes) in &candidates {
        rep.bytes += bytes;
    }
    if apply {
        for (candidate, _) in &candidates {
            // Freshness re-check for whole spaces: the source may have come
            // back between the listing and the delete. Slices skip this; git
            // answered for them moments ago in this same pass.
            if candidate.parent() == Some(root.as_path()) {
                let Some(name) = candidate.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !is_scratch_name(name) && !deceased_by_decode(name, &state_root) {
                    continue;
                }
            }
            let _ = std::fs::remove_dir_all(candidate);
        }
    }
    rep.reaped = candidates.into_iter().map(|(path, _)| path).collect();
    rep.note = format!(
        "kept: {kept_live} live, {kept_grace} in grace, {kept_unproven} unprovable, {kept_shape} not slugs"
    );
    rep
}

#[cfg(test)]
#[path = "stale_spaces_tests.rs"]
mod tests;
