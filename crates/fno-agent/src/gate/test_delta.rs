//! Branch-local test-count changes for the PR description.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use std::path::{Path, PathBuf};

#[derive(Default, Debug, PartialEq, Eq)]
struct LanguageDelta {
    added: u64,
    removed: u64,
}

#[derive(Default, Debug, PartialEq, Eq)]
struct TestDelta {
    python: LanguageDelta,
    rust: LanguageDelta,
    shell: LanguageDelta,
}

impl TestDelta {
    fn from_diff(diff: &str) -> Self {
        let mut result = Self::default();
        // The file header of the hunk in flight, so a matcher only sees its
        // own language: a `# T1` comment in a Python file is prose, a
        // `test_`-prefixed function in Rust is not a shell declaration. A
        // deleted file's header is `+++ /dev/null`, so its `--- a/` side
        // names the language, or its removed tests count under the
        // previous file's extension.
        let mut ext = "";
        for line in diff.lines() {
            if let Some(path) = line
                .strip_prefix("--- a/")
                .or_else(|| line.strip_prefix("+++ b/"))
            {
                ext = path.rsplit('.').next().unwrap_or("");
                continue;
            }
            let (added, source) = match line.as_bytes().first() {
                Some(b'+') if !line.starts_with("+++") => (true, &line[1..]),
                Some(b'-') if !line.starts_with("---") => (false, &line[1..]),
                _ => continue,
            };
            let code = source.trim_start();
            let delta = declaration_bucket(ext, code).map(|bucket| match bucket {
                Bucket::Python => &mut result.python,
                Bucket::Rust => &mut result.rust,
                Bucket::Shell => &mut result.shell,
            });
            if let Some(delta) = delta {
                if added {
                    delta.added += 1;
                } else {
                    delta.removed += 1;
                }
            }
        }
        result
    }

    fn markdown(&self) -> String {
        let added = self.python.added + self.rust.added + self.shell.added;
        let removed = self.python.removed + self.rust.removed + self.shell.removed;
        format!(
            "| Language | Added | Removed | Net |\n|---|---:|---:|---:|\n| Python | {} | {} | {} |\n| Rust | {} | {} | {} |\n| Shell | {} | {} | {} |\n| **Total** | **{}** | **{}** | **{:+}** |",
            self.python.added,
            self.python.removed,
            net(&self.python),
            self.rust.added,
            self.rust.removed,
            net(&self.rust),
            self.shell.added,
            self.shell.removed,
            net(&self.shell),
            added,
            removed,
            added as i64 - removed as i64,
        )
    }
}

fn net(delta: &LanguageDelta) -> i64 {
    delta.added as i64 - delta.removed as i64
}

/// The second shell declaration dialect: a `# T<digits>` case header. The
/// repo's shell suites declare cases as numbered headers instead of (or
/// beside) `test_...() {` functions, so a suite ported off shell was
/// invisible to this counter and every shell-to-Rust port read as net
/// growth. Matches `# T1: ...`, `# T13 (x-f209): ...` and a bare `# T1`.
/// Which census language a declaration belongs to. The diff file's
/// extension scopes the matcher: a `# T1` comment in a Python file is
/// prose, a `test_`-prefixed function in Rust is not a shell case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bucket {
    Python,
    Rust,
    Shell,
}

fn declaration_bucket(ext: &str, code: &str) -> Option<Bucket> {
    if ext == "py" && (code.starts_with("def test_") || code.starts_with("async def test_")) {
        Some(Bucket::Python)
    } else if ext == "rs" && (code.trim() == "#[test]" || code.starts_with("#[tokio::test")) {
        Some(Bucket::Rust)
    } else if ext == "sh"
        && (code.starts_with("@test ")
            || code.starts_with("test_") && code.contains("() {")
            || is_shell_case_declaration(code))
    {
        Some(Bucket::Shell)
    } else {
        None
    }
}

fn is_shell_case_declaration(code: &str) -> bool {
    let b = code.as_bytes();
    b.len() > 3 && b.starts_with(b"# T") && b[3].is_ascii_digit()
}

/// Net test declarations across all three census languages. Shell counts on
/// both sides since the case-header matcher: a shell suite ported to Rust
/// nets to its true delta instead of reading as growth (a port is not
/// growth), so a port's deletions pay for its additions like any other
/// language's.
fn over_cap(delta: &TestDelta, cap: i64) -> Option<i64> {
    let net = net(&delta.python) + net(&delta.rust) + net(&delta.shell);
    (net > cap).then_some(net)
}

/// One row of the scope table (`docs/test-audit/scopes.tsv`). A file belongs
/// to the first row whose `path` matches and whose `exclude` does not. A
/// scope with a cap refuses a branch whose net declarations in it exceed the
/// cap, so many small adds cannot regrow a scope the summed cap lets through.
struct Scope {
    key: String,
    path: regex::Regex,
    exclude: Option<regex::Regex>,
    cap: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ScopeTableError {
    line: usize,
    reason: String,
}

impl std::fmt::Display for ScopeTableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.reason)
    }
}

/// Rows are `key<TAB>path_regex<TAB>exclude_regex<TAB>max_net`, with `-`
/// for no exclude or no cap. Blank lines, `#` comments and the `key` header
/// are skipped. A bad row refuses the table: a cap that cannot be read is
/// never read as no cap.
fn parse_scopes(text: &str) -> Result<Vec<Scope>, ScopeTableError> {
    let mut scopes = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = index + 1;
        let err = |reason: String| ScopeTableError { line, reason };
        if raw.trim().is_empty() || raw.starts_with('#') || raw.starts_with("key\t") {
            continue;
        }
        let cells: Vec<&str> = raw.split('\t').collect();
        let [key, path, exclude, cap] = cells[..] else {
            return Err(err(format!(
                "want 4 tab-separated cells, got {}",
                cells.len()
            )));
        };
        let cap_value = if cap == "-" {
            None
        } else {
            Some(
                cap.parse()
                    .map_err(|_| err(format!("max_net {cap:?} is not an integer or -")))?,
            )
        };
        // A repeated key shares one net, so its rows must agree on the cap.
        if let Some(prior) = scopes.iter().find(|s: &&Scope| s.key == key) {
            if prior.cap != cap_value {
                return Err(err(format!("scope {key} repeats with a different max_net")));
            }
        }
        let regex = |pattern: &str| {
            regex::Regex::new(pattern).map_err(|e| err(format!("bad regex {pattern:?}: {e}")))
        };
        scopes.push(Scope {
            key: key.to_string(),
            path: regex(path)?,
            exclude: if exclude == "-" {
                None
            } else {
                Some(regex(exclude)?)
            },
            cap: cap_value,
        });
    }
    if scopes.is_empty() {
        return Err(ScopeTableError {
            line: 0,
            reason: "no scope rows".into(),
        });
    }
    Ok(scopes)
}

/// One scope key's net over the diff, with the files whose added
/// declarations landed in it. A refusal names them: a path rule matches
/// substrings (`pr_`, `eval`) a worker cannot see from the key alone, and
/// the file list is what the worker edits to pay the cap.
struct ScopeNet {
    key: String,
    net: i64,
    cap: Option<i64>,
    add_files: Vec<String>,
}

/// Net declarations per scope key, in table order, over a unified=0 diff.
/// Repeated keys share one net; adds attribute to the `+++ b/` path.
fn scope_nets(diff: &str, scopes: &[Scope]) -> Vec<ScopeNet> {
    let mut nets: Vec<ScopeNet> = Vec::new();
    for scope in scopes {
        if !nets.iter().any(|n| n.key == scope.key) {
            nets.push(ScopeNet {
                key: scope.key.clone(),
                net: 0,
                cap: scope.cap,
                add_files: Vec::new(),
            });
        }
    }
    let mut owner: Option<usize> = None;
    let mut ext = "";
    let mut file = "";
    for line in diff.lines() {
        if let Some(path) = line.strip_prefix("+++ b/") {
            if path != "/dev/null" {
                file = path;
            }
        }
        if let Some(path) = line
            .strip_prefix("--- a/")
            .or_else(|| line.strip_prefix("+++ b/"))
        {
            ext = path.rsplit('.').next().unwrap_or("");
            owner = scopes
                .iter()
                .find(|s| {
                    s.path.is_match(path) && !s.exclude.as_ref().is_some_and(|x| x.is_match(path))
                })
                .and_then(|s| nets.iter().position(|n| n.key == s.key));
            continue;
        }
        let (step, source) = match line.as_bytes().first() {
            Some(b'+') if !line.starts_with("+++") => (1, &line[1..]),
            Some(b'-') if !line.starts_with("---") => (-1, &line[1..]),
            _ => continue,
        };
        if let Some(entry) = owner.and_then(|i| nets.get_mut(i)) {
            if declaration_bucket(ext, source.trim_start()).is_some() {
                entry.net += step;
                if step == 1 && entry.add_files.last().map(String::as_str) != Some(file) {
                    entry.add_files.push(file.to_string());
                }
            }
        }
    }
    for entry in &mut nets {
        entry.add_files.sort();
        entry.add_files.dedup();
    }
    nets
}

fn scope_markdown(nets: &[ScopeNet]) -> String {
    let mut out = String::from("| Scope | Net | Cap |\n|---|---:|---:|");
    for net in nets {
        let cap = net.cap.map_or("-".to_string(), |c| c.to_string());
        out.push_str(&format!("\n| {} | {:+} | {} |", net.key, net.net, cap));
    }
    out
}

/// One over-cap refusal line, shared by the CLI and the doors: names the
/// scope, the cap, and the files that added into it.
fn scope_refusal_line(net: &ScopeNet, base: &str) -> String {
    let files = if net.add_files.is_empty() {
        String::new()
    } else {
        format!(" Added into {}: {}.", net.key, net.add_files.join(", "))
    };
    format!(
        "scope {} nets {:+} test declarations against {}, over its cap {}. Pay for each new test by deleting one in {} that guards no contract of its own.{}",
        net.key,
        net.net,
        base,
        net.cap.map_or_else(String::new, |c| c.to_string()),
        net.key,
        files
    )
}

pub fn diff_range(git_bin: &str, dir: &Path, range: &str) -> Result<String, String> {
    let args = ["diff", "--unified=0", range, "--", "*.py", "*.rs", "*.sh"];
    let output = fno_proto::git::tool_in(git_bin, &args, dir)
        .output_bounded(LOCAL_SECS)
        .map_err(|err| format!("could not run git diff: {err}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!(
            "git diff failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// Why the shrink-only gate stopped the push: the delta rose over the cap
/// (a refusal, the worker fixes the tree), or the delta could not be read
/// (an infra failure, not a refusal).
#[derive(Debug, PartialEq, Eq)]
pub enum ShrinkGate {
    OverCap(String),
    /// The scope table itself is malformed: a cap that cannot be read is
    /// never read as no cap, and CI would refuse the same branch later.
    Table(String),
    Diff(String),
}

/// The `[test] max_net_new` cap, read through the same worktree ->
/// canonical -> global candidate chain the other config readers use, so a
/// linked feature worktree finds a cap that lives only in the canonical
/// checkout's project config. Unset (or unparseable) means no cap: adding
/// tests is the normal state of a repo that never opted into one.
pub fn max_net_new(dir: &Path) -> Option<i64> {
    let mut roots: Vec<PathBuf> = vec![crate::paths::worktree_repo_root(dir)];
    if let Some(canonical) = crate::paths::canonical_repo_root(dir) {
        roots.push(canonical);
    }
    let mut candidates: Vec<PathBuf> = roots
        .into_iter()
        .map(|root| root.join(".fno").join("config.toml"))
        .collect();
    if let Some(home) = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|h| Path::new(&h).join(".fno").join("config.toml"))
    {
        candidates.push(home);
    }
    for path in candidates {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(parsed) = toml::from_str::<toml::Value>(&text) else {
            continue;
        };
        if let Some(cap) = parsed
            .get("test")
            .and_then(|t| t.get("max_net_new"))
            .and_then(toml::Value::as_integer)
        {
            return Some(cap);
        }
    }
    None
}

/// The test cap gate the push path shares with CI. The cap is the caller's
/// resolved `[tests] max_net_new` (`None` = no cap: the diff is not even
/// read). The OverCap message carries the table so a worker fixes the delta
/// locally instead of learning the cap from a red main one full round later.
/// The caller's git binary rides in: the push path passes its configured
/// `--git-bin`, so a stubbed environment stays coherent.
pub fn shrink_only_gate(
    git_bin: &str,
    dir: &Path,
    base: &str,
    cap: Option<i64>,
) -> Result<(), ShrinkGate> {
    let Some(cap) = cap else {
        return Ok(());
    };
    let range = format!("{base}...HEAD");
    let diff = diff_range(git_bin, dir, &range).map_err(ShrinkGate::Diff)?;
    let delta = TestDelta::from_diff(&diff);
    if let Some(net) = over_cap(&delta, cap) {
        return Err(ShrinkGate::OverCap(format!(
            "net {net:+} test declarations against {base} exceeds the cap {cap} \
             ([test] max_net_new in .fno/config.toml). Delete a test that guards \
             no contract of its own:\n{}",
            delta.markdown()
        )));
    }
    Ok(())
}

/// The scope table the push and create doors read; the guards workflow
/// passes the same path to `--scopes`.
const SCOPES_TABLE: &str = "docs/test-audit/scopes.tsv";

/// The opt-in both shrink gates share: the repo root's
/// `docs/test-audit/scopes.tsv`. The root comes from `git rev-parse
/// --show-toplevel`, so a create or push run from a subfolder or a
/// worktree still finds a repo that opted in; a wrong folder can never
/// switch the rule off. A repo with no table never opted in: `Ok(None)`
/// and the gate is absent there. A table that exists and does not read is
/// `Err`: a cap that cannot be read is never read as no cap.
pub fn scopes_opt_in(git_bin: &str, cwd: &Path) -> Result<Option<(PathBuf, String)>, ShrinkGate> {
    let output = fno_proto::git::tool_in(git_bin, &["rev-parse", "--show-toplevel"], cwd)
        .output_bounded(LOCAL_SECS)
        .map_err(|err| ShrinkGate::Diff(format!("could not run git rev-parse: {err}")))?;
    if !output.status.success() {
        return Err(ShrinkGate::Diff(format!(
            "git rev-parse --show-toplevel failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let root = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    let table = root.join(SCOPES_TABLE);
    match std::fs::read_to_string(&table) {
        Ok(text) => Ok(Some((table, text))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(ShrinkGate::Diff(format!(
            "cannot read {}: {err}",
            table.display()
        ))),
    }
}

/// Whether `cwd` sits in a checkout of the fno repo, the one that carries the
/// scope table. The rules this repo keeps for itself (refusals, wording, its
/// own suite) read this. A folder with no git root, or a table that does not
/// read, answers false.
pub fn house_rules_apply(cwd: &Path) -> bool {
    matches!(scopes_opt_in("git", cwd), Ok(Some(_)))
}

/// The scoped test-delta gate the push and create doors share with CI: nets
/// per scope over the committed `{base}...{head}` diff, refused when a scope
/// exceeds its cap (`docs/test-audit/scopes.tsv`). A repo with no table
/// never opted in, so the gate is absent there. A malformed table refuses:
/// a cap that cannot be read is never read as no cap, and CI would refuse
/// the same branch one full round later. The refusal carries the scope
/// table and the files that added into the over-cap scope.
pub fn scoped_gate(git_bin: &str, dir: &Path, base: &str, head: &str) -> Result<(), ShrinkGate> {
    let Some((table, text)) = scopes_opt_in(git_bin, dir)? else {
        return Ok(());
    };
    let scopes = parse_scopes(&text).map_err(|err| {
        ShrinkGate::Table(format!(
            "scope table {} refused: {err}. Fix the table, then retry: the guards workflow reads the same file and would refuse this branch in CI.",
            table.display()
        ))
    })?;
    let diff = diff_range(git_bin, dir, &format!("{base}...{head}")).map_err(ShrinkGate::Diff)?;
    let nets = scope_nets(&diff, &scopes);
    let over: Vec<&ScopeNet> = nets
        .iter()
        .filter(|n| n.cap.is_some_and(|cap| n.net > cap))
        .collect();
    if over.is_empty() {
        return Ok(());
    }
    let mut message = over
        .iter()
        .map(|net| scope_refusal_line(net, base))
        .collect::<Vec<_>>()
        .join("\n");
    message.push('\n');
    message.push_str(&scope_markdown(&nets));
    Err(ShrinkGate::OverCap(message))
}

/// `fno-agent test-delta --base <ref>` prints test declaration changes on
/// the current branch. Python test functions, Rust test attributes, and shell
/// test declarations are counted from the committed merge-base diff. The cap
/// is `--max-net`, else the configured `[tests] max_net_new` (unset = no
/// cap). `--scopes <tsv>` adds a per-scope net table and refuses a scope
/// over its own cap (see `docs/test-audit/scopes.tsv`).
pub fn run_test_delta(args: &[String]) -> i32 {
    let Some(base_pos) = args.iter().position(|arg| arg == "--base") else {
        eprintln!("usage: fno-agent test-delta --base <ref> [--max-net <n>] [--scopes <tsv>]");
        return 2;
    };
    let Some(base) = args.get(base_pos + 1).filter(|base| !base.starts_with('-')) else {
        eprintln!("test-delta: --base requires a ref");
        return 2;
    };
    let cap = match args.iter().position(|arg| arg == "--max-net") {
        Some(pos) => match args
            .get(pos + 1)
            .and_then(|value| value.parse::<i64>().ok())
        {
            Some(cap) => Some(cap),
            None => {
                eprintln!(
                    "usage: fno-agent test-delta --base <ref> [--max-net <n>] [--scopes <tsv>]"
                );
                return 2;
            }
        },
        None => max_net_new(Path::new(".")),
    };
    let scopes = match args.iter().position(|arg| arg == "--scopes") {
        None => None,
        Some(pos) => {
            let Some(path) = args.get(pos + 1).filter(|p| !p.starts_with('-')) else {
                eprintln!("test-delta: --scopes requires a path");
                return 2;
            };
            let parsed = std::fs::read_to_string(path)
                .map_err(|e| format!("cannot read {path}: {e}"))
                .and_then(|text| parse_scopes(&text).map_err(|e| format!("{path} {e}")));
            match parsed {
                Ok(scopes) => Some(scopes),
                Err(msg) => {
                    eprintln!("test-delta: scope table refused: {msg}");
                    return 2;
                }
            }
        }
    };
    let range = format!("{base}...HEAD");
    let diff = match diff_range("git", Path::new("."), &range) {
        Ok(diff) => diff,
        Err(msg) => {
            eprintln!("test-delta: {msg}");
            return 1;
        }
    };
    let delta = TestDelta::from_diff(&diff);
    println!("{}", delta.markdown());
    // The audited-owners census: which owner test files the branch audited
    // (a diff touch or a cut), else the obligation line the executor
    // completes after a real prune pass.
    let census = census(&diff);
    let py_tests = python_test_files(Path::new("."));
    let mut owners = owners_of(&census, &py_tests, Path::new("."));
    owners.sort();
    owners.dedup();
    if let Some(line) = owners_report(&owners, &census.test_files_touched, &census.cuts_by_file) {
        println!("{line}");
    }
    let mut refused = false;
    if let Some(scopes) = scopes {
        let nets = scope_nets(&diff, &scopes);
        println!("{}", scope_markdown(&nets));
        for net in &nets {
            if net.cap.is_some_and(|cap| net.net > cap) {
                eprintln!("test-delta: {}", scope_refusal_line(net, base));
                refused = true;
            }
        }
    }
    if let Some(cap) = cap {
        if let Some(net) = over_cap(&delta, cap) {
            eprintln!(
                "test-delta: net {net:+} test declarations against {base} exceeds the cap {cap}. Delete a test that guards no contract of its own."
            );
            refused = true;
        }
    }
    i32::from(refused)
}

/// The deduped owner test files over every changed production file.
pub fn owners_of(census: &DiffCensus, py_tests: &[String], root: &Path) -> Vec<String> {
    let mut owners: Vec<String> = Vec::new();
    for prod in census.changed.iter().filter(|p| !is_test_path(p)) {
        owners.extend(owner_test_files(prod, py_tests, root));
    }
    owners
}

/// Whether a path is a test file by convention: a `tests/` segment, a
/// `test_*.py`, `conftest.py` or `tests.rs` basename, or a `*_test.rs` name. Rust inline
/// tests live in production files, so a `.rs` file matching none of these is
/// production even when it carries `#[cfg(test)]`.
pub fn is_test_path(path: &str) -> bool {
    if path.split('/').any(|segment| segment == "tests") {
        return true;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    (name.starts_with("test_") && name.ends_with(".py"))
        || name == "conftest.py"
        || name == "tests.rs"
        || name.ends_with("_test.rs")
}

/// What the branch diff did around tests: every changed path, the test-file
/// paths it touched, and removed test declarations per file.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct DiffCensus {
    pub changed: Vec<String>,
    pub test_files_touched: Vec<String>,
    pub cuts_by_file: Vec<(String, u64)>,
}

impl DiffCensus {
    pub fn total_cuts(&self) -> u64 {
        self.cuts_by_file.iter().map(|(_, n)| *n).sum()
    }

    fn note_change(&mut self, path: &str) {
        if !self.changed.iter().any(|p| p == path) {
            self.changed.push(path.to_string());
        }
    }
}

/// Paths and per-file cuts from a unified=0 diff. A pure deletion names the
/// file only on the `--- a/` side; a pure addition only on `+++ b/`.
pub fn census(diff: &str) -> DiffCensus {
    let mut result = DiffCensus::default();
    let mut path = String::new();
    let mut cuts = 0u64;
    for line in diff.lines() {
        if let Some(p) = line.strip_prefix("--- a/") {
            if cuts > 0 {
                result.cuts_by_file.push((path.clone(), cuts));
            }
            cuts = 0;
            path = p.to_string();
            continue;
        }
        if let Some(p) = line.strip_prefix("+++ b/") {
            if p != "/dev/null" {
                path = p.to_string();
            }
            continue;
        }
        let (added, source) = match line.as_bytes().first() {
            Some(b'+') if !line.starts_with("+++") => (true, &line[1..]),
            Some(b'-') if !line.starts_with("---") => (false, &line[1..]),
            _ => continue,
        };
        if path.is_empty() {
            continue;
        }
        result.note_change(&path);
        if added && is_test_path(&path) && !result.test_files_touched.iter().any(|p| p == &path) {
            result.test_files_touched.push(path.clone());
        }
        let ext = path.rsplit('.').next().unwrap_or("");
        if !added && declaration_bucket(ext, source.trim_start()).is_some() {
            cuts += 1;
        }
    }
    if cuts > 0 {
        result.cuts_by_file.push((path, cuts));
    }
    result
}

/// Python test files git tracks, for the same-stem owner match. An empty
/// list is legal: a repo without Python tests maps no Python owners.
pub fn python_test_files(root: &Path) -> Vec<String> {
    let output = fno_proto::git::git_in(root)
        .args(["ls-files", "*.py"])
        .output_bounded(LOCAL_SECS);
    match output {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .filter(|p| is_test_path(p))
            .map(String::from)
            .collect(),
        _ => Vec::new(),
    }
}

/// The test files that own one changed production file, by repo convention:
/// Python maps to the suite named for the module (`test_<stem>.py`, or
/// `test_<parent>_<stem>.py` for the package's cli-style entry points);
/// Rust maps to its own inline test module when the file carries
/// `#[cfg(test)]`, plus a same-stem integration file beside the crate when
/// one exists. No mapped owner means no audit obligation, not a pass on
/// coverage.
pub fn owner_test_files(path: &str, py_tests: &[String], root: &Path) -> Vec<String> {
    let mut owners: Vec<String> = Vec::new();
    let name = path.rsplit('/').next().unwrap_or(path);
    let stem = match name.rsplit_once('.') {
        Some((stem, _)) => stem,
        None => return owners,
    };
    if stem.is_empty() {
        return owners;
    }
    if path.ends_with(".py") {
        let mut wanted: Vec<String> = vec![format!("test_{stem}.py")];
        if let Some(parent) = path.rsplit('/').nth(1) {
            wanted.push(format!("test_{parent}_{stem}.py"));
        }
        for candidate in py_tests {
            let candidate_name = candidate.rsplit('/').next().unwrap_or(candidate);
            if wanted.iter().any(|w| candidate_name == w) {
                owners.push(candidate.clone());
            }
        }
    } else if path.ends_with(".rs") && path.contains("/src/") {
        if let Ok(content) = std::fs::read_to_string(root.join(path)) {
            if content
                .lines()
                .any(|l| declaration_bucket("rs", l.trim_start()).is_some())
            {
                owners.push(path.to_string());
            }
        }
        if let Some((dir, _)) = path.rsplit_once('/') {
            let out_of_line = format!("{dir}/{stem}/tests.rs");
            if root.join(&out_of_line).is_file() {
                owners.push(out_of_line);
            }
        }
        if let Some((crate_dir, _)) = path.split_once("/src/") {
            let sibling = format!("{crate_dir}/tests/{stem}.rs");
            if root.join(&sibling).is_file() {
                owners.push(sibling);
            }
        }
    }
    owners.sort();
    owners.dedup();
    owners
}

/// The census line for the mapped owner set. The diff touching an owner
/// test file (or cutting from one) is evidence the audit ran, so the line
/// reads `Audited owners:`; otherwise the obligation is unmet and the line
/// names it. `None` when the branch maps no owners at all.
pub fn owners_report(
    owners: &[String],
    touched: &[String],
    cuts_by_file: &[(String, u64)],
) -> Option<String> {
    if owners.is_empty() {
        return None;
    }
    let audited = owners
        .iter()
        .any(|o| touched.iter().any(|t| t == o) || cuts_by_file.iter().any(|(f, _)| f == o));
    if !audited {
        return Some(format!("Owner tests unaudited: {}", owners.join(" ")));
    }
    let parts: Vec<String> = owners
        .iter()
        .map(|o| {
            let n: u64 = cuts_by_file
                .iter()
                .filter(|(f, _)| f == o)
                .map(|(_, n)| *n)
                .sum();
            if n > 0 {
                format!("{o} (cut {n})")
            } else {
                format!("{o} (no cut)")
            }
        })
        .collect();
    Some(format!("Audited owners: {}", parts.join(", ")))
}

/// The pr-create body gate: a code PR whose mapped owner test files went
/// unaudited is refused, so every session either prunes the tests that own
/// its changed files or records in the body why nothing was cut. A cut
/// anywhere in the branch, no mapped owners, or an `Audited owners:` line
/// in the body passes; `Err` names every owner file left unaudited.
pub fn owners_gate(body: &str, owners: &[String], cuts: u64) -> Result<(), String> {
    if cuts > 0 || owners.is_empty() {
        return Ok(());
    }
    let carried = body
        .lines()
        .any(|l| l.trim_start().starts_with("Audited owners:"));
    if carried {
        return Ok(());
    }
    Err(format!(
        "no test declaration was cut and the body carries no `Audited owners:` line; run /fno:test-audit prune on the owner test files of the changed production files, then land cuts or the line naming why nothing was cut. Owner test files: {}",
        owners.join(", ")
    ))
}

#[cfg(test)]
#[path = "test_delta_tests.rs"]
mod tests;
