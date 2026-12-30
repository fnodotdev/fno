//! The codex arm of `fno-agent plugin-install`: converge Codex onto one
//! footnote plugin identity, `fno@fno` from the `fno` marketplace, on the dev
//! channel (the filtered stage) or the release channel. The release marketplace
//! is a local catalog fno writes, pinned to the installed release tag. A git
//! marketplace of fnodotdev/fno follows `main`: Codex re-syncs it whenever its
//! daemon starts, so the plugin changed with no `fno update` and Codex refused
//! every hook. The repo's own catalog cannot serve as the pin, because the tree
//! at tag N pins release N-1.
//!
//! A switch is a transaction. The candidate is first proven in a throwaway
//! CODEX_HOME. The live state is then snapshotted, and a failure after the
//! first mutation restores the marketplaces, plugins, owned config tables,
//! caches and the marker bytes. A rollback that fails itself is persisted as
//! `footnote/rollback-failure.json`, and the freshness verdict names it first.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

pub const MARKETPLACE: &str = "fno";
pub const PLUGIN_ID: &str = "fno@fno";
/// The plugin's directory inside a marketplace cache. Named, not a bare
/// literal: the seam-crossings ratchet reads a bare join of it as a binary
/// resolver, and this joins a directory.
pub(super) const PLUGIN_DIR: &str = "fno";
const RELEASE_SOURCE: &str = "fnodotdev/fno";
const RELEASE_URL: &str = "https://github.com/fnodotdev/fno.git";
const CATALOG_PATH: &str = ".agents/plugins/marketplace.json";
const RELEASE_REMEDY: &str = "fno config plugin install codex --release";
/// The code `codex_runner` reports for a call killed at its limit.
const TIMED_OUT: i32 = 124;
const LEGACY_DEV_MARKETPLACE: &str = "footnote-dev";
/// `footnote` is the marketplace name before the rename to `fno`. Sorted: the
/// quarantine walks them in this order.
const LEGACY_MARKETPLACES: [&str; 2] = ["footnote", "footnote-dev"];
const OWNED_MARKETPLACES: [&str; 3] = ["fno", "footnote", "footnote-dev"];
const LEGACY_PLUGIN_IDS: [&str; 3] = ["fno@footnote-dev", "fno@footnote-local", "fno@footnote"];
const OWNED_PLUGIN_IDS: [&str; 4] = [
    "fno@fno",
    "fno@footnote-dev",
    "fno@footnote-local",
    "fno@footnote",
];
const OUTPUT_LIMIT: usize = 500;
/// Keeps `codex plugin list` off the network. It also lists OpenAI's remote
/// catalog, which fno never reads: one call took 140s against the 30s limit.
const NO_REMOTE: &str = "--disable=remote_plugin";
const DEV_REMEDY: &str = "fno config plugin install codex --force";

fn remedy(channel: &str) -> &'static str {
    // The dev install refuses a release marker; setup converges release.
    if channel == "release" {
        "fno config setup run --only harness-wiring"
    } else {
        DEV_REMEDY
    }
}

/// A failed step, named by stage. The detail keeps the last 500 characters.
#[derive(Debug, Clone, PartialEq)]
pub struct ConvergeError {
    pub stage: String,
    pub detail: String,
}

impl ConvergeError {
    pub fn new(stage: &str, detail: impl AsRef<str>) -> Self {
        let trimmed = detail.as_ref().trim();
        let detail = if trimmed.is_empty() {
            "no output"
        } else {
            trimmed
        };
        Self {
            stage: stage.to_string(),
            detail: tail(detail, OUTPUT_LIMIT),
        }
    }
}

impl std::fmt::Display for ConvergeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.stage, self.detail)
    }
}

type Res<T> = Result<T, ConvergeError>;

fn tail(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    text.chars().skip(count.saturating_sub(limit)).collect()
}

/// What one codex invocation returned.
pub struct Ran {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs one argv with `CODEX_HOME` set to the given home. Tests pass a fake.
pub type Runner<'a> = &'a mut dyn FnMut(&[String], &Path) -> Ran;

/// Wall-clock seconds one codex call may take: a list reads local state, a
/// plugin add clones the plugin, the rest touch the network once.
fn call_limit(argv: &[String]) -> u64 {
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["codex", "plugin", "marketplace", "list", ..] | ["codex", "plugin", "list", ..] => 30,
        ["codex", "plugin", "add", ..] => 240,
        _ => 120,
    }
}

/// The real runner: the named binary under `call_limit` seconds.
pub fn codex_runner(argv: &[String], home: &Path) -> Ran {
    let limit = call_limit(argv);
    let started = std::time::Instant::now();
    let mut cmd = std::process::Command::new(&argv[0]);
    cmd.args(&argv[1..]).env("CODEX_HOME", home);
    match crate::bounded_cmd::output_with_timeout_result(cmd, limit) {
        // A call killed at its limit has no exit code.
        Ok(out) if out.status.code().is_none() && started.elapsed().as_secs() >= limit => Ran {
            code: TIMED_OUT,
            stdout: String::new(),
            stderr: format!("timed out after {limit}s"),
        },
        Ok(out) => Ran {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        },
        Err(e) => Ran {
            code: 1,
            stdout: String::new(),
            stderr: e.to_string(),
        },
    }
}

fn run(r: Runner, stage: &str, argv: &[&str], home: &Path) -> Res<String> {
    let argv: Vec<String> = argv.iter().map(|a| a.to_string()).collect();
    let out = r(&argv, home);
    if out.code != 0 {
        let detail = [out.stderr, out.stdout]
            .into_iter()
            .find(|t| !t.trim().is_empty())
            .unwrap_or_else(|| format!("exit {}", out.code));
        return Err(ConvergeError::new(stage, detail));
    }
    Ok(out.stdout)
}

fn timed_out(e: &ConvergeError) -> bool {
    e.detail.contains("timed out after")
}

/// The one line a failed door prints; a timeout names the command that
/// finishes the install.
fn door_failure(e: &ConvergeError, finish: &str) -> String {
    if timed_out(e) {
        format!("{e}; finish it with `{finish}`")
    } else {
        e.to_string()
    }
}

/// `collect`, retried once when a list timed out: a rollback must not give
/// up on one slow read.
fn collect_retry(r: Runner, home: &Path) -> Res<State> {
    match collect(r, home) {
        Err(e) if timed_out(&e) => collect(r, home),
        done => done,
    }
}

// --- state -------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Marketplace {
    name: String,
    source_type: String,
    source: String,
    root: String,
}

#[derive(Debug, Clone, PartialEq)]
struct Plugin {
    plugin_id: String,
    marketplace_name: String,
    version: String,
    installed: bool,
    enabled: bool,
    source_type: String,
    marketplace_source: String,
}

#[derive(Debug, Clone, Default)]
struct State {
    marketplaces: Vec<Marketplace>,
    plugins: Vec<Plugin>,
}

fn object<'v>(raw: &'v Value, stage: &str) -> Res<&'v Map<String, Value>> {
    raw.as_object()
        .ok_or_else(|| ConvergeError::new(stage, "expected a JSON object"))
}

fn text(row: &Map<String, Value>, key: &str) -> String {
    match row.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn source_of(raw: Option<&Value>) -> (String, String) {
    match raw.and_then(Value::as_object) {
        Some(src) => (text(src, "sourceType"), text(src, "source")),
        None => (String::new(), String::new()),
    }
}

fn parse_doc(raw: &str, stage: &str) -> Res<Value> {
    serde_json::from_str(raw).map_err(|e| ConvergeError::new(stage, format!("malformed JSON: {e}")))
}

fn parse_state(marketplaces_json: &str, plugins_json: &str) -> Res<State> {
    let market_doc = parse_doc(marketplaces_json, "marketplace-list")?;
    let plugin_doc = parse_doc(plugins_json, "plugin-list")?;
    let market_rows = object(&market_doc, "marketplace-list")?
        .get("marketplaces")
        .and_then(Value::as_array)
        .ok_or_else(|| ConvergeError::new("marketplace-list", "missing marketplaces array"))?;
    let plugin_rows = object(&plugin_doc, "plugin-list")?
        .get("installed")
        .and_then(Value::as_array)
        .ok_or_else(|| ConvergeError::new("plugin-list", "missing installed array"))?;
    let mut state = State::default();
    for row in market_rows {
        let item = object(row, "marketplace-list")?;
        let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
        if name.is_empty() {
            return Err(ConvergeError::new(
                "marketplace-list",
                "marketplace missing name",
            ));
        }
        let (source_type, source) = source_of(item.get("marketplaceSource"));
        state.marketplaces.push(Marketplace {
            name: name.to_string(),
            source_type,
            source,
            root: text(item, "root"),
        });
    }
    for row in plugin_rows {
        let item = object(row, "plugin-list")?;
        let plugin_id = item
            .get("pluginId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if plugin_id.is_empty() {
            return Err(ConvergeError::new(
                "plugin-list",
                "installed plugin missing pluginId",
            ));
        }
        let (Some(installed), Some(enabled)) = (
            item.get("installed").and_then(Value::as_bool),
            item.get("enabled").and_then(Value::as_bool),
        ) else {
            return Err(ConvergeError::new(
                "plugin-list",
                "installed and enabled must be booleans",
            ));
        };
        if enabled && !installed {
            return Err(ConvergeError::new(
                "plugin-list",
                "enabled plugin is not installed",
            ));
        }
        let (source_type, marketplace_source) = source_of(item.get("marketplaceSource"));
        state.plugins.push(Plugin {
            plugin_id: plugin_id.to_string(),
            marketplace_name: text(item, "marketplaceName"),
            version: text(item, "version"),
            installed,
            enabled,
            source_type,
            marketplace_source,
        });
    }
    Ok(state)
}

fn collect(r: Runner, home: &Path) -> Res<State> {
    let markets = run(
        r,
        "marketplace-list",
        &["codex", "plugin", "marketplace", "list", "--json"],
        home,
    )?;
    let plugins = run(
        r,
        "plugin-list",
        &["codex", "plugin", "list", "--json", NO_REMOTE],
        home,
    )?;
    parse_state(&markets, &plugins)
}

fn owned_plugin(id: &str) -> bool {
    OWNED_PLUGIN_IDS.contains(&id)
}

fn owned_marketplace(name: &str) -> bool {
    OWNED_MARKETPLACES.contains(&name)
}

// --- sources -----------------------------------------------------------------

fn expand(source: &str) -> PathBuf {
    match source.strip_prefix("~/") {
        Some(rest) => crate::paths::dirs_home().join(rest),
        None => PathBuf::from(source),
    }
}

fn resolved(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn same_release_source(source_type: &str, source: &str) -> bool {
    let trimmed = source.strip_suffix(".git").unwrap_or(source);
    let trimmed = trimmed
        .strip_prefix("https://github.com/")
        .unwrap_or(trimmed);
    source_type == "git" && trimmed == RELEASE_SOURCE
}

fn same_local_source(source_type: &str, source: &str, expected: &Path) -> bool {
    source_type == "local" && resolved(&expand(source)) == resolved(expected)
}

/// The source a channel installs from: GitHub for release, a local root for dev.
#[derive(Clone, Copy)]
enum Want<'a> {
    /// The local catalog root fno writes for the release channel.
    Release(&'a Path),
    Local(&'a Path),
}

impl Want<'_> {
    fn matches(&self, source_type: &str, source: &str) -> bool {
        match self {
            Want::Release(root) | Want::Local(root) => same_local_source(source_type, source, root),
        }
    }
}

fn marketplace_add_argv<'a>(
    source: &'a str,
    git_ref: Option<&'a str>,
    sparse: &[&'a str],
) -> Vec<&'a str> {
    let mut argv = vec!["codex", "plugin", "marketplace", "add", source];
    if let Some(r) = git_ref {
        argv.extend(["--ref", r]);
    }
    for path in sparse {
        argv.extend(["--sparse", path]);
    }
    argv.push("--json");
    argv
}

/// The installed release in the spelling its tag and manifests use: Cargo's
/// `1.2.3-rc.1` is the tag's `1.2.3rc1`.
fn running_release() -> String {
    crate::plugins::verify::release_version()
        .replace("-rc.", "rc")
        .replace("-dev.", ".dev")
}

/// Where fno keeps the release channel's own catalog.
fn release_root(home: &Path) -> PathBuf {
    owned_dir(home).join("release-marketplace")
}

/// The commit the tag of `release` names. An annotated tag lists its commit
/// under `^{}`.
fn release_sha(r: Runner, home: &Path, release: &str) -> Res<String> {
    const STAGE: &str = "release-tag";
    let tag = format!("refs/tags/v{release}");
    let peeled = format!("{tag}^{{}}");
    let argv = ["git", "ls-remote", RELEASE_URL, &tag, &peeled];
    let out = run(r, STAGE, &argv, home)?;
    let rows: Vec<(&str, &str)> = out.lines().filter_map(|l| l.split_once('\t')).collect();
    rows.iter()
        .find(|(_, name)| *name == peeled)
        .or_else(|| rows.iter().find(|(_, name)| *name == tag))
        .map(|(sha, _)| sha.to_string())
        .ok_or_else(|| ConvergeError::new(STAGE, format!("{RELEASE_URL} has no {tag}")))
}

/// The one-plugin catalog that pins `fno` to the tag of `release` and its sha.
fn write_release_catalog(root: &Path, release: &str, sha: &str) -> Res<()> {
    let catalog = json!({
        "name": MARKETPLACE,
        "interface": {"displayName": "F[no]"},
        "plugins": [{
            "name": PLUGIN_DIR,
            "source": {
                "source": "git-subdir",
                "url": RELEASE_URL,
                "path": "plugin-dist/fno",
                "ref": format!("v{release}"),
                "sha": sha,
            },
            "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
            "category": "Productivity",
        }],
    });
    let path = root.join(CATALOG_PATH);
    path.parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| write_atomic(&path, format!("{catalog}\n").as_bytes()))
        .map_err(|e| ConvergeError::new("release-catalog", e.to_string()))
}

#[derive(serde::Deserialize)]
struct Catalog {
    plugins: Vec<CatalogPlugin>,
}

#[derive(serde::Deserialize)]
struct CatalogPlugin {
    name: String,
    source: CatalogSource,
}

#[derive(serde::Deserialize)]
struct CatalogSource {
    #[serde(rename = "ref")]
    git_ref: String,
    sha: Option<String>,
}

/// The version a release marketplace root pins: the `fno` entry's ref in its
/// catalog, without the leading `v`.
fn catalog_version(root: &Path) -> Res<String> {
    const STAGE: &str = "release-catalog";
    let raw = fs::read_to_string(root.join(CATALOG_PATH))
        .map_err(|e| ConvergeError::new(STAGE, e.to_string()))?;
    let catalog: Catalog =
        serde_json::from_str(&raw).map_err(|e| ConvergeError::new(STAGE, e.to_string()))?;
    let pinned = catalog
        .plugins
        .into_iter()
        .find(|p| p.name == PLUGIN_DIR)
        .ok_or_else(|| ConvergeError::new(STAGE, "the catalog has no fno plugin"))?;
    let version = pinned.source.git_ref.trim_start_matches('v');
    if version.is_empty() {
        return Err(ConvergeError::new(STAGE, "the catalog pins no version"));
    }
    Ok(version.to_string())
}

/// Whether the catalog at `root` pins a sha beside its ref.
fn catalog_has_sha(root: &Path) -> bool {
    fs::read_to_string(root.join(CATALOG_PATH))
        .ok()
        .and_then(|raw| serde_json::from_str::<Catalog>(&raw).ok())
        .is_some_and(|c| c.plugins.iter().any(|p| p.source.sha.is_some()))
}

/// What a marketplace root says the plugin's version is. Release roots are
/// sparse, so they name it in the catalog; the dev stage holds the manifest.
fn root_version(want: Want, root: &Path) -> Res<String> {
    match want {
        Want::Release(_) => catalog_version(root),
        Want::Local(_) => manifest_version(root),
    }
}

/// Whether an fno plugin copy sits in Codex's cache.
pub(crate) fn fno_cache_present(home: &Path) -> bool {
    cache_dir(home, MARKETPLACE).join(PLUGIN_DIR).is_dir()
}

pub(super) fn cache_dir(home: &Path, marketplace: &str) -> PathBuf {
    home.join("plugins").join("cache").join(marketplace)
}

/// Whether `root` lies inside Codex's plugin cache. Claude writes
/// `.claude-plugin/types` and `tsconfig.json` into the plugin it loads. Codex
/// fingerprints its cached bundle, so those writes make it refuse every fno
/// hook.
pub(crate) fn in_plugin_cache(root: &Path, codex_home: &Path) -> bool {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    real(root).starts_with(real(&codex_home.join("plugins").join("cache")))
}

/// The newest owned-marketplace cache copy of the fno plugin that carries
/// the Claude manifest, or None. Ties break by path so the pick is
/// deterministic across directory-order differences.
pub(crate) fn newest_owned_cache_root() -> Option<PathBuf> {
    let home = codex_home();
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for name in OWNED_MARKETPLACES {
        let dir = cache_dir(&home, name).join(PLUGIN_DIR);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let root = entry.path();
            if !root.is_dir() || !root.join(".claude-plugin/plugin.json").is_file() {
                continue;
            }
            let mtime = fs::metadata(&root)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            let better = match &best {
                None => true,
                Some((seen, path)) => mtime > *seen || (mtime == *seen && root > *path),
            };
            if better {
                best = Some((mtime, root));
            }
        }
    }
    best.map(|(_, root)| root)
}

/// The codex plugin cache root, for the pointer guard that decides whether
/// a pointer names a harness cache folder.
pub(crate) fn codex_cache_root() -> PathBuf {
    codex_home().join("plugins").join("cache")
}

fn version_cache(home: &Path, version: &str) -> PathBuf {
    cache_dir(home, MARKETPLACE).join(PLUGIN_DIR).join(version)
}

// --- payload -----------------------------------------------------------------

fn manifest_version(root: &Path) -> Res<String> {
    let raw = fs::read_to_string(root.join(".codex-plugin").join("plugin.json"))
        .map_err(|e| ConvergeError::new("plugin-manifest", e.to_string()))?;
    let doc: Value = serde_json::from_str(&raw)
        .map_err(|e| ConvergeError::new("plugin-manifest", e.to_string()))?;
    match doc.get("version") {
        Some(Value::String(v)) if !v.is_empty() => Ok(v.clone()),
        Some(Value::String(_)) => Err(ConvergeError::new("plugin-manifest", "missing version")),
        _ => Err(ConvergeError::new("plugin-manifest", "'version'")),
    }
}

pub(super) fn walk_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            walk_files(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

/// Hash only the files Codex can load from the plugin payload.
pub fn payload_digest(root: &Path) -> Result<String, ConvergeError> {
    let mut files = vec![root.join(".codex-plugin").join("plugin.json")];
    for rel in [
        "skills",
        "agents",
        "commands",
        "hooks",
        "scripts",
        ".codex/agents",
    ] {
        let mut found = Vec::new();
        walk_files(&root.join(rel), &mut found);
        files.extend(found.into_iter().filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            !p.components().any(|c| c.as_os_str() == "__pycache__")
                && !name.ends_with(".pyc")
                && !name.ends_with(".pyo")
                && name != ".DS_Store"
        }));
    }
    let mut keyed: Vec<(String, PathBuf)> = files
        .into_iter()
        .filter(|p| p.is_file())
        .filter_map(|p| {
            let rel = p.strip_prefix(root).ok()?.to_string_lossy().into_owned();
            Some((rel, p))
        })
        .collect();
    keyed.sort();
    let mut digest = Sha256::new();
    for (rel, path) in keyed {
        let payload =
            fs::read(&path).map_err(|e| ConvergeError::new("plugin-digest", e.to_string()))?;
        digest.update((rel.len() as u64).to_be_bytes());
        digest.update(rel.as_bytes());
        digest.update((payload.len() as u64).to_be_bytes());
        digest.update(&payload);
    }
    Ok(format!("{:x}", digest.finalize()))
}

// --- owned files -------------------------------------------------------------

pub(super) fn owned_dir(home: &Path) -> PathBuf {
    home.join("footnote")
}

fn marker_path(home: &Path) -> PathBuf {
    owned_dir(home).join("plugin-channel.json")
}

fn receipt_path(home: &Path) -> PathBuf {
    owned_dir(home).join("rollback-failure.json")
}

/// Write through a sibling temp file and a rename, so a reader never sees
/// half a file. The temp is removed on failure.
pub(super) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temp = parent.join(format!(".{name}.{}.{nanos}.tmp", std::process::id()));
    let written = fs::File::create(&temp)
        .and_then(|mut f| f.write_all(bytes))
        .and_then(|()| fs::rename(&temp, path));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

fn read_optional(path: &Path, stage: &str) -> Res<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ConvergeError::new(stage, e.to_string())),
    }
}

/// Put back exact bytes, or remove the file when there were none.
fn restore_bytes(path: &Path, payload: Option<&[u8]>, stage: &str) -> Res<()> {
    let restored = match payload {
        None => match fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
        Some(bytes) => write_atomic(path, bytes),
    };
    restored.map_err(|e| ConvergeError::new(stage, e.to_string()))
}

/// `payload_digest` records the bytes this converge staged. The hook-trust
/// refresh approves a bundle only while it still hashes to that value.
fn write_marker(home: &Path, channel: &str, source: &str, payload_digest: &str) -> Res<()> {
    let payload = json!({
        "channel": channel,
        "payload_digest": payload_digest,
        "marketplace": MARKETPLACE,
        "ref": Value::Null,
        "source": source,
    });
    write_atomic(&marker_path(home), format!("{payload}\n").as_bytes())
        .map_err(|e| ConvergeError::new("desired-channel-marker", e.to_string()))
}

/// Why the bundle at `root` is not the one fno staged, or None when it is.
/// The root has to sit in the fno plugin cache and hash to the digest the
/// last converge recorded.
pub(crate) fn unstaged_reason(home: &Path, root: &Path) -> Option<String> {
    let marker = match read_marker(home) {
        Ok(marker) => marker,
        Err(e) => {
            let detail = e.map_or_else(|| "no channel marker".to_string(), |e| e.to_string());
            return Some(format!(
                "fno has no record of staging {}: {detail}",
                root.display()
            ));
        }
    };
    let finish = remedy(&text(&marker, "channel"));
    let recorded = text(&marker, "payload_digest");
    if recorded.is_empty() {
        return Some(format!(
            "the last install recorded no digest for {}; run `{finish}`",
            root.display()
        ));
    }
    let owned = cache_dir(home, MARKETPLACE).join(PLUGIN_DIR);
    if resolved(root).parent() != Some(resolved(&owned).as_path()) {
        return Some(format!(
            "{} is outside the fno plugin cache",
            root.display()
        ));
    }
    match payload_digest(root) {
        Ok(found) if found == recorded => None,
        Ok(_) => Some(format!(
            "{} differs from the bytes fno staged; run `{finish}`",
            root.display()
        )),
        Err(e) => Some(e.to_string()),
    }
}

fn write_rollback_receipt(
    home: &Path,
    original: &ConvergeError,
    detail: &str,
    channel: &str,
) -> Res<()> {
    let payload = json!({
        "channel": channel,
        "detail": tail(detail, OUTPUT_LIMIT),
        "stage": original.stage,
    });
    write_atomic(&receipt_path(home), format!("{payload}\n").as_bytes())
        .map_err(|e| ConvergeError::new("rollback-receipt", e.to_string()))
}

/// The footnote-owned tables of `config.toml`, plus the whole document and
/// its exact bytes, so a rollback can prove nothing else moved.
#[derive(Clone)]
struct OwnedConfig {
    marketplaces: toml::Table,
    plugins: toml::Table,
    document: toml::Table,
    payload: Option<Vec<u8>>,
}

fn owned_tables(document: &toml::Table, stage: &str) -> Res<(toml::Table, toml::Table)> {
    let pick = |key: &str, owned: fn(&str) -> bool| -> Res<toml::Table> {
        match document.get(key) {
            None => Ok(toml::Table::new()),
            Some(toml::Value::Table(t)) => Ok(t
                .iter()
                .filter(|(k, _)| owned(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()),
            Some(_) => Err(ConvergeError::new(stage, "owned tables are not objects")),
        }
    };
    Ok((
        pick("marketplaces", owned_marketplace)?,
        pick("plugins", owned_plugin)?,
    ))
}

fn parse_config(payload: Option<&[u8]>, stage: &str) -> Res<toml::Table> {
    let Some(bytes) = payload else {
        return Ok(toml::Table::new());
    };
    let text = std::str::from_utf8(bytes).map_err(|e| ConvergeError::new(stage, e.to_string()))?;
    text.parse::<toml::Table>()
        .map_err(|e| ConvergeError::new(stage, e.to_string()))
}

fn read_config_payload(home: &Path, stage: &str) -> Res<Option<Vec<u8>>> {
    let path = home.join("config.toml");
    if !path.is_file() {
        return Ok(None);
    }
    fs::read(&path)
        .map(Some)
        .map_err(|e| ConvergeError::new(stage, e.to_string()))
}

fn read_owned_config(home: &Path) -> Res<OwnedConfig> {
    const STAGE: &str = "codex-config-snapshot";
    let payload = read_config_payload(home, STAGE)?;
    let document = parse_config(payload.as_deref(), STAGE)?;
    let (marketplaces, plugins) = owned_tables(&document, STAGE)?;
    Ok(OwnedConfig {
        marketplaces,
        plugins,
        document,
        payload,
    })
}

fn without_owned(document: &toml::Table) -> toml::Table {
    let mut result = document.clone();
    for (key, owned) in [
        ("marketplaces", owned_marketplace as fn(&str) -> bool),
        ("plugins", owned_plugin),
    ] {
        if let Some(toml::Value::Table(t)) = result.get_mut(key) {
            let gone: Vec<String> = t.keys().filter(|k| owned(k)).cloned().collect();
            for k in gone {
                t.remove(&k);
            }
            if t.is_empty() {
                result.remove(key);
            }
        }
    }
    result
}

fn restore_owned_config(home: &Path, snapshot: &OwnedConfig) -> Res<()> {
    const STAGE: &str = "rollback-config";
    let current_payload = read_config_payload(home, STAGE)?;
    let document = parse_config(current_payload.as_deref(), STAGE)?;
    let (marketplaces, plugins) = owned_tables(&document, STAGE)?;
    if marketplaces == snapshot.marketplaces && plugins == snapshot.plugins {
        return Ok(());
    }
    if without_owned(&document) != without_owned(&snapshot.document) {
        return Err(ConvergeError::new(
            STAGE,
            "non-Footnote config changed during convergence",
        ));
    }
    restore_bytes(
        &home.join("config.toml"),
        snapshot.payload.as_deref(),
        STAGE,
    )
}

// --- caches ------------------------------------------------------------------

struct Quarantine {
    original: PathBuf,
    quarantine: PathBuf,
}

fn refuse_non_dir(path: &Path, stage: &str) -> Res<bool> {
    if path.is_symlink() || (path.exists() && !path.is_dir()) {
        return Err(ConvergeError::new(
            stage,
            format!("refusing non-directory {}", path.display()),
        ));
    }
    Ok(path.exists())
}

// 32 lowercase hex digits: the shape reclaim's codex_cache_quarantines lane
// sweeps, so a quarantine a crash leaves behind is not kept forever.
fn quarantine_path(home: &Path, marketplace: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let token = nanos ^ (u128::from(std::process::id()) << 96);
    owned_dir(home).join(format!(".{marketplace}.{token:032x}"))
}

fn quarantine_cache(home: &Path, marketplace: &str) -> Res<Option<Quarantine>> {
    const STAGE: &str = "cache-quarantine";
    let cache = cache_dir(home, marketplace);
    if !refuse_non_dir(&cache, STAGE)? {
        return Ok(None);
    }
    let quarantine = quarantine_path(home, marketplace);
    fs::rename(&cache, &quarantine).map_err(|e| ConvergeError::new(STAGE, e.to_string()))?;
    Ok(Some(Quarantine {
        original: cache,
        quarantine,
    }))
}

/// Same rollback copy as `quarantine_cache`, but the live folder stays where
/// it is: a hook that fires mid-update still finds its file. Used only for
/// the `fno` marketplace itself, whose own `codex plugin add` swaps the live
/// folder in place (two renames); legacy marketplaces are being retired, so
/// they keep the cheaper move.
fn copy_quarantine_cache(home: &Path, marketplace: &str) -> Res<Option<Quarantine>> {
    const STAGE: &str = "cache-quarantine-copy";
    let cache = cache_dir(home, marketplace);
    if !refuse_non_dir(&cache, STAGE)? {
        return Ok(None);
    }
    let quarantine = quarantine_path(home, marketplace);
    copy_dir_recursive(&cache, &quarantine)
        .map_err(|e| ConvergeError::new(STAGE, e.to_string()))?;
    Ok(Some(Quarantine {
        original: cache,
        quarantine,
    }))
}

fn copy_dir_recursive(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        let target = fs::read_link(from)?;
        return std::os::unix::fs::symlink(target, to);
    }
    if meta.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_dir_recursive(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(from, to).map(|_| ())
    }
}

fn restore_cache(item: &Quarantine) -> Res<()> {
    if !item.quarantine.exists() {
        return Ok(());
    }
    let put_back = (|| {
        if item.original.exists() {
            fs::remove_dir_all(&item.original)?;
        }
        fs::rename(&item.quarantine, &item.original)
    })();
    put_back.map_err(|e| ConvergeError::new("rollback-cache", e.to_string()))
}

// --- rollback ----------------------------------------------------------------

struct Snapshot {
    state: State,
    marker: Option<Vec<u8>>,
    receipt: Option<Vec<u8>>,
    /// The release catalog's bytes: a rollback re-adds the plugin at this pin.
    catalog: Option<Vec<u8>>,
    config: OwnedConfig,
    cache_names: Vec<&'static str>,
}

fn normalized_source(source_type: &str, source: &str) -> (String, String) {
    if same_release_source(source_type, source) {
        return ("git".into(), RELEASE_SOURCE.into());
    }
    if source_type == "local" {
        return (
            "local".into(),
            resolved(&expand(source)).display().to_string(),
        );
    }
    (source_type.into(), source.into())
}

/// The name `marketplace remove` takes for a listed marketplace. Codex lists
/// a marketplace by the name in its manifest but keys `config.toml` by the
/// name it was added under, so one added as `footnote` before the rename
/// lists as `fno` and only `remove footnote` drops it.
fn config_key(market: &Marketplace, owned_config: &toml::Table) -> String {
    if owned_config.contains_key(&market.name) {
        return market.name.clone();
    }
    let listed = normalized_source(&market.source_type, &market.source);
    owned_config
        .iter()
        .find(|(_, row)| {
            let field = |k: &str| row.get(k).and_then(toml::Value::as_str).unwrap_or_default();
            normalized_source(field("source_type"), field("source")) == listed
        })
        .map_or_else(|| market.name.clone(), |(key, _)| key.clone())
}

/// The ref and sparse paths a marketplace was added with.
#[derive(serde::Deserialize)]
struct AddFlags {
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    sparse_paths: Option<Vec<String>>,
}

/// The `--ref` and `--sparse` a marketplace was added with. Codex records
/// both in its `config.toml` row; a release marker from before that carries
/// the ref alone.
fn previous_add_flags(snapshot: &Snapshot, market: &Marketplace) -> (Option<String>, Vec<String>) {
    let key = config_key(market, &snapshot.config.marketplaces);
    let row: Option<AddFlags> = snapshot
        .config
        .marketplaces
        .get(&key)
        .and_then(|row| row.clone().try_into().ok());
    let (row_ref, sparse) = match row {
        Some(f) => (f.git_ref, f.sparse_paths.unwrap_or_default()),
        None => (None, Vec::new()),
    };
    let git_ref = row_ref.or_else(|| {
        if !same_release_source(&market.source_type, &market.source) {
            return None;
        }
        let marker: AddFlags = serde_json::from_slice(snapshot.marker.as_deref()?).ok()?;
        marker.git_ref
    });
    (git_ref, sparse)
}

/// Every footnote-owned registration, sorted, so two states compare equal
/// exactly when the owned part of Codex is the same.
fn fingerprint(state: &State) -> Vec<Vec<String>> {
    let mut markets: Vec<Vec<String>> = state
        .marketplaces
        .iter()
        .filter(|m| owned_marketplace(&m.name))
        .map(|m| {
            let (t, s) = normalized_source(&m.source_type, &m.source);
            vec!["marketplace".into(), m.name.clone(), t, s]
        })
        .collect();
    let mut plugins: Vec<Vec<String>> = state
        .plugins
        .iter()
        .filter(|p| owned_plugin(&p.plugin_id))
        .map(|p| {
            let (t, s) = normalized_source(&p.source_type, &p.marketplace_source);
            vec![
                "plugin".into(),
                p.plugin_id.clone(),
                p.marketplace_name.clone(),
                p.version.clone(),
                p.installed.to_string(),
                p.enabled.to_string(),
                t,
                s,
            ]
        })
        .collect();
    markets.sort();
    plugins.sort();
    markets.extend(plugins);
    markets
}

fn verify_owned_bytes(home: &Path, snapshot: &Snapshot) -> Res<()> {
    const STAGE: &str = "rollback-final-verify";
    if read_optional(&marker_path(home), STAGE)? != snapshot.marker {
        return Err(ConvergeError::new(STAGE, "marker bytes differ"));
    }
    if read_optional(&receipt_path(home), STAGE)? != snapshot.receipt {
        return Err(ConvergeError::new(STAGE, "rollback receipt bytes differ"));
    }
    Ok(())
}

fn restore_owned_files(home: &Path, snapshot: &Snapshot, quarantines: &[Quarantine]) -> Res<()> {
    for item in quarantines {
        restore_cache(item)?;
    }
    restore_bytes(
        &marker_path(home),
        snapshot.marker.as_deref(),
        "rollback-marker",
    )?;
    restore_bytes(
        &receipt_path(home),
        snapshot.receipt.as_deref(),
        "rollback-receipt-restore",
    )
}

fn restore_snapshot(
    r: Runner,
    home: &Path,
    snapshot: &Snapshot,
    quarantines: &[Quarantine],
) -> Res<()> {
    // Before any re-add, so it installs the pin the snapshot ran.
    if let Some(bytes) = snapshot.catalog.as_deref() {
        restore_bytes(
            &release_root(home).join(CATALOG_PATH),
            Some(bytes),
            "rollback-catalog",
        )?;
    }
    let expected = fingerprint(&snapshot.state);
    let current = collect_retry(r, home)?;
    let config_saved =
        !snapshot.config.marketplaces.is_empty() || !snapshot.config.plugins.is_empty();
    if fingerprint(&current) == expected {
        if config_saved {
            restore_owned_config(home, &snapshot.config)?;
        }
        restore_owned_files(home, snapshot, quarantines)?;
        if fingerprint(&collect_retry(r, home)?) != expected {
            return Err(ConvergeError::new(
                "rollback-final-verify",
                "owned state changed during rollback",
            ));
        }
        return verify_owned_bytes(home, snapshot);
    }
    for plugin in current
        .plugins
        .iter()
        .filter(|p| p.installed && owned_plugin(&p.plugin_id))
    {
        let argv = [
            "codex",
            "plugin",
            "remove",
            plugin.plugin_id.as_str(),
            "--json",
        ];
        run(r, "rollback-plugin-remove", &argv, home)?;
    }
    let owned_config = read_owned_config(home)?.marketplaces;
    let mut keys: Vec<String> = collect_retry(r, home)?
        .marketplaces
        .iter()
        .filter(|m| owned_marketplace(&m.name))
        .map(|m| config_key(m, &owned_config))
        .collect();
    keys.sort();
    keys.dedup();
    for key in &keys {
        let argv = [
            "codex",
            "plugin",
            "marketplace",
            "remove",
            key.as_str(),
            "--json",
        ];
        run(r, "rollback-marketplace-remove", &argv, home)?;
    }
    for market in snapshot
        .state
        .marketplaces
        .iter()
        .filter(|m| owned_marketplace(&m.name))
    {
        let (git_ref, sparse) = previous_add_flags(snapshot, market);
        let sparse: Vec<&str> = sparse.iter().map(String::as_str).collect();
        let argv = marketplace_add_argv(market.source.as_str(), git_ref.as_deref(), &sparse);
        run(r, "rollback-marketplace-add", &argv, home)?;
    }
    // A legacy identity Codex can no longer re-add is restored through its
    // config tables instead; only the current identity must re-add.
    let mut legacy_error: Option<ConvergeError> = None;
    for plugin in snapshot
        .state
        .plugins
        .iter()
        .filter(|p| p.installed && owned_plugin(&p.plugin_id))
    {
        let argv = [
            "codex",
            "plugin",
            "add",
            plugin.plugin_id.as_str(),
            "--json",
        ];
        if let Err(e) = run(r, "rollback-plugin-add", &argv, home) {
            if !LEGACY_PLUGIN_IDS.contains(&plugin.plugin_id.as_str()) {
                return Err(e);
            }
            legacy_error = Some(e);
        }
    }
    if config_saved || legacy_error.is_some() {
        restore_owned_config(home, &snapshot.config)?;
    }
    for name in OWNED_MARKETPLACES
        .iter()
        .filter(|n| !snapshot.cache_names.contains(*n))
    {
        let introduced = cache_dir(home, name);
        if refuse_non_dir(&introduced, "rollback-cache")? {
            fs::remove_dir_all(&introduced)
                .map_err(|e| ConvergeError::new("rollback-cache", e.to_string()))?;
        }
    }
    restore_owned_files(home, snapshot, quarantines)?;
    let found = fingerprint(&collect_retry(r, home)?);
    if found != expected {
        let mut detail = format!("expected state={expected:?}; found={found:?}");
        if let Some(e) = legacy_error {
            detail.push_str(&format!("; legacy plugin restore failed: {e}"));
        }
        return Err(ConvergeError::new("rollback-final-verify", detail));
    }
    verify_owned_bytes(home, snapshot)
}

// --- candidate ---------------------------------------------------------------

struct Candidate {
    version: String,
    digest: String,
}

/// The candidate home lists exactly one `fno@fno` to add.
fn one_candidate_listed(r: Runner, home: &Path) -> Res<()> {
    let listed = run(
        r,
        "candidate-plugin-list",
        &[
            "codex",
            "plugin",
            "list",
            "--available",
            "--marketplace",
            MARKETPLACE,
            "--json",
            NO_REMOTE,
        ],
        home,
    )?;
    let doc = parse_doc(&listed, "candidate-plugin-list")?;
    let rows = object(&doc, "candidate-plugin-list")?
        .get("available")
        .and_then(Value::as_array)
        .ok_or_else(|| ConvergeError::new("candidate-plugin-list", "missing available array"))?;
    let matches: Vec<&Value> = rows
        .iter()
        .filter(|row| row.get("pluginId").and_then(Value::as_str) == Some(PLUGIN_ID))
        .collect();
    // The available row's version is not required: some Codex releases list a
    // git-sourced plugin with a null version until it is added. The version
    // the cache check needs is read after the add.
    if matches.len() != 1 {
        return Err(ConvergeError::new(
            "candidate-plugin-list",
            format!(
                "Codex lists {} {PLUGIN_ID} plugins in the {MARKETPLACE} marketplace; it needs exactly one",
                matches.len()
            ),
        ));
    }
    Ok(())
}

/// Prove Codex can parse and install the candidate without touching live state.
/// A release candidate (no `dev` root) gets its own catalog in the scratch
/// home, so the live catalog is not written before the proof.
fn validate_candidate(r: Runner, dev: Option<&Path>, release: &str, sha: &str) -> Res<Candidate> {
    let scratch = tempfile::Builder::new()
        .prefix("fno-codex-candidate-")
        .tempdir()
        .map_err(|e| ConvergeError::new("candidate-home", e.to_string()))?;
    let home = scratch.path();
    let catalog_root = home.join("release-marketplace");
    let want = match dev {
        Some(root) => Want::Local(root),
        None => {
            write_release_catalog(&catalog_root, release, sha)?;
            Want::Release(&catalog_root)
        }
    };
    let source = match want {
        Want::Release(root) | Want::Local(root) => resolved(root).display().to_string(),
    };
    run(
        r,
        "candidate-marketplace-add",
        &marketplace_add_argv(&source, None, &[]),
        home,
    )?;
    one_candidate_listed(r, home)?;
    run(
        r,
        "candidate-plugin-add",
        &["codex", "plugin", "add", PLUGIN_ID, "--json"],
        home,
    )?;
    let state = collect(r, home)?;
    let selected: Vec<&Plugin> = state
        .plugins
        .iter()
        .filter(|p| p.installed && p.enabled && p.plugin_id == PLUGIN_ID)
        .collect();
    let market = state.marketplaces.iter().find(|m| m.name == MARKETPLACE);
    let verified = match (selected.as_slice(), market) {
        ([plugin], Some(m)) => {
            !m.root.is_empty()
                && want.matches(&m.source_type, &m.source)
                && want.matches(&plugin.source_type, &plugin.marketplace_source)
        }
        _ => false,
    };
    let (true, Some(market)) = (verified, market) else {
        return Err(ConvergeError::new(
            "candidate-final-verify",
            format!("expected one enabled {PLUGIN_ID}"),
        ));
    };
    let version = selected[0].version.clone();
    if version.is_empty() {
        return Err(ConvergeError::new(
            "candidate-final-verify",
            format!("Codex added {PLUGIN_ID} but reports no version for it, so its cache cannot be checked; update Codex and run `fno config setup auto-wire` again"),
        ));
    }
    let cache = version_cache(home, &version);
    let root = Path::new(&market.root);
    let digest = payload_digest(&cache)?;
    let pinned = root_version(want, root)?;
    // A release root is sparse, so the cache is checked against the pin; the
    // dev root holds the plugin and is compared byte for byte.
    let agrees = match want {
        Want::Release(_) => pinned == version && manifest_version(&cache)? == version,
        Want::Local(_) => digest == payload_digest(root)?,
    };
    if !cache.is_dir() || !agrees {
        return Err(ConvergeError::new(
            "candidate-final-verify",
            "candidate cache payload differs from source",
        ));
    }
    Ok(Candidate { version, digest })
}

// --- freshness ---------------------------------------------------------------

/// The advisory plugin verdict `fno doctor` and the spawn gate read. It is
/// independent of CLI freshness. The dev channel compares the cache with the
/// local root its marker records; release reads the version its sparse
/// marketplace catalog pins and checks the cache against it.
pub fn inspect(r: Runner, home: &Path) -> Value {
    inspect_at(r, home, &running_release())
}

fn inspect_at(r: Runner, home: &Path, release: &str) -> Value {
    if let Ok(raw) = fs::read_to_string(receipt_path(home)) {
        let (detail, channel) = match serde_json::from_str::<Value>(&raw) {
            Ok(Value::Object(doc)) => {
                let detail = doc
                    .get("detail")
                    .and_then(Value::as_str)
                    .unwrap_or("rollback did not complete")
                    .to_string();
                let channel = match doc.get("channel").and_then(Value::as_str) {
                    Some("dev") => "dev",
                    _ => "release",
                };
                (detail, channel)
            }
            Ok(_) => ("rollback-failure: expected a JSON object".into(), "release"),
            Err(e) => (e.to_string(), "release"),
        };
        return json!({
            "status": "error",
            "issue": "rollback-failure",
            "detail": tail(&detail, OUTPUT_LIMIT),
            "remedy": remedy(channel),
        });
    }
    let marker = read_marker(home);
    let state = match collect(r, home) {
        Ok(state) => state,
        Err(e) => {
            return json!({
                "status": "unknown",
                "issue": "state-unreadable",
                "detail": tail(&e.to_string(), OUTPUT_LIMIT),
                "remedy": DEV_REMEDY,
            })
        }
    };
    let installed: Vec<&Plugin> = state
        .plugins
        .iter()
        .filter(|p| p.installed && owned_plugin(&p.plugin_id))
        .collect();
    let enabled: Vec<&Plugin> = installed.iter().copied().filter(|p| p.enabled).collect();
    let ids =
        |rows: &[&Plugin]| -> Vec<String> { rows.iter().map(|p| p.plugin_id.clone()).collect() };
    let owned_markets: Vec<&Marketplace> = state
        .marketplaces
        .iter()
        .filter(|m| owned_marketplace(&m.name))
        .collect();
    let marker_channel = |fallback: &str| -> String {
        marker
            .as_ref()
            .ok()
            .and_then(|m| m.get("channel").and_then(Value::as_str))
            .unwrap_or(fallback)
            .to_string()
    };
    if ids(&installed) == ["fno@footnote"] && owned_markets.len() <= 1 {
        let channel = marker_channel("release");
        return json!({
            "enabled_plugin_ids": ids(&enabled),
            "remedy": remedy(&channel),
            "status": "stale",
            "issue": "legacy-marketplace",
        });
    }
    let ambiguous = installed.len() > 1
        || enabled.len() > 1
        || installed.iter().any(|p| p.plugin_id != PLUGIN_ID)
        || owned_markets.len() > 1
        || owned_markets
            .iter()
            .any(|m| m.name == LEGACY_DEV_MARKETPLACE);
    if ambiguous {
        let channel = marker_channel("unknown");
        return json!({
            "channel": channel,
            "installed_plugin_ids": ids(&installed),
            "enabled_plugin_ids": ids(&enabled),
            "status": "conflict",
            "issue": "ambiguous-duplicate-state",
            "remedy": remedy(&channel),
        });
    }
    let marker = match marker {
        Ok(m) => m,
        Err(None) => {
            return json!({
                "status": "unknown",
                "issue": "desired-channel-missing",
                "remedy": DEV_REMEDY,
            })
        }
        Err(Some(e)) => {
            return json!({
                "status": "unknown",
                "issue": "state-unreadable",
                "detail": tail(&e.to_string(), OUTPUT_LIMIT),
                "remedy": DEV_REMEDY,
            })
        }
    };
    let channel = text(&marker, "channel");
    let source = text(&marker, "source");
    let mut base = json!({
        "channel": channel,
        "marketplace": MARKETPLACE,
        "marketplace_source": source,
        "installed_plugin_ids": ids(&installed),
        "enabled_plugin_ids": ids(&enabled),
        "remedy": remedy(&channel),
    });
    let verdict = |base: &mut Value, status: &str, issue: &str, extra: Value| -> Value {
        let row = base.as_object_mut().expect("verdict base is an object");
        if let Value::Object(fields) = extra {
            row.extend(fields);
        }
        row.insert("status".into(), status.into());
        row.insert("issue".into(), issue.into());
        base.clone()
    };
    let Some(selected) = enabled.first() else {
        return verdict(&mut base, "missing", "plugin-missing", json!({}));
    };
    if selected.plugin_id != PLUGIN_ID || selected.marketplace_name != MARKETPLACE {
        return verdict(&mut base, "wrong-channel", "wrong-channel", json!({}));
    }
    let local = expand(&source);
    let release_dir = release_root(home);
    let want = if channel == "release" {
        Want::Release(&release_dir)
    } else {
        Want::Local(&local)
    };
    let market = state.marketplaces.iter().find(|m| m.name == MARKETPLACE);
    if !want.matches(&selected.source_type, &selected.marketplace_source)
        || !market.is_some_and(|m| want.matches(&m.source_type, &m.source))
    {
        return verdict(&mut base, "stale", "wrong-marketplace-source", json!({}));
    }
    let canonical = match market {
        Some(m) if channel == "release" && !m.root.is_empty() => PathBuf::from(&m.root),
        _ => local.clone(),
    };
    let source_version = match root_version(want, &canonical) {
        Ok(v) => v,
        Err(e) => {
            let extra = json!({"detail": e.to_string()});
            return verdict(&mut base, "unknown", "source-unreadable", extra);
        }
    };
    // Every verdict past this point carries both versions.
    let versions = json!({"source_version": source_version, "cache_version": selected.version});
    if let (Some(row), Value::Object(fields)) = (base.as_object_mut(), versions) {
        row.extend(fields);
    }
    if source_version != selected.version {
        return verdict(&mut base, "stale", "version-mismatch", json!({}));
    }
    if channel == "release" && source_version != release {
        let extra = json!({"release": release});
        return verdict(&mut base, "stale", "release-mismatch", extra);
    }
    let cache = version_cache(home, &selected.version);
    if !cache.is_dir() {
        return verdict(&mut base, "missing", "cache-missing", json!({}));
    }
    let unreadable = |base: &mut Value, e: ConvergeError| {
        verdict(
            base,
            "unknown",
            "digest-unreadable",
            json!({"detail": e.to_string()}),
        )
    };
    let digests = if channel == "release" {
        // A release root is sparse: the cache is read against the pinned version.
        match (manifest_version(&cache), payload_digest(&cache)) {
            (Ok(v), Ok(cache_digest)) if v == source_version => {
                json!({"cache_digest": cache_digest})
            }
            (Ok(_), Ok(cache_digest)) => {
                return verdict(
                    &mut base,
                    "stale",
                    "payload-drift",
                    json!({"cache_digest": cache_digest}),
                )
            }
            (Err(e), _) | (_, Err(e)) => return unreadable(&mut base, e),
        }
    } else {
        match (payload_digest(&canonical), payload_digest(&cache)) {
            (Ok(s), Ok(c)) if s == c => json!({"source_digest": s, "cache_digest": c}),
            (Ok(s), Ok(c)) => {
                return verdict(
                    &mut base,
                    "stale",
                    "payload-drift",
                    json!({"source_digest": s, "cache_digest": c}),
                )
            }
            (Err(e), _) | (_, Err(e)) => return unreadable(&mut base, e),
        }
    };
    let mut fresh = verdict(&mut base, "fresh", "", digests);
    fresh["issue"] = Value::Null;
    fresh
}

/// The validated marker, `Err(None)` when absent, `Err(Some)` when unusable.
fn read_marker(home: &Path) -> Result<Map<String, Value>, Option<ConvergeError>> {
    const STAGE: &str = "desired-channel-marker";
    let raw = match fs::read_to_string(marker_path(home)) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(None),
        Err(e) => return Err(Some(ConvergeError::new(STAGE, e.to_string()))),
    };
    let doc: Value =
        serde_json::from_str(&raw).map_err(|e| Some(ConvergeError::new(STAGE, e.to_string())))?;
    let marker = object(&doc, STAGE).map_err(Some)?.clone();
    let channel = text(&marker, "channel");
    if channel != "release" && channel != "dev" {
        return Err(Some(ConvergeError::new(
            STAGE,
            "missing or unsupported channel",
        )));
    }
    let source = text(&marker, "source");
    // A release marker names fno's own catalog, or the git source an older
    // install wrote.
    let source_ok = if channel == "release" {
        same_release_source("git", &source)
            || same_local_source("local", &source, &release_root(home))
    } else {
        !source.is_empty()
    };
    if text(&marker, "marketplace") != MARKETPLACE || !source_ok {
        return Err(Some(ConvergeError::new(
            STAGE,
            "channel contract does not match marker",
        )));
    }
    Ok(marker)
}

// --- converge ----------------------------------------------------------------

/// Holds SIGINT, SIGTERM and SIGHUP pending while the live install is mid
/// switch. An interrupt then lands after the commit or the rollback, never
/// between a removal and its restore. The plugin-install door runs on the
/// client's main thread, so this thread's mask is the one that receives them.
struct DeferSignals(libc::sigset_t);

impl DeferSignals {
    fn hold() -> DeferSignals {
        // SAFETY: both sets are initialised by sigemptyset before use, and
        // pthread_sigmask only reads `set` and writes `previous`.
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            let mut previous: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigemptyset(&mut previous);
            for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                libc::sigaddset(&mut set, signal);
            }
            libc::pthread_sigmask(libc::SIG_BLOCK, &set, &mut previous);
            DeferSignals(previous)
        }
    }
}

impl Drop for DeferSignals {
    fn drop(&mut self) {
        // SAFETY: restores the mask `hold` saved; a pending signal is
        // delivered here, after the install is whole again.
        unsafe {
            libc::pthread_sigmask(libc::SIG_SETMASK, &self.0, std::ptr::null_mut());
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Converged {
    pub channel: String,
    pub action: &'static str,
    pub plugin_id: String,
    pub version: String,
}

pub struct Request<'a> {
    /// `release` or `dev`.
    pub channel: &'a str,
    /// Remove and re-add even when the install already matches.
    pub refresh: bool,
    /// The dev channel's local root; release ignores it.
    pub source: Option<&'a Path>,
    pub validate_candidate: bool,
}

pub fn converge(r: Runner, home: &Path, req: &Request) -> Result<Converged, ConvergeError> {
    converge_at(r, home, req, &running_release())
}

fn converge_at(
    r: Runner,
    home: &Path,
    req: &Request,
    release: &str,
) -> Result<Converged, ConvergeError> {
    let release_dir = release_root(home);
    let (version, mut market_source, local) = match (req.channel, req.source) {
        ("release", _) => (String::new(), String::new(), None),
        ("dev", Some(source)) => {
            let version = manifest_version(source)?;
            let root = resolved(source);
            (version, root.display().to_string(), Some(root))
        }
        ("dev", None) => {
            return Err(ConvergeError::new(
                "channel",
                "the dev channel needs a source",
            ))
        }
        (other, _) => {
            return Err(ConvergeError::new(
                "channel",
                format!("unsupported channel: {other}"),
            ))
        }
    };
    let owned = owned_dir(home);
    fs::create_dir_all(&owned)
        .and_then(|()| match &local {
            Some(_) => Ok(()),
            None => fs::create_dir_all(&release_dir),
        })
        .map_err(|e| ConvergeError::new("convergence-lock", e.to_string()))?;
    let release_dir = resolved(&release_dir);
    let want = match &local {
        Some(root) => Want::Local(root),
        None => {
            market_source = release_dir.display().to_string();
            Want::Release(&release_dir)
        }
    };
    let _lock = crate::chokepoint::take(
        &crate::chokepoint::CODEX_CONVERGE,
        &owned.join("plugin-channel.lock"),
    )
    .map_err(|e| ConvergeError::new("convergence-lock", e.to_string()))?;

    let state = collect(r, home)?;
    let snapshot = Snapshot {
        marker: read_optional(&marker_path(home), "desired-channel-marker")?,
        receipt: read_optional(&receipt_path(home), "rollback-receipt-snapshot")?,
        catalog: read_optional(&release_dir.join(CATALOG_PATH), "release-catalog-snapshot")?,
        config: read_owned_config(home)?,
        cache_names: OWNED_MARKETPLACES
            .into_iter()
            .filter(|n| cache_dir(home, n).is_dir())
            .collect(),
        state,
    };
    let state = &snapshot.state;
    let selected = state.plugins.iter().find(|p| p.plugin_id == PLUGIN_ID);
    let footnote_plugins: Vec<&Plugin> = state
        .plugins
        .iter()
        .filter(|p| p.installed && owned_plugin(&p.plugin_id))
        .collect();
    let keyed = |m: &Marketplace| config_key(m, &snapshot.config.marketplaces);
    let market = state
        .marketplaces
        .iter()
        .find(|m| m.name == MARKETPLACE && keyed(m) == MARKETPLACE);
    let marker: Option<Map<String, Value>> = snapshot
        .marker
        .as_deref()
        .and_then(|b| serde_json::from_slice::<Value>(b).ok())
        .and_then(|v| v.as_object().cloned());
    let market_ok = market.is_some_and(|m| want.matches(&m.source_type, &m.source));
    let pin_ok = local.is_some()
        || (catalog_version(&release_dir).is_ok_and(|v| v == release)
            && catalog_has_sha(&release_dir));
    let mut legacy_markets: Vec<String> = state
        .marketplaces
        .iter()
        .filter(|m| owned_marketplace(&m.name))
        .map(keyed)
        .chain(snapshot.config.marketplaces.keys().cloned())
        .filter(|key| LEGACY_MARKETPLACES.contains(&key.as_str()))
        .collect();
    legacy_markets.sort();
    legacy_markets.dedup();
    let selected_ok = selected.is_some_and(|p| {
        p.installed
            && p.enabled
            && !p.version.is_empty()
            && p.marketplace_name == MARKETPLACE
            && want.matches(&p.source_type, &p.marketplace_source)
    });
    let only_selected = footnote_plugins.len() == 1
        && footnote_plugins[0].plugin_id == PLUGIN_ID
        && legacy_markets.is_empty();
    let marker_matches = marker.as_ref().is_some_and(|m| {
        text(m, "channel") == req.channel
            && text(m, "marketplace") == MARKETPLACE
            && text(m, "source") == market_source
            && text(m, "ref").is_empty()
            && !text(m, "payload_digest").is_empty()
    });
    let legacy_cache = LEGACY_MARKETPLACES
        .iter()
        .any(|n| cache_dir(home, n).exists() || cache_dir(home, n).is_symlink());
    if market_ok
        && pin_ok
        && selected_ok
        && only_selected
        && !req.refresh
        && marker_matches
        && !legacy_cache
        && snapshot.receipt.is_none()
    {
        // The live state already matches the marker, so candidate validation
        // could only fail an already-converged host (offline, version drift).
        let plugin = selected.expect("selected_ok implies a selected plugin");
        return Ok(Converged {
            channel: req.channel.into(),
            action: "no-op",
            plugin_id: plugin.plugin_id.clone(),
            version: plugin.version.clone(),
        });
    }
    // Only a release install reads the tag; a dev candidate ignores it.
    let sha = match &local {
        Some(_) => String::new(),
        None => release_sha(r, home, release)?,
    };
    let candidate = if req.validate_candidate {
        Some(validate_candidate(r, local.as_deref(), release, &sha)?)
    } else {
        None
    };
    let needs_install = selected.is_none() || req.refresh || !selected_ok || !market_ok || !pin_ok;
    let _deferred = DeferSignals::hold();
    let mut changed = false;
    let mut quarantines: Vec<Quarantine> = Vec::new();
    let mut transaction = || -> Res<Converged> {
        if let (Some(root), Some(c)) = (&local, &candidate) {
            if manifest_version(root)? != c.version || payload_digest(root)? != c.digest {
                return Err(ConvergeError::new(
                    "candidate-recheck",
                    "dev source changed after candidate validation",
                ));
            }
        }
        if snapshot.receipt.is_some() {
            changed = true;
            restore_bytes(&receipt_path(home), None, "rollback-receipt-clear")?;
        }
        for name in LEGACY_MARKETPLACES {
            if let Some(q) = quarantine_cache(home, name)? {
                changed = true;
                quarantines.push(q);
            }
        }
        if needs_install {
            if let Some(q) = copy_quarantine_cache(home, MARKETPLACE)? {
                changed = true;
                quarantines.push(q);
            }
        }
        // Legacy identities go first, the selected one last.
        let mut removals = footnote_plugins.clone();
        removals.sort_by_key(|p| p.plugin_id == PLUGIN_ID);
        for plugin in removals {
            // When the marketplace source is already right, `codex plugin
            // add` alone replaces an installed copy in place (two renames,
            // measured), so skipping the remove here keeps the live folder
            // continuously present through a refresh or a selected-plugin
            // repair. Only a wrong marketplace source needs the plugin torn
            // down with it.
            let keep = plugin.plugin_id == PLUGIN_ID && market_ok;
            if keep {
                continue;
            }
            changed = true;
            let argv = [
                "codex",
                "plugin",
                "remove",
                plugin.plugin_id.as_str(),
                "--json",
            ];
            run(r, "plugin-remove", &argv, home)?;
        }
        for legacy in &legacy_markets {
            changed = true;
            let argv = [
                "codex",
                "plugin",
                "marketplace",
                "remove",
                legacy.as_str(),
                "--json",
            ];
            run(r, "legacy-marketplace-remove", &argv, home)?;
        }
        if needs_install {
            if local.is_none() {
                changed = true;
                write_release_catalog(&release_dir, release, &sha)?;
            }
            if market.is_some() && !market_ok {
                changed = true;
                let argv = [
                    "codex",
                    "plugin",
                    "marketplace",
                    "remove",
                    MARKETPLACE,
                    "--json",
                ];
                run(r, "marketplace-remove", &argv, home)?;
            }
            if !market_ok {
                changed = true;
                run(
                    r,
                    "marketplace-add",
                    &marketplace_add_argv(&market_source, None, &[]),
                    home,
                )?;
            }
            changed = true;
            run(
                r,
                "plugin-add",
                &["codex", "plugin", "add", PLUGIN_ID, "--json"],
                home,
            )?;
        }
        let last = collect(r, home)?;
        let installed: Vec<&Plugin> = last
            .plugins
            .iter()
            .filter(|p| p.installed && owned_plugin(&p.plugin_id))
            .collect();
        let enabled: Vec<&Plugin> = installed.iter().copied().filter(|p| p.enabled).collect();
        let markets: Vec<&Marketplace> = last
            .marketplaces
            .iter()
            .filter(|m| owned_marketplace(&m.name))
            .collect();
        let one = match (installed.as_slice(), enabled.as_slice(), markets.as_slice()) {
            ([_], [p], [m]) => Some((*p, *m)).filter(|(p, m)| {
                p.plugin_id == PLUGIN_ID
                    && p.marketplace_name == MARKETPLACE
                    && !p.version.is_empty()
                    && want.matches(&p.source_type, &p.marketplace_source)
                    && m.name == MARKETPLACE
                    && want.matches(&m.source_type, &m.source)
            }),
            _ => None,
        };
        let Some((plugin, final_market)) = one else {
            // Name every row with its source: a bare id list read
            // `enabled=fno@fno` while the plugin's marketplace source was the
            // part that differed.
            let plugins = |rows: &[&Plugin]| -> String {
                let rows: Vec<String> = rows
                    .iter()
                    .map(|p| {
                        let (t, s) = normalized_source(&p.source_type, &p.marketplace_source);
                        format!("{}({t}:{s})", p.plugin_id)
                    })
                    .collect();
                format!("[{}]", rows.join(", "))
            };
            let markets: Vec<String> = markets
                .iter()
                .map(|m| {
                    let (t, s) = normalized_source(&m.source_type, &m.source);
                    format!("{}({t}:{s})", m.name)
                })
                .collect();
            return Err(ConvergeError::new(
                "final-verify",
                format!(
                    "expected one {PLUGIN_ID} from {market_source}; installed={}; enabled={}; marketplaces=[{}]",
                    plugins(&installed),
                    plugins(&enabled),
                    markets.join(", ")
                ),
            ));
        };
        let mut staged = String::new();
        if candidate.is_some() || req.refresh {
            let root = local
                .clone()
                .unwrap_or_else(|| PathBuf::from(&final_market.root));
            let final_version = root_version(want, &root)?;
            let cache = version_cache(home, &plugin.version);
            if !cache.is_dir() {
                return Err(ConvergeError::new(
                    "final-verify",
                    format!("cache missing after refresh: {}", cache.display()),
                ));
            }
            if plugin.version != final_version {
                return Err(ConvergeError::new(
                    "final-verify",
                    format!(
                        "refreshed version {} != source {final_version}",
                        plugin.version
                    ),
                ));
            }
            let digest = payload_digest(&cache)?;
            let cache_agrees = match want {
                Want::Release(_) => manifest_version(&cache)? == final_version,
                Want::Local(_) => digest == payload_digest(&root)?,
            };
            if !cache_agrees {
                return Err(ConvergeError::new(
                    "final-verify",
                    "cache payload differs after refresh",
                ));
            }
            if candidate
                .as_ref()
                .is_some_and(|c| final_version != c.version || digest != c.digest)
            {
                return Err(ConvergeError::new(
                    "final-verify",
                    "live payload differs from validated candidate",
                ));
            }
            staged = digest;
        }
        changed = true;
        write_marker(home, req.channel, &market_source, &staged)?;
        let written = read_marker(home).map_err(|e| {
            e.unwrap_or_else(|| {
                ConvergeError::new("desired-channel-marker", "marker missing after write")
            })
        })?;
        let readback = (
            text(&written, "channel"),
            text(&written, "source"),
            text(&written, "ref"),
        );
        if readback
            != (
                req.channel.to_string(),
                market_source.clone(),
                String::new(),
            )
        {
            return Err(ConvergeError::new(
                "desired-channel-marker",
                "marker readback differs after write",
            ));
        }
        for q in &quarantines {
            let _ = fs::remove_dir_all(&q.quarantine);
        }
        let action = if req.refresh {
            "refreshed"
        } else if selected.is_none() {
            "installed"
        } else {
            "repaired"
        };
        let version = if plugin.version.is_empty() {
            version.clone()
        } else {
            plugin.version.clone()
        };
        Ok(Converged {
            channel: req.channel.into(),
            action,
            plugin_id: plugin.plugin_id.clone(),
            version,
        })
    };
    let outcome = transaction();
    let original = match outcome {
        Ok(done) => return Ok(done),
        Err(e) => e,
    };
    if !changed {
        return Err(original);
    }
    if let Err(rollback) = restore_snapshot(r, home, &snapshot, &quarantines) {
        let mut detail = format!("{original}; rollback failed: {rollback}");
        if let Err(receipt) = write_rollback_receipt(home, &original, &detail, req.channel) {
            detail.push_str(&format!("; receipt failed: {receipt}"));
        }
        return Err(ConvergeError::new("rollback-failure", detail));
    }
    Err(original)
}

// --- the arm -----------------------------------------------------------------

pub fn codex_home() -> PathBuf {
    match std::env::var_os("CODEX_HOME") {
        Some(dir) if !dir.is_empty() => expand(&dir.to_string_lossy()),
        _ => crate::paths::dirs_home().join(".codex"),
    }
}

/// `plugin-install codex --status`: the freshness verdict as one JSON line.
pub fn run_status() -> i32 {
    println!("{}", inspect(&mut codex_runner, &codex_home()));
    0
}

/// `plugin-install codex --release`: setup's wiring. A dev-channel install and
/// a fresh install whose bytes are the ones fno staged only get their hook
/// trust refreshed; anything else converges onto release.
/// `--json` prints `{status, note}` for the auto-wire receipt, and there a
/// refused hook trust rides the note: the plugin itself is installed.
pub fn run_release(json: bool) -> i32 {
    let home = codex_home();
    let runner: Runner = &mut codex_runner;
    let report = |status: &str, note: String| {
        if json {
            println!("{}", json!({"status": status, "note": note}));
        } else {
            println!(
                "plugin install codex: {status}{}",
                if note.is_empty() {
                    String::new()
                } else {
                    format!(" ({note})")
                }
            );
        }
    };
    // Refresh hook trust, then report the install with what trust found.
    let settle = |status: &str, note: String| -> i32 {
        let trust = crate::codex_hook_trust::trust(&home);
        let Some(refused) = trust.failure() else {
            report(status, note);
            return 0;
        };
        eprintln!("plugin install codex: {refused}");
        let sep = if note.is_empty() { "" } else { "; " };
        report(status, format!("{note}{sep}{refused}"));
        i32::from(!json)
    };
    let verdict = inspect(runner, &home);
    let status = verdict.pointer("/status").and_then(Value::as_str);
    let fresh = status == Some("fresh");
    let staged = fresh
        && verdict
            .pointer("/cache_version")
            .and_then(Value::as_str)
            .is_some_and(|v| unstaged_reason(&home, &version_cache(&home, v)).is_none());
    if staged {
        return settle("already-installed", String::new());
    }
    // A developer's checkout install is theirs to refresh; wiring never
    // moves it off the dev channel.
    if verdict["channel"] == "dev" {
        return settle(
            "already-installed",
            format!("dev channel kept; refresh with `{DEV_REMEDY}`"),
        );
    }
    let req = Request {
        channel: "release",
        // A stale install keeps its marketplace, so only a refresh moves it.
        // So does a fresh version whose bytes are not the staged ones.
        refresh: fresh || status == Some("stale"),
        source: None,
        validate_candidate: true,
    };
    match converge(runner, &home, &req) {
        Ok(done) => {
            let status = if done.action == "no-op" {
                "already-installed"
            } else {
                "installed"
            };
            settle(
                status,
                format!(
                    "{} {}; start a new Codex session",
                    done.plugin_id, done.version
                ),
            )
        }
        Err(e) => {
            let line = door_failure(&e, RELEASE_REMEDY);
            if json {
                report("failed", line.clone());
            }
            eprintln!("plugin install codex FAILED: {line}");
            1
        }
    }
}

/// The dev install: converge onto the built stage, then refresh hook trust.
/// The second value is a refused trust. The plugin is installed then, but
/// Codex runs none of its hooks, so the caller finishes and still fails.
pub fn run_dev(stage: &Path, force: bool) -> Result<(String, Option<String>), String> {
    let home = codex_home();
    let req = Request {
        channel: "dev",
        refresh: force,
        source: Some(stage),
        validate_candidate: true,
    };
    let done = converge(&mut codex_runner, &home, &req)
        .map_err(|e| format!("codex arm: {}", door_failure(&e, DEV_REMEDY)))?;
    let trust = crate::codex_hook_trust::trust(&home);
    Ok((
        format!(
            "converged {} {} (action={})",
            done.plugin_id, done.version, done.action
        ),
        trust.failure(),
    ))
}

#[cfg(test)]
#[path = "codex_converge_tests.rs"]
mod tests;
