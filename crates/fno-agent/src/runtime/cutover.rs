//! `fno agent audit incident cutover save|restore`: move the fleet's durable state
//! to another machine without losing the backlog, event provenance or
//! history.
//!
//! `save` quiesces every fno writer on this machine, then snapshots every
//! SQLite store under the state root into a bundle: arm the fleet incident
//! (all scopes), wait until no registry row is mid-reply, stop the daemon,
//! then copy each store through the SQLite backup API and compare integrity
//! and per-table row counts between the live file and the copy. The receipt
//! names each store, its backup path and its counts. The incident stays
//! armed: until a shared store exists the source is read-only, and a daemon
//! that starts again reads the armed record and holds its sweeps.
//!
//! `restore` runs on the target. It verifies every backup against the
//! manifest BEFORE it touches the target, moves each existing store aside
//! (never deletes it), and installs the verified copies.
//!
//! State keys on absolute paths. A bundle saved under another home restores
//! when its state root sits at the same place under each home: `restore`
//! renames the path-slug entries under the root, installs each store at its
//! remapped path, and rewrites source-home text in each store copy. Plain
//! files keep their text, so the source home must resolve to the target home
//! here (a symlink). The receipt prints the one rsync line that carries them.
//!
//! Reached as an argument of `fleet-incident` (law d-fe66560a allows no new
//! client action): `fno agent audit incident cutover save|restore`.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::config::DbConfig;
use rusqlite::functions::FunctionFlags;
use rusqlite::types::{Value, ValueRef};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use crate::paths::AgentsHome;
use crate::state_layout_sqlite::table_counts;
use crate::AgentStatus;

const MANIFEST: &str = "manifest.json";
const MANIFEST_VERSION: u32 = 1;
const SQLITE_MAGIC: &[u8] = b"SQLite format 3\0";
const STORE_EXTS: [&str; 3] = ["db", "sqlite", "sqlite3"];
/// Directories the store walk never enters: the rebuildable cargo cache
/// (3 GB on the measured machine) and the bundles themselves.
const SKIP_DIRS: [&str; 3] = ["cargo-build", "cache/cargo-build", "cutover"];
/// The rename walk also skips the git checkouts: their names never key on a
/// path, and they hold most of the root's files.
const RENAME_SKIP_DIRS: [&str; 4] = ["cargo-build", "cache/cargo-build", "cutover", "worktrees"];
const REMAP_FN: &str = "fno_cutover_remap";
const DEFAULT_IDLE_SECS: u64 = 600;
const IDLE_POLL: Duration = Duration::from_secs(2);
const COPY_PAGES_PER_STEP: i32 = 256;
const COPY_PAUSE: Duration = Duration::from_millis(25);

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    version: u32,
    created_at: String,
    user: String,
    /// `$HOME` at save. Absent in a bundle saved before the home remap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    home: Option<String>,
    state_root: String,
    incident_generation: u64,
    stores: Vec<StoreEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoreEntry {
    /// Path under the state root, `/`-separated.
    rel: String,
    tables: BTreeMap<String, i64>,
}

impl StoreEntry {
    fn rows(&self) -> i64 {
        self.tables.values().sum()
    }
}

fn usage() {
    println!(
        "usage: fno agent audit incident cutover save [--out <dir>] [--idle-timeout <secs>] [--ignore <agent>]... | restore <bundle>"
    );
}

/// Binary entry for the `cutover` argument of `fleet-incident`.
pub async fn run_cutover(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("save") => save(&args[1..]).await,
        Some("restore") => restore(&args[1..]),
        Some("-h" | "--help" | "help") => {
            usage();
            0
        }
        _ => {
            usage();
            2
        }
    }
}

struct SaveArgs {
    out: Option<PathBuf>,
    idle_secs: u64,
    ignore: Vec<String>,
}

fn parse_save(args: &[String]) -> Result<SaveArgs, String> {
    let mut parsed = SaveArgs {
        out: None,
        idle_secs: DEFAULT_IDLE_SECS,
        ignore: Vec::new(),
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match flag.as_str() {
            "--out" => parsed.out = Some(PathBuf::from(value("--out")?)),
            "--idle-timeout" => {
                parsed.idle_secs = value("--idle-timeout")?
                    .parse()
                    .map_err(|_| "--idle-timeout takes whole seconds".to_string())?
            }
            "--ignore" => parsed.ignore.push(value("--ignore")?),
            other => return Err(format!("unrecognized argument {other:?}")),
        }
    }
    Ok(parsed)
}

async fn save(args: &[String]) -> i32 {
    let parsed = match parse_save(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("cutover: {e}");
            usage();
            return 2;
        }
    };
    let home = AgentsHome::from_env();
    let root = crate::scratch::fno_state_root();
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S").to_string();
    let out = parsed
        .out
        .clone()
        .unwrap_or_else(|| root.join("cutover").join(&stamp));
    let out = std::path::absolute(&out).unwrap_or(out);
    if out.exists() && std::fs::read_dir(&out).is_ok_and(|mut d| d.next().is_some()) {
        eprintln!(
            "cutover: {} exists and is not empty; pick a new --out",
            out.display()
        );
        return 1;
    }

    // 1. Arm the incident, all scopes. Left armed on every exit below: a
    //    refused cutover is still a quiet machine until an operator clears it.
    let record = match crate::fleet_incident::write_transition_with_metadata(
        &crate::fleet_incident::fleet_stop_path(&home),
        "stopped",
        Some("fleet cutover: quiescing writers to snapshot the stores"),
        Some("cutover"),
        crate::fleet_incident::SCOPES
            .iter()
            .map(|s| s.to_string())
            .collect(),
        Default::default(),
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("cutover refused: cannot arm the fleet incident: {e}");
            return 1;
        }
    };
    println!(
        "cutover: incident stopped (generation {}), spawns tests merges loops held",
        record.generation
    );
    if let Ok(outcome) = crate::test_hold::reconcile(&home) {
        if let Some(line) = outcome.line() {
            println!("cutover: {line}");
        }
    }

    // 2. Wait for every session to go idle. Idle means no tool calls, so no
    //    hook writes. A timeout refuses; the incident stays armed.
    match wait_idle(&home, &parsed.ignore, Duration::from_secs(parsed.idle_secs)).await {
        Ok(checked) => println!("cutover: {checked} registry rows idle"),
        Err(why) => {
            eprintln!("cutover refused: {why}");
            eprintln!(
                "the incident stays armed; rerun save, or `fno agent audit incident clear` to resume"
            );
            return 1;
        }
    }

    // 3. Stop the daemon.
    match crate::client::stop_daemon(&home).await {
        Ok(crate::client::DaemonStop::WasDown) => println!("cutover: daemon already down"),
        Ok(crate::client::DaemonStop::Exited { pid }) => {
            println!("cutover: daemon stopped (pid {pid})")
        }
        Ok(crate::client::DaemonStop::Escalated { pid }) => {
            println!("cutover: daemon stopped (pid {pid}, SIGKILL after the grace)")
        }
        Err(e) => {
            eprintln!("cutover refused: the daemon would not stop: {e}");
            return 1;
        }
    }

    // 4. Snapshot.
    let home_dir = std::env::var("HOME").unwrap_or_default();
    let manifest = match snapshot(&root, &out, record.generation, Path::new(&home_dir)) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("cutover refused: {e}");
            return 1;
        }
    };

    // A daemon that rebound during the copy wrote beside it; say so rather
    // than hand over a snapshot that may be stale.
    if !crate::client::daemon_lock_is_free(&home) {
        eprintln!(
            "cutover refused: a daemon holds the supervisor lock again; the bundle at {} may be stale. Stop it and rerun save.",
            out.display()
        );
        return 1;
    }
    print_save_receipt(&root, &out, &manifest);
    0
}

/// Poll the registry until no row is `Spawning`, `Busy` or `Restarting`.
/// `Ok(rows checked)` when idle; `Err(reason)` at the deadline. An unreadable
/// registry is a refusal: idle cannot be shown.
async fn wait_idle(home: &AgentsHome, ignore: &[String], bound: Duration) -> Result<usize, String> {
    let start = Instant::now();
    loop {
        let registry = crate::state::load_registry(&home.registry_json())
            .map_err(|e| format!("the registry is unreadable, so idle cannot be shown: {e}"))?;
        let busy: Vec<String> = registry
            .entries
            .iter()
            .filter(|row| !ignore.contains(&row.name))
            .filter(|row| {
                matches!(
                    row.status,
                    AgentStatus::Spawning | AgentStatus::Busy | AgentStatus::Restarting
                )
            })
            .map(|row| row.name.clone())
            .collect();
        if busy.is_empty() {
            return Ok(registry.entries.len());
        }
        if start.elapsed() >= bound {
            return Err(format!(
                "still mid-reply after {}s: {}",
                bound.as_secs(),
                busy.join(", ")
            ));
        }
        tokio::time::sleep(IDLE_POLL).await;
    }
}

/// Every non-empty SQLite file under `root` (relative paths, sorted),
/// found by header magic as well as extension, never through a symlink.
/// The `bundle` directory is skipped so a bundle inside the root is never
/// bundled again.
fn discover_stores(root: &Path, bundle: &Path) -> Vec<PathBuf> {
    fn walk(root: &Path, bundle: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in read.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                let skip = path
                    .strip_prefix(root)
                    .ok()
                    .and_then(Path::to_str)
                    .is_some_and(|relative| SKIP_DIRS.contains(&relative));
                if !skip && path != bundle {
                    walk(root, bundle, &path, out);
                }
            } else if kind.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| STORE_EXTS.contains(&e))
                && has_sqlite_magic(&path)
            {
                if let Ok(rel) = path.strip_prefix(root) {
                    out.push(rel.to_path_buf());
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(root, bundle, root, &mut out);
    out.sort();
    out
}

fn has_sqlite_magic(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 16];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok()
        && head == SQLITE_MAGIC
}

fn rel_string(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Copy every store under `root` into `out/stores/`, verify each copy against
/// its source, and write the manifest. Any divergence refuses the whole save.
fn snapshot(root: &Path, out: &Path, generation: u64, home: &Path) -> Result<Manifest, String> {
    let mut stores = Vec::new();
    for rel in discover_stores(root, out) {
        let dst = out.join("stores").join(&rel);
        let tables = backup_verified(&root.join(&rel), &dst)
            .map_err(|e| format!("{}: {e}", rel.display()))?;
        stores.push(StoreEntry {
            rel: rel_string(&rel),
            tables,
        });
    }
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        user: std::env::var("USER").unwrap_or_default(),
        home: Some(home.to_string_lossy().into_owned()),
        state_root: root.to_string_lossy().into_owned(),
        incident_generation: generation,
        stores,
    };
    let body = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    std::fs::write(out.join(MANIFEST), body).map_err(|e| format!("manifest: {e}"))?;
    Ok(manifest)
}

/// SQLite online backup `src` -> `dst`, then integrity check and row-count
/// equality. Returns the per-table counts of the copy.
fn backup_verified(src: &Path, dst: &Path) -> Result<BTreeMap<String, i64>, String> {
    if let Some(dir) = dst.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let source = Connection::open_with_flags(
        src,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("cannot open the store: {e}"))?;
    source
        .busy_timeout(Duration::from_secs(30))
        .map_err(|e| e.to_string())?;
    let mut copy = Connection::open(dst).map_err(|e| format!("cannot create the copy: {e}"))?;
    rusqlite::backup::Backup::new(&source, &mut copy)
        .and_then(|b| b.run_to_completion(COPY_PAGES_PER_STEP, COPY_PAUSE, None))
        .map_err(|e| format!("backup failed: {e}"))?;
    let want = table_counts(&source)?;
    let got = verify_copy(&copy)?;
    if want != got {
        return Err(format!(
            "row counts diverge between the store and its copy: {want:?} vs {got:?}"
        ));
    }
    Ok(got)
}

/// Integrity check plus per-table counts of an opened copy.
fn verify_copy(conn: &Connection) -> Result<BTreeMap<String, i64>, String> {
    let integrity: String = conn
        .query_row("PRAGMA integrity_check;", [], |r| r.get(0))
        .map_err(|e| format!("integrity check failed: {e}"))?;
    if integrity != "ok" {
        return Err(format!("integrity_check read {integrity}"));
    }
    table_counts(conn)
}

fn print_save_receipt(root: &Path, out: &Path, manifest: &Manifest) {
    println!("cutover: bundle {}", out.display());
    println!("{:<44} {:>10} {:>7}  backup", "store", "rows", "tables");
    for s in &manifest.stores {
        println!(
            "{:<44} {:>10} {:>7}  {}",
            s.rel,
            s.rows(),
            s.tables.len(),
            out.join("stores").join(&s.rel).display()
        );
    }
    println!();
    println!("The source is read-only now: the incident stays armed and the daemon is down.");
    println!(
        "On the target (state root at the same place under its home; another home remaps {}):",
        manifest.home.as_deref().unwrap_or("?")
    );
    println!(
        "  rsync -a --exclude '/cargo-build/' --exclude '/cache/cargo-build/' {}/ <target>:<target state root>/",
        root.display()
    );
    println!(
        "  fno agent audit incident cutover restore {}",
        out.display()
    );
    println!("  fno restart");
    println!("  fno agent audit incident clear --reason 'cutover complete'");
    println!("  fno mux workspace restore");
}

fn restore(args: &[String]) -> i32 {
    let [bundle] = args else {
        usage();
        return 2;
    };
    let bundle = Path::new(bundle);
    let root = crate::scratch::fno_state_root();
    let home = AgentsHome::from_env();
    if !crate::client::daemon_lock_is_free(&home) {
        eprintln!("cutover restore refused: a daemon is running here; stop it first (`fno restart` starts one after the restore)");
        return 1;
    }
    let target_home = std::env::var("HOME").unwrap_or_default();
    match restore_stores(&root, bundle, Path::new(&target_home)) {
        Ok(done) => {
            println!(
                "cutover: restored {} stores from {}",
                done.stores.len(),
                bundle.display()
            );
            if let Some(remap) = &done.remap {
                println!(
                    "cutover: remapped {} -> {}: {} entries renamed under the root, {} store rows rewritten",
                    remap.from, remap.to, done.renamed, done.rewritten
                );
            }
            for (rel, count) in &done.stores {
                println!("  {rel}: {count} rows verified");
            }
            println!("Next: `fno restart`, then `fno agent audit incident clear --reason 'cutover complete'`, then `fno mux workspace restore`.");
            0
        }
        Err(e) => {
            eprintln!("cutover restore refused: {e}");
            1
        }
    }
}

/// What a restore did: `(rel, rows)` per installed store at its target path,
/// plus the home remap it applied, if any.
#[derive(Debug)]
struct Restored {
    stores: Vec<(String, i64)>,
    remap: Option<Remap>,
    renamed: usize,
    rewritten: usize,
}

/// The ways the home remap refuses or fails.
#[derive(Debug, thiserror::Error)]
enum RemapError {
    #[error("state keys on absolute paths: the bundle's state root is {saved} and this machine's is {here}{hint}")]
    ForeignRoot {
        saved: String,
        here: String,
        hint: &'static str,
    },
    #[error("state keys on absolute paths: the bundle's state root {saved} sits at another place under its home {from} than this machine's {here} under {home}")]
    OtherPlace {
        saved: String,
        from: String,
        here: String,
        home: String,
    },
    #[error("plain files under the state root still name {from}, and it does not resolve to {home} here; link it first: sudo ln -s {home} {from}")]
    Unresolved { from: String, home: String },
    #[error("cannot move {} to {}: {source}", .from.display(), .to.display())]
    Rename {
        from: PathBuf,
        to: PathBuf,
        source: std::io::Error,
    },
    #[error("{context}: {source}")]
    Sql {
        context: String,
        source: rusqlite::Error,
    },
}

/// A `map_err` adapter that names what the SQL step was doing.
fn sql(context: impl Into<String>) -> impl FnOnce(rusqlite::Error) -> RemapError {
    let context = context.into();
    move |source| RemapError::Sql { context, source }
}

/// The source home and the target home, as paths and as path slugs (the
/// `/`-to-`-` form of `paths::space_slug`, which Claude's project dirs share
/// for a plain user name).
#[derive(Clone, Debug)]
struct Remap {
    from: String,
    to: String,
    from_slug: String,
    to_slug: String,
}

impl Remap {
    fn new(from: &str, to: &str) -> Remap {
        let from = from.trim_end_matches('/').to_string();
        let to = to.trim_end_matches('/').to_string();
        Remap {
            from_slug: crate::paths::space_slug(Path::new(&from)),
            to_slug: crate::paths::space_slug(Path::new(&to)),
            from,
            to,
        }
    }

    /// `s` with each source-home path and slug swapped for the target's.
    /// A path matches only where the home ends (`/Users/a/x` and `/Users/a.`
    /// closing a sentence, never `/Users/ab`, `/Users/a-old` or
    /// `/Users/a.bak`); a slug also matches before the `-` that joins the
    /// next component. `None` when nothing matched.
    fn text(&self, s: &str) -> Option<String> {
        let path = replace_bounded(s, &self.from, &self.to, |after| {
            after.starts_with('-') || continues_name(after)
        });
        let base = path.as_deref().unwrap_or(s);
        let slug = replace_bounded(base, &self.from_slug, &self.to_slug, continues_name);
        slug.or(path)
    }

    /// A store's path under the root, each component remapped.
    fn rel(&self, rel: &str) -> String {
        rel.split('/')
            .map(|c| self.text(c).unwrap_or_else(|| c.to_string()))
            .collect::<Vec<_>>()
            .join("/")
    }
}

/// Whether the text right after a match carries the name on: a letter, a
/// digit, `_`, or a `.` that one of those follows.
fn continues_name(after: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut chars = after.chars();
    match chars.next() {
        Some('.') => chars.next().is_some_and(word),
        Some(c) => word(c),
        None => false,
    }
}

/// Replace each `pat` in `s` that the text after it does not `continue`.
fn replace_bounded(s: &str, pat: &str, rep: &str, continues: fn(&str) -> bool) -> Option<String> {
    if pat.is_empty() || !s.contains(pat) {
        return None;
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    let mut changed = false;
    while let Some(at) = rest.find(pat) {
        let after = &rest[at + pat.len()..];
        out.push_str(&rest[..at]);
        if continues(after) {
            out.push_str(pat);
        } else {
            out.push_str(rep);
            changed = true;
        }
        rest = after;
    }
    out.push_str(rest);
    changed.then_some(out)
}

/// The remap a bundle needs on a target whose state root is `root` and whose
/// home is `home`: `None` when the homes match. Refuses a layout the remap
/// cannot carry, and a target where the source home does not resolve to this
/// home: plain files under the root keep the source paths.
fn plan_remap(manifest: &Manifest, root: &Path, home: &Path) -> Result<Option<Remap>, RemapError> {
    let here = root.to_string_lossy().into_owned();
    let saved_home = manifest.home.as_deref().filter(|h| !h.is_empty());
    let Some(from) = saved_home.filter(|h| Path::new(h) != home) else {
        if manifest.state_root != here {
            let hint = if saved_home.is_none() {
                "; the bundle records no home to remap from, so rerun save with this fno"
            } else {
                ""
            };
            return Err(RemapError::ForeignRoot {
                saved: manifest.state_root.clone(),
                here,
                hint,
            });
        }
        return Ok(None);
    };
    let saved_root = Path::new(&manifest.state_root);
    let same_place = saved_root == root
        || matches!(
            (saved_root.strip_prefix(from), root.strip_prefix(home)),
            (Ok(a), Ok(b)) if a == b
        );
    if !same_place {
        return Err(RemapError::OtherPlace {
            saved: manifest.state_root.clone(),
            from: from.to_string(),
            here,
            home: home.to_string_lossy().into_owned(),
        });
    }
    let resolves = matches!(
        (std::fs::canonicalize(from), std::fs::canonicalize(home)),
        (Ok(a), Ok(b)) if a == b
    );
    if !resolves {
        return Err(RemapError::Unresolved {
            from: from.to_string(),
            home: home.to_string_lossy().into_owned(),
        });
    }
    Ok(Some(Remap::new(from, &home.to_string_lossy())))
}

/// Verify the whole bundle, then install it under `root`. Nothing on the
/// target changes until every backup has passed and the remap is planned.
fn restore_stores(root: &Path, bundle: &Path, home: &Path) -> Result<Restored, String> {
    let body = std::fs::read_to_string(bundle.join(MANIFEST))
        .map_err(|e| format!("no readable {MANIFEST} in {}: {e}", bundle.display()))?;
    let manifest: Manifest = serde_json::from_str(&body).map_err(|e| format!("{MANIFEST}: {e}"))?;
    if manifest.version != MANIFEST_VERSION {
        return Err(format!(
            "bundle version {} is not {MANIFEST_VERSION}",
            manifest.version
        ));
    }
    let remap = plan_remap(&manifest, root, home).map_err(|e| e.to_string())?;
    for store in &manifest.stores {
        let rel = Path::new(&store.rel);
        if rel.is_absolute() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(format!(
                "{}: the store path escapes the state root",
                store.rel
            ));
        }
    }
    for store in &manifest.stores {
        let src = bundle.join("stores").join(&store.rel);
        let conn = Connection::open_with_flags(&src, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| format!("{}: cannot open the backup: {e}", store.rel))?;
        let counts = verify_copy(&conn).map_err(|e| format!("{}: {e}", store.rel))?;
        if counts != store.tables {
            return Err(format!(
                "{}: the backup no longer matches the manifest counts",
                store.rel
            ));
        }
    }
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S").to_string();
    let renamed = match &remap {
        Some(r) => rename_slug_entries(root, r, &stamp).map_err(|e| e.to_string())?,
        None => 0,
    };
    let mut done = Restored {
        stores: Vec::new(),
        remap,
        renamed,
        rewritten: 0,
    };
    for store in &manifest.stores {
        let rewritten = install_store(root, bundle, store, &stamp, done.remap.as_ref())
            .map_err(|e| {
                let installed: Vec<&str> =
                    done.stores.iter().map(|(rel, _)| rel.as_str()).collect();
                format!(
                    "{}: {e}. Installed before this: {}. Replaced stores stay beside them as *.pre-cutover-{stamp}",
                    store.rel,
                    if installed.is_empty() { "none".to_string() } else { installed.join(", ") }
                )
            })?;
        let rel = done
            .remap
            .as_ref()
            .map_or_else(|| store.rel.clone(), |r| r.rel(&store.rel));
        done.rewritten += rewritten;
        done.stores.push((rel, store.rows()));
    }
    Ok(done)
}

/// Rename every entry under `root` whose name carries the source-home slug
/// (`spaces/-Users-a-code-x` -> `spaces/-Users-b-code-x`): the target keys
/// those entries on its own canonical paths. An entry already at the new
/// name is moved aside as `<name>.pre-cutover-<stamp>`, never deleted. A
/// symlink is renamed but never followed. Returns how many were renamed.
fn rename_slug_entries(root: &Path, remap: &Remap, stamp: &str) -> Result<usize, RemapError> {
    fn walk(
        root: &Path,
        dir: &Path,
        remap: &Remap,
        stamp: &str,
        n: &mut usize,
    ) -> Result<(), RemapError> {
        let Ok(read) = std::fs::read_dir(dir) else {
            return Ok(());
        };
        let entries: Vec<_> = read.flatten().collect();
        for entry in entries {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let mut path = entry.path();
            if let Some(name) = remap.text(&entry.file_name().to_string_lossy()) {
                let dest = dir.join(name);
                if dest.symlink_metadata().is_ok() {
                    let aside = with_suffix(&dest, &format!(".pre-cutover-{stamp}"));
                    std::fs::rename(&dest, &aside).map_err(|source| RemapError::Rename {
                        from: dest.clone(),
                        to: aside.clone(),
                        source,
                    })?;
                }
                std::fs::rename(&path, &dest).map_err(|source| RemapError::Rename {
                    from: path.clone(),
                    to: dest.clone(),
                    source,
                })?;
                *n += 1;
                path = dest;
            }
            let skip = path
                .strip_prefix(root)
                .ok()
                .and_then(Path::to_str)
                .is_some_and(|relative| RENAME_SKIP_DIRS.contains(&relative));
            if kind.is_dir() && !skip {
                walk(root, &path, remap, stamp, n)?;
            }
        }
        Ok(())
    }
    let mut n = 0;
    walk(root, root, remap, stamp, &mut n)?;
    Ok(n)
}

/// Rewrite source-home text in every ordinary table of an opened store copy.
/// Triggers are off: this is a migration, not an app write, so no trigger
/// may add a row. Virtual and shadow tables are skipped, and each
/// external-content fts5 index is rebuilt from its rewritten content table.
/// Returns how many rows changed.
fn rewrite_store(conn: &Connection, remap: &Remap) -> Result<usize, RemapError> {
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
        .map_err(sql("disable triggers"))?;
    let r = remap.clone();
    conn.create_scalar_function(
        REMAP_FN,
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        move |ctx| match ctx.get_raw(0) {
            ValueRef::Text(bytes) => {
                let s = std::str::from_utf8(bytes)
                    .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))?;
                Ok(Value::Text(r.text(s).unwrap_or_else(|| s.to_string())))
            }
            ValueRef::Null => Ok(Value::Null),
            ValueRef::Integer(i) => Ok(Value::Integer(i)),
            ValueRef::Real(f) => Ok(Value::Real(f)),
            ValueRef::Blob(b) => Ok(Value::Blob(b.to_vec())),
        },
    )
    .map_err(sql("register the remap function"))?;
    let tx = conn
        .unchecked_transaction()
        .map_err(sql("begin the rewrite"))?;
    let tables = names(
        &tx,
        "SELECT name FROM pragma_table_list WHERE schema = 'main' AND type = 'table' AND name NOT LIKE 'sqlite_%'",
        &[],
    )?;
    let mut changed = 0;
    for table in &tables {
        let columns = names(
            &tx,
            "SELECT name FROM pragma_table_xinfo(?1) WHERE hidden = 0",
            &[table],
        )?;
        if columns.is_empty() {
            continue;
        }
        // One statement per table, so a 2 GB store is scanned once. The
        // function leaves a non-text value as it is.
        let quoted: Vec<String> = columns.iter().map(|c| quote_ident(c)).collect();
        let set = quoted
            .iter()
            .map(|c| format!("{c} = {REMAP_FN}({c})"))
            .collect::<Vec<_>>()
            .join(", ");
        let hit = quoted
            .iter()
            .map(|c| {
                format!(
                    "(typeof({c}) = 'text' AND (instr({c}, ?1) > 0 OR instr({c}, ?2) > 0) AND {REMAP_FN}({c}) <> {c})"
                )
            })
            .collect::<Vec<_>>()
            .join(" OR ");
        let t = quote_ident(table);
        changed += tx
            .execute(
                &format!("UPDATE {t} SET {set} WHERE {hit}"),
                [&remap.from, &remap.from_slug],
            )
            .map_err(sql(format!("rewrite {table}")))?;
    }
    if changed > 0 {
        let fts = names(
            &tx,
            "SELECT name FROM sqlite_master WHERE type = 'table' AND sql LIKE 'CREATE VIRTUAL TABLE%fts5%' AND replace(replace(sql, ' ', ''), char(10), '') LIKE '%content=%' AND replace(replace(sql, ' ', ''), char(10), '') NOT LIKE '%content=''''%'",
            &[],
        )?;
        for name in fts {
            let t = quote_ident(&name);
            tx.execute(&format!("INSERT INTO {t}({t}) VALUES('rebuild')"), [])
                .map_err(sql(format!("rebuild {name}")))?;
        }
    }
    tx.commit().map_err(sql("commit the rewrite"))?;
    Ok(changed)
}

/// The first column of every row `query` returns.
fn names(
    conn: &Connection,
    query: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<String>, RemapError> {
    let mut stmt = conn.prepare(query).map_err(sql("read the schema"))?;
    let rows = stmt
        .query_map(params, |r| r.get(0))
        .map_err(sql("read the schema"))?;
    rows.collect::<Result<_, _>>()
        .map_err(sql("read the schema"))
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// `counts` without the fts5 shadow tables: a rebuilt index holds the same
/// rows in another number of segments.
fn without_shadow(
    conn: &Connection,
    mut counts: BTreeMap<String, i64>,
) -> Result<BTreeMap<String, i64>, RemapError> {
    for name in names(
        conn,
        "SELECT name FROM pragma_table_list WHERE schema = 'main' AND type = 'shadow'",
        &[],
    )? {
        counts.remove(&name);
    }
    Ok(counts)
}

/// Move the old store aside, copy the verified backup in (rewritten under a
/// remap), and check it. A failure puts the old store back, so no store is
/// ever left missing. Returns how many rows the remap rewrote.
fn install_store(
    root: &Path,
    bundle: &Path,
    store: &StoreEntry,
    stamp: &str,
    remap: Option<&Remap>,
) -> Result<usize, String> {
    let rel = remap.map_or_else(|| store.rel.clone(), |r| r.rel(&store.rel));
    let dest = root.join(&rel);
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut moved = Vec::new();
    let tmp = with_suffix(&dest, ".cutover-tmp");
    let result = (|| {
        for suffix in ["", "-wal", "-shm"] {
            let old = with_suffix(&dest, suffix);
            if old.exists() {
                let aside = with_suffix(&dest, &format!("{suffix}.pre-cutover-{stamp}"));
                std::fs::rename(&old, &aside)
                    .map_err(|e| format!("cannot move the old store aside: {e}"))?;
                moved.push((old, aside));
            }
        }
        std::fs::copy(bundle.join("stores").join(&store.rel), &tmp)
            .map_err(|e| format!("install failed: {e}"))?;
        let mut rewritten = 0;
        if let Some(r) = remap {
            let conn = Connection::open(&tmp).map_err(|e| format!("cannot open the copy: {e}"))?;
            rewritten = rewrite_store(&conn, r).map_err(|e| e.to_string())?;
            conn.close()
                .map_err(|(_, e)| format!("cannot close the copy: {e}"))?;
        }
        std::fs::rename(&tmp, &dest).map_err(|e| format!("install failed: {e}"))?;
        let conn = Connection::open_with_flags(&dest, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| format!("cannot reopen the installed store: {e}"))?;
        let got = verify_copy(&conn)?;
        let matches = if remap.is_some() {
            let shadowless = |counts| without_shadow(&conn, counts).map_err(|e| e.to_string());
            shadowless(got)? == shadowless(store.tables.clone())?
        } else {
            got == store.tables
        };
        if !matches {
            return Err("installed counts diverge from the manifest".to_string());
        }
        Ok(rewritten)
    })();
    if result.is_err() {
        for suffix in ["", "-wal", "-shm"] {
            std::fs::remove_file(with_suffix(&tmp, suffix)).unwrap_or_default();
        }
        for (old, aside) in moved.iter().rev() {
            let _ = std::fs::remove_file(old);
            let _ = std::fs::rename(aside, old);
        }
    }
    result
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

#[cfg(test)]
#[path = "cutover_tests.rs"]
mod tests;
