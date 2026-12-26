//! PR attribution for the update command. The url grammar is ported from
//! `cli/src/fno/graph/_reconcile.py` verbatim: the host is anchored, never
//! searched for, and the two-segment path depth is the contract a looser
//! parser would break.

use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

fn pr_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)^(?:[A-Za-z][A-Za-z0-9+.-]*://)?(?:[^/@]*@)?github\.com(?::\d+)?/([^/\s]+)/([^/\s]+?)(?:\.git)?/(?:pull|issues)/(\d+)(?:[/?#]|$)"#,
        )
        .expect("PR url regex")
    })
}
/// `owner/repo` from a GitHub PR url, or None.
pub fn repo_slug_from_url(url: Option<&str>) -> Option<String> {
    let url = url?;
    let m = pr_url_re().captures(url.trim())?;
    Some(format!("{}/{}", &m[1], &m[2]))
}

/// The PR number a GitHub PR url names, or None.
pub fn pr_number_from_url(url: Option<&str>) -> Option<i64> {
    let url = url?;
    let m = pr_url_re().captures(url.trim())?;
    m.get(3)?.as_str().parse().ok()
}

/// The one place a PR url is built, so `repo_slug_from_url` round-trips it.
pub fn pr_url_from_slug(slug: &str, pr: i64) -> String {
    format!("https://github.com/{slug}/pull/{pr}")
}

/// `owner/repo` from a git remote URL (`_slug_from_remote`), or None for a
/// non-GitHub remote. Strips scheme and credentials, anchors on the host,
/// and requires a path exactly two segments deep: an unanchored read turns
/// `ssh://git@github.com:22/o/r.git` into the repo `22/o/r`.
pub fn slug_from_remote(raw: &str) -> Option<String> {
    static SCHEME: OnceLock<Regex> = OnceLock::new();
    static USER: OnceLock<Regex> = OnceLock::new();
    static HOST: OnceLock<Regex> = OnceLock::new();
    let scheme = SCHEME.get_or_init(|| Regex::new(r"^[A-Za-z][A-Za-z0-9+.-]*://").expect("scheme"));
    let user = USER.get_or_init(|| Regex::new(r"^[^/@]*@").expect("user"));
    let host =
        HOST.get_or_init(|| Regex::new(r"(?i)^github\.com(?::\d+)?[:/](.+)$").expect("host"));
    let mut s = scheme.replace_all(raw.trim(), "").to_string();
    s = user.replace_all(&s, "").to_string();
    let m = host.captures(&s)?;
    let mut path = m[1].to_string();
    while path.ends_with('/') {
        path.pop();
    }
    if path.ends_with(".git") {
        path.truncate(path.len() - 4);
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() != 2 || parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    Some(format!("{}/{}", parts[0], parts[1]))
}

/// One subprocess for the repo-slug read, bounded like the Python caller
/// (`GH_QUERY_TIMEOUT_S`): a hung gh must not hang the command.
fn run_slug_cmd(argv: &[&str], cwd: Option<&str>) -> (i32, String) {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let bound = Duration::from_secs(30);
    if let ["gh", args @ ..] = argv {
        let dir = Path::new(cwd.unwrap_or("."));
        if let Some((true, out, _)) = crate::gate::gh_curl::get(dir, args, bound) {
            return (0, out);
        }
    }

    // The fleet budget admits before the spawn: a refused gh slug read
    // returns rc 75 with no slug, the unread shape the caller already has.
    if let Some(_line) = crate::gh_budget::admit_spawn(std::ffi::OsStr::new(argv[0]), &argv[1..]) {
        return (75, String::new());
    }

    let mut cmd = fno_proto::git::argv_in(argv, cwd.unwrap_or("."));
    cmd.stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(_) => return (127, String::new()),
    };
    let deadline = Instant::now() + bound;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut out = String::new();
                if let Some(mut pipe) = child.stdout.take() {
                    let _ = pipe.read_to_string(&mut out);
                }
                return (status.code().unwrap_or(127), out);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return (127, String::new());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return (127, String::new()),
        }
    }
}

/// `gh repo view` answers from gh's own default-repo and remote preferences,
/// so it may name a repo other than this checkout's origin. It is consulted
/// only when git read cleanly: origin parsed to no GitHub slug (0), or no
/// origin exists (2, "No such remote"). Any other code (128 dubious
/// ownership, a spawn failure) means origin is unread, not absent.
fn origin_read_allows_gh_fallback(rc: i32) -> bool {
    rc == 0 || rc == 2
}

/// Best-effort `owner/repo` for the checkout at `cwd`: git origin first (no
/// network, no auth), then `gh repo view` for the checkout whose remote is
/// not named `origin`. None on every failure - the caller degrades to
/// unscoped resolution, never a wrong stamp.
pub fn resolve_current_repo_slug(cwd: Option<&str>) -> Option<String> {
    let dir = cwd.map_or_else(std::env::current_dir, |cwd| Ok(cwd.into()));
    let configured = dir
        .ok()
        .and_then(|dir| crate::paths::configured_origin_url(&dir));
    if let Some(slug) = configured.and_then(|url| slug_from_remote(&url)) {
        return Some(slug);
    }
    let (rc, out) = run_slug_cmd(&["git", "remote", "get-url", "origin"], cwd);
    if rc == 0 {
        if let Some(slug) = slug_from_remote(out.trim()) {
            return Some(slug);
        }
    }
    if !origin_read_allows_gh_fallback(rc) {
        return None;
    }
    let (rc, out) = run_slug_cmd(
        &[
            "gh",
            "repo",
            "view",
            "--json",
            "nameWithOwner",
            "-q",
            ".nameWithOwner",
        ],
        cwd,
    );
    if rc == 0 {
        let trimmed = out.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn expanduser(path: &str) -> String {
    if let Some(rest) = path
        .strip_prefix("~/")
        .or_else(|| if path == "~" { Some("") } else { None })
    {
        if let Ok(home) = std::env::var("HOME") {
            return format!("{home}/{rest}");
        }
    }
    path.to_string()
}

/// The canonical PR url for the checkout at `cwd`, or None. A recorded cwd
/// that is gone refuses rather than resolving against a different checkout.
pub fn pr_url_for_repo(pr: i64, cwd: Option<&str>) -> Option<String> {
    let slug = match cwd {
        Some(cwd) => {
            let expanded = expanduser(cwd);
            if !std::path::Path::new(&expanded).is_dir() {
                eprintln!(
                    "note: recorded cwd {expanded} is gone - refusing to resolve PR \
                     #{pr} against a different checkout"
                );
                return None;
            }
            resolve_current_repo_slug(Some(&expanded))
        }
        None => resolve_current_repo_slug(None),
    };
    slug.map(|slug| pr_url_from_slug(&slug, pr))
}

/// Whether PR `pr` exists in `slug`: `Some(false)` only on an HTTP 404 from
/// `gh api -i`; an unauthenticated, rate-limited or unreachable read is `None`,
/// so a flaky network never refuses a stamp.
pub fn pr_exists_in_repo(slug: &str, pr: i64, cwd: Option<&str>) -> Option<bool> {
    let path = format!("repos/{slug}/pulls/{pr}");
    let (rc, out) = run_slug_cmd(&["gh", "api", "-i", &path], cwd);
    pr_probe_verdict(rc, &out)
}

fn pr_probe_verdict(rc: i32, out: &str) -> Option<bool> {
    if rc == 0 {
        return Some(true);
    }
    let status = out.lines().next().unwrap_or_default();
    if status.starts_with("HTTP/") && status.split_whitespace().nth(1) == Some("404") {
        return Some(false);
    }
    None
}

#[cfg(test)]
mod pr_probe_tests {
    use super::pr_probe_verdict;

    #[test]
    fn only_a_404_status_line_reads_as_missing() {
        assert_eq!(pr_probe_verdict(0, "HTTP/2.0 200 OK\n"), Some(true));
        assert_eq!(
            pr_probe_verdict(1, "HTTP/2.0 404 Not Found\n\n{}"),
            Some(false)
        );
        assert_eq!(pr_probe_verdict(1, "HTTP/2.0 403 Forbidden\n"), None);
        assert_eq!(pr_probe_verdict(75, ""), None);
    }
}

/// True for a bare `owner/repo` slug, the shape `--repo` accepts.
pub fn is_repo_slug(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() {
        return false;
    }
    let Some((owner, repo)) = value.split_once('/') else {
        return false;
    };
    !owner.is_empty()
        && !repo.is_empty()
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

// ---------------------------------------------------------------------------
// Repo rename aliases
//
// A repo transfer keeps every url recorded under the old name. The rename
// aliases (config `[repo_aliases]` first, then the gh-facts `rename` rows)
// let a comparison treat the two names as one repo instead of refusing an
// old url as a cross-repo claim. The gh-facts row store already owns
// permanent repo facts; a rename is one.
// ---------------------------------------------------------------------------

/// `full_name` out of a `gh api repos/{slug}` body, or None.
fn rename_probe_full_name(body: &str) -> Option<String> {
    let row: serde_json::Value = serde_json::from_str(body.trim()).ok()?;
    let name = row.get("full_name")?.as_str()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Ask GitHub what `old` is called now (a transfer answers the new
/// `full_name`) and cache the answer, including a no-rename answer, so a
/// foreign repo never re-probes. Budget-admitted and bounded like every gh
/// spawn here.
pub fn probe_rename_alias(old: &str, cwd: Option<&Path>) -> Option<String> {
    let old = old.trim().to_lowercase();
    if !is_repo_slug(&old) {
        return None;
    }
    let base = cwd.unwrap_or_else(|| Path::new("."));
    // The row store answers first: a name asked once (rename or not) never
    // spawns gh again.
    let cached = match crate::gh_cache::rows_root(base) {
        Some(root) => crate::gh_cache::read_row(
            &root,
            "rename",
            &old,
            None,
            None,
            crate::gh_cache::now_secs(),
        )
        .get("row")
        .and_then(|row| row.get("full_name"))
        .and_then(Value::as_str)
        .map(str::to_string),
        None => None,
    };
    if let Some(name) = cached {
        let canonical = name.trim().to_lowercase();
        return (canonical != old).then_some(canonical);
    }
    let (rc, out) = run_slug_cmd(&["gh", "api", &format!("repos/{old}")], base.to_str());
    if rc != 0 {
        return None;
    }
    let name = rename_probe_full_name(&out)?;
    if let Some(root) = crate::gh_cache::rows_root(base) {
        crate::gh_cache::write_row(&root, "rename", &old, None, &json!({"full_name": name}));
    }
    let canonical = name.to_lowercase();
    (canonical != old).then_some(canonical)
}

/// The rename aliases visible without a network read: config
/// `[repo_aliases]` plus every cached gh-facts `rename` row.
pub fn repo_alias_map(cwd: Option<&Path>) -> BTreeMap<String, String> {
    let base = cwd.unwrap_or_else(|| Path::new("."));
    let mut map = crate::agents_config::repo_aliases(base);
    let Some(root) = crate::gh_cache::rows_root(base) else {
        return map;
    };
    // The pre-move folder reads first, so a row in the home wins a clash.
    let rows = crate::state_layout_home::cache_read_dirs(&root.join("rename"))
        .into_iter()
        .rev()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten();
    for row in rows.flatten() {
        let Some(stem) = row
            .path()
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_owned)
        else {
            continue;
        };
        // row_path built the filename with `/` -> `--`; GitHub names carry
        // no double hyphen, so the reverse is unambiguous.
        let slug = stem.replace("--", "/");
        let Ok(text) = std::fs::read_to_string(row.path()) else {
            continue;
        };
        let Some(name) = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|row| {
                row.get("full_name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
        else {
            continue;
        };
        let (old, new) = (slug.to_lowercase(), name.trim().to_lowercase());
        if !old.is_empty() && !new.is_empty() && old != new {
            map.entry(old).or_insert(new);
        }
    }
    map
}

/// `slug` under the rename aliases: the mapped name, else the lowercased slug.
pub fn canonical_repo_slug(slug: &str, aliases: &BTreeMap<String, String>) -> String {
    let lower = slug.trim().to_lowercase();
    aliases.get(&lower).cloned().unwrap_or(lower)
}

/// `url` with its repo moved to the aliased slug when the rename map names
/// one; any other url, and a url that is no GitHub PR, comes back verbatim.
pub fn canonical_pr_url(url: &str, aliases: &BTreeMap<String, String>) -> String {
    let (Some(slug), Some(number)) = (repo_slug_from_url(Some(url)), pr_number_from_url(Some(url)))
    else {
        return url.to_string();
    };
    match aliases.get(&slug.to_lowercase()) {
        Some(new) => pr_url_from_slug(new, number),
        None => url.to_string(),
    }
}

/// [`canonical_repo_slug`] with the alias map read from `cwd`'s config and
/// cache rows: the one-line form a reader resolving one stored slug wants.
/// A caller resolving many slugs reads [`repo_alias_map`] once instead.
pub fn canonical_repo(cwd: &Path, slug: &str) -> String {
    canonical_repo_slug(slug, &repo_alias_map(Some(cwd)))
}

/// Do two `owner/repo` slugs name the same repo once rename aliases apply?
pub fn same_repo_slug(a: &str, b: &str, aliases: &BTreeMap<String, String>) -> bool {
    canonical_repo_slug(a, aliases) == canonical_repo_slug(b, aliases)
}

/// Seed the alias map for a gate decision: every ref slug that differs from
/// `here` and has no alias yet gets one bounded rename probe (cached after
/// the first ask), so the first merge attempt after a transfer pays a
/// handful of reads and every later one pays none.
pub fn aliases_with_probe(
    cwd: Option<&Path>,
    here: Option<&str>,
    ref_slugs: impl Iterator<Item = String>,
) -> BTreeMap<String, String> {
    aliases_with_probe_inner(
        cwd,
        here,
        ref_slugs,
        repo_alias_map(cwd),
        probe_rename_alias,
    )
}

/// The injectable half of [`aliases_with_probe`], so a test pins the probe
/// instead of the network. `probe_cwd` reaches the probe so a cache write
/// lands in the caller's row store, never the process-cwd store.
fn aliases_with_probe_inner(
    probe_cwd: Option<&Path>,
    here: Option<&str>,
    ref_slugs: impl Iterator<Item = String>,
    base: BTreeMap<String, String>,
    probe: impl Fn(&str, Option<&Path>) -> Option<String>,
) -> BTreeMap<String, String> {
    let mut map = base;
    let Some(here) = here else {
        return map;
    };
    let mut attempted: std::collections::HashSet<String> =
        std::collections::HashSet::from([here.to_lowercase()]);
    for slug in ref_slugs {
        let slug = slug.trim();
        if slug.is_empty() || same_repo_slug(slug, here, &map) {
            continue;
        }
        if !attempted.insert(slug.to_lowercase()) {
            continue;
        }
        if let Some(canonical) = probe(slug, probe_cwd) {
            map.entry(slug.to_lowercase()).or_insert(canonical);
        }
    }
    map
}

/// The ship lifecycle row stamped when a node is FIRST PR-linked. The row
/// records whoever ran the link, no terminal closes it, and a re-stamp of
/// the same (phase, harness, session) collapses - a link event, never
/// occupancy. Best-effort: an unresolvable identity or a graph failure
/// skips with a named stderr reason.
pub fn stamp_ship_on_link(graph: &Path, node_id: &str) {
    let get = |name: &str| std::env::var(name).ok();
    let ident = crate::spawn_context::resolve_self_identity(
        &get,
        None,
        None,
        &crate::paths::AgentsHome::from_env(),
    );
    let harness = ident.harness.unwrap_or_default();
    let session_id = ident.session_id.unwrap_or_default();
    let harness = harness.trim();
    let session_id = session_id.trim();
    if harness.is_empty() || session_id.is_empty() {
        let missing = if harness.is_empty() {
            "harness"
        } else {
            "session_id"
        };
        eprintln!(
            "update: no ambient identity to stamp ship provenance for {node_id} \
             (missing {missing}); run the link inside a session. Skipped."
        );
        return;
    }
    let started = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let run = || -> Result<(), String> {
        let row = crate::graph_keeper::session_row(
            "ship",
            harness,
            session_id,
            None,
            Some(&started),
            None,
            None,
            None,
            None,
        )
        .map_err(|e| e.to_string())?;
        // Version anchors before the row read, the conservative order: a
        // concurrent commit between the two makes this attempt's version
        // stale and the store refuses, instead of the stamp publishing a
        // stale snapshot over the newer write.
        let base_version = crate::graph_store::base_version(graph).map_err(|e| e.to_string())?;
        let mut entries = crate::graph_store::read_rows(graph).map_err(|e| e.to_string())?;
        let (found, _added) = crate::graph_keeper::session_append(&mut entries, node_id, row)
            .map_err(|e| e.to_string())?;
        if !found {
            return Ok(());
        }
        let input = crate::graph_store::MutateInput {
            entries,
            canonical_path: None,
            base_version,
            plan_rungs: None,
        };
        crate::graph_store::locked_mutate(graph, input, crate::graph_store::DEFAULT_LOCK_TIMEOUT)
            .map_err(|e| e.to_string())?;
        Ok(())
    };
    if let Err(e) = run() {
        eprintln!("update: ship provenance stamp skipped for {node_id}: {e}");
    }
}

#[cfg(test)]
#[path = "pr_link_tests.rs"]
mod tests;
