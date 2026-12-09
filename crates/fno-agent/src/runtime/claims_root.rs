//! Which claims root does one claim key live under: the global root for a
//! global-id prefix, else the repo's space. Split out of `claims.rs`: that file is over
//! the 5,000-line budget and shrink-only, and the root-resolution question
//! outgrew living beside the acquire/reap machinery. `claims.rs` re-exports
//! the public names, so callers keep their paths.

use std::path::{Path, PathBuf};

/// The claims directory spelled under a root or the global root. The space
/// branch is the ONE exception: it joins `claims` directly.
pub(crate) const CLAIMS_DIRNAME: &str = ".fno/claims";

/// The global claims ROOT: `$FNO_CLAIMS_ROOT`, else `$HOME`. A set-but-EMPTY
/// env value is UNSET (falls to `$HOME`) — Python's `os.environ.get` returns
/// the empty string, which is falsy there; resolving it here as a real path
/// would silently fork the claims dir (the drive.rs empty-is-unset lesson).
pub fn global_claims_root() -> Option<PathBuf> {
    let claims_root = std::env::var_os("FNO_CLAIMS_ROOT").filter(|v| !v.is_empty());
    crate::paths::refuse_undeclared_home_fallback(
        claims_root.is_some() || crate::paths::test_root_declared(),
        "FNO_CLAIMS_ROOT",
    );
    global_claims_root_from(claims_root, std::env::var_os("HOME"))
}

/// Testable core of [`global_claims_root`]: env values are explicit so the
/// empty-is-unset contract is exercised without mutating process-global env.
pub fn global_claims_root_from(
    claims_root: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let non_empty = |v: std::ffi::OsString| (!v.is_empty()).then_some(v);
    claims_root
        .and_then(non_empty)
        .or_else(|| home.and_then(non_empty))
        .map(PathBuf::from)
}

/// The global claims DIRECTORY (the resolver callers should hold, not a
/// hand-built `<root>/.fno/claims`).
pub fn global_claims_dir() -> Option<PathBuf> {
    global_claims_root().map(|root| root.join(CLAIMS_DIRNAME))
}

/// The claims ROOT for `key`: the global root for every key. Claims live in
/// one store, so a read from any space sees every holder. A key that names a
/// repo-local resource carries the repo in the key itself ([`scoped_key`]), not
/// in the store it lives in. `None` only when neither `$FNO_CLAIMS_ROOT` nor
/// `$HOME` resolves, and `claims_dir` then falls back to the repo's space.
pub fn claims_root_for(_key: &str) -> Option<PathBuf> {
    global_claims_root()
}

/// `<prefix><space slug>:<rest>`: a claim key for a resource that is local to
/// one repo (`merge-slot:main` exists in every repo), spelled with `cwd`'s
/// space so two repos never share it. Every worktree of one repo mints the
/// same key.
pub(crate) fn scoped_key_in(prefix: &str, rest: &str, cwd: &Path) -> String {
    format!(
        "{prefix}{}:{rest}",
        crate::paths::space_slug(&crate::paths::space_root_for(cwd))
    )
}

/// [`scoped_key_in`] for the process cwd, the same directory `claims_dir`
/// resolved a repo-local key from before claims shared one store.
pub(crate) fn scoped_key(prefix: &str, rest: &str) -> String {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    scoped_key_in(prefix, rest, &cwd)
}

pub(crate) fn claims_dir(key: &str, root: Option<&Path>) -> Result<PathBuf, String> {
    let claims_root_env = std::env::var_os("FNO_CLAIMS_ROOT");
    claims_dir_in(
        key,
        root,
        || {
            std::env::current_dir()
                .map_err(|e| format!("no claims root for key {key:?}: cwd unreadable: {e}"))
        },
        claims_root_env,
        None,
    )
}

/// Testable core of [`claims_dir`]: cwd, the override env, and the spaces
/// root are explicit. An explicit root wins. Every other key resolves to the
/// one global store ([`claims_root_for`]); only a machine with neither
/// `$FNO_CLAIMS_ROOT` nor `$HOME` falls through to the override, then to the
/// repo's space. The resume-attach single-writer lock rides this: the live
/// and parked Rust resume arms must mint the same lockfile or the guard
/// guards nothing.
///
/// `cwd` is a PROVIDER, not a path, and only the space branch calls it: a
/// process sitting in a deleted directory must not lose a claim to an
/// unreadable cwd it never needed.
pub(crate) fn claims_dir_in(
    key: &str,
    root: Option<&Path>,
    cwd: impl FnOnce() -> Result<PathBuf, String>,
    claims_root_env: Option<std::ffi::OsString>,
    spaces_root: Option<&Path>,
) -> Result<PathBuf, String> {
    if let Some(r) = root {
        return Ok(r.join(CLAIMS_DIRNAME));
    }
    if let Some(global) = claims_root_for(key) {
        return Ok(global.join(CLAIMS_DIRNAME));
    }
    let non_empty = |v: std::ffi::OsString| (!v.is_empty()).then_some(v);
    if let Some(override_root) = claims_root_env.and_then(non_empty) {
        return Ok(PathBuf::from(override_root).join(CLAIMS_DIRNAME));
    }
    let cwd = &cwd()?;
    // The space branch does NOT use CLAIMS_DIRNAME: repo-space claims land
    // at `<space>/claims` directly, no nested .fno segment.
    let base = match spaces_root {
        Some(spaces) => spaces.join(crate::paths::space_slug(&crate::paths::space_root_for(cwd))),
        None => crate::paths::space_dir(cwd),
    };
    Ok(base.join("claims"))
}

#[cfg(test)]
#[path = "claims_root_tests.rs"]
mod tests;

/// Host-local diagnostics and admission tickets beside the retired claims
/// path. The global store's aux folder folds under `state/` beside it; a
/// space-scoped claims dir keeps its sibling spelling, so no `state/` dir
/// appears inside a space.
pub(crate) fn auxiliary_dir(claims_dir: &Path) -> PathBuf {
    match claims_dir.parent() {
        Some(parent) if parent.file_name().is_some_and(|n| n == ".fno") => {
            crate::state_layout::place(parent, "claim-aux")
        }
        // A space-scoped claims dir keeps its sibling spelling by design: no
        // state/ dir appears inside a space.
        _ => {
            let mut aux = claims_dir.to_path_buf();
            aux.set_file_name("claim-aux");
            aux
        }
    }
}
