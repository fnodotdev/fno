//! The state-root layout: one table (`docs/state-root-layout.tsv`, read at
//! build time) that names where every movable top-level file of the state
//! root lives after the migration, plus the one resolver ([`place`]) and the
//! one mover ([`migrate`]). The tidiness law: nothing writes at the top level
//! of the state root when a named subfolder can hold it.
//!
//! `place` is read-old-as-fallback: a migrated root reads the new path, an
//! unmigrated root keeps reading the legacy one, a fresh install gets the
//! new path. Nothing here ever deletes data: the lawful deletions are an
//! emptied lock after its data moved, an emptied shell, and a page the
//! daemon rebuilds. Every conflict parks into `backups/state-root-migration/`.
//! A dry run writes nothing. An apply records each step in its stamp's
//! `manifest.json`, and a reverse holds (`state_layout_undo`).
//! The `sqlite` kind moves through a backup-API protocol in a later wave;
//! until that lands the migrate pass reports those rows pending.
//!
//! The `fno` crate carries its own copy of the table parse and `place`
//! (`crates/fno/src/setup/state_layout.rs`), same file, same dialect - the
//! dual-implementation inventory pattern (one TSV, two readers, no third
//! mechanism).

use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::state_layout_move::{ensure_dir_like, move_path, occupied};
use crate::state_layout_undo::{Action, Holds};

pub use crate::state_layout_home::{cache_dir, home_of, logs_dir};

/// The step record an apply writes into its stamp.
pub(crate) const MANIFEST_NAME: &str = "manifest.json";

/// The shipped layout table, vendored beside this module: a `cargo package`
/// tarball carries only crate-root files, so the repo's `docs/` copy cannot
/// feed `include_str!` in a packaged build (the publish dry-run proved it).
/// The repo file is the one EDIT source; the drift test pins this copy
/// byte-identical to it, so a table edit that skips the copies fails CI.
pub const LAYOUT_TSV: &str = include_str!("../state-root-layout.tsv");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Sqlite,
    Anchor,
    Append,
    Overwrite,
    Union,
    Marker,
    Page,
    Lock,
    Park,
    Dir,
    Keep,
}

impl Kind {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "sqlite" => Self::Sqlite,
            "anchor" => Self::Anchor,
            "append" => Self::Append,
            "overwrite" => Self::Overwrite,
            "union" => Self::Union,
            "marker" => Self::Marker,
            "page" => Self::Page,
            "lock" => Self::Lock,
            "park" => Self::Park,
            "dir" => Self::Dir,
            "keep" => Self::Keep,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Owner {
    Daemon,
    Mux,
}

impl Owner {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "daemon" => Self::Daemon,
            "mux" => Self::Mux,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub legacy: String,
    pub new: String,
    pub kind: Kind,
    pub owner: Owner,
}

/// Parse the table. Every failure names its 1-based line so a bad row can
/// never ship silently (the unit tests pin both failure shapes).
pub fn parse_table(tsv: &str) -> Result<Vec<Row>, String> {
    let mut out = Vec::new();
    for (idx, line) in tsv.lines().enumerate() {
        let no = idx + 1;
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        let bad = |why: &str| -> String {
            format!("state-root layout table line {no}: {why} ({line:?})")
        };
        let [legacy, new, kind, owner] = fields.as_slice() else {
            return Err(bad("expected 4 TAB-separated fields"));
        };
        if legacy.is_empty() || new.is_empty() {
            return Err(bad("empty name"));
        }
        let Some(kind) = Kind::parse(kind) else {
            return Err(bad("unknown kind"));
        };
        let Some(owner) = Owner::parse(owner) else {
            return Err(bad("unknown owner"));
        };
        out.push(Row {
            legacy: legacy.to_string(),
            new: new.to_string(),
            kind,
            owner,
        });
    }
    if out.is_empty() {
        return Err("state-root layout table: no rows".to_string());
    }
    Ok(out)
}

/// The shipped rows, parsed once. A malformed shipped table panics loud
/// rather than resolving guessed paths; the unit tests keep that unreachable.
fn all_rows() -> &'static [Row] {
    static ROWS: OnceLock<&'static [Row]> = OnceLock::new();
    *ROWS.get_or_init(|| {
        let parsed = parse_table(LAYOUT_TSV).unwrap_or_else(|e| panic!("{e}"));
        Box::leak(parsed.into_boxed_slice())
    })
}

/// The rows the resolvers and the mover read. A keep row names a top-level
/// entry that stays where it is, so neither ever sees one.
pub fn rows() -> &'static [Row] {
    static MOVING: OnceLock<&'static [Row]> = OnceLock::new();
    *MOVING.get_or_init(|| {
        let moving: Vec<Row> = all_rows()
            .iter()
            .filter(|r| r.kind != Kind::Keep)
            .cloned()
            .collect();
        Box::leak(moving.into_boxed_slice())
    })
}

/// Whether `name` may sit at the top level of a state root: a keep row
/// carries it, by name or by glob. This is the one closed set.
pub fn is_kept(name: &str) -> bool {
    all_rows()
        .iter()
        .filter(|r| r.kind == Kind::Keep)
        .any(|r| crate::state_root_drift::glob_match(&r.legacy, name))
}

/// Whether any row carries `name` at the top level: kept, or owed a move or
/// a park. A name this answers false for is one fno never declared.
pub fn is_carried(name: &str) -> bool {
    is_kept(name)
        || rows().iter().any(|r| {
            crate::state_root_drift::glob_match(&r.legacy, name)
                || r.new.split('/').next() == Some(name)
        })
}

pub fn find(legacy_name: &str) -> Option<&'static Row> {
    rows().iter().find(|r| r.legacy == legacy_name)
}

/// Fold candidates whose children can be held by an open flock. The mover
/// will not fold one while a regular-file child's lock is held; the row
/// reports pending and the next daemon-start pass retries.
const LOCK_BEARING_FOLDERS: &[&str] = &[
    "bus",
    "claim-aux",
    "flight",
    "fleet",
    "locks",
    "mail-hold",
    "migrations",
];

/// Fold candidates that drain instead of folding. A live reader may retain a
/// child's absolute path, so the mover never renames it. New writes use the
/// row's destination; cargo-build residue, plugin-stage swap debris and a
/// route-settings file no writer has touched past the age limit have safe
/// park rules, while live entries stay until their owner drains them. A
/// `screens` shot stays until no question row names it.
const DRAIN_ONLY_FOLDERS: &[&str] = &["cargo-build", "plugin-stage", "route-settings", "screens"];
pub(crate) const LEGACY_DRAIN_AGE_SECS: u64 = 3 * 24 * 60 * 60;

/// Fold candidates that hold message or journal lines. A clashing child never
/// parks here: it merges (`state_layout_merge`), and a destination that does
/// not exist yet takes the whole folder in one rename.
const MERGE_FOLDERS: &[&str] = &["bus", "chats", "history"];

/// Children a fold leaves at the legacy path, with the holder a pending
/// reading names. The sealed eval worker's Claude login is a Keychain item
/// whose service name hashes the config folder's path, so a moved folder
/// reads a different item and the login is lost.
const PINNED_CHILDREN: &[(&str, &str, &str)] = &[(
    "evals",
    "claude-config",
    "the sealed eval login is keyed by evals/claude-config's path",
)];

/// True while the setup wizard's lock names a live process: the wizard
/// holds its report and answers paths open for the whole run.
fn wizard_lock_live(sidecar: &Path) -> bool {
    std::fs::read_to_string(sidecar.join("wizard-lock"))
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok())
        .is_some_and(crate::evals_arm::pid_alive)
}

/// The anchor's file name. Frozen: the lock, its queue, the keeper socket and
/// the note journal all derive from it, so an older binary and a newer one
/// share them. A message a person reads names the `.db` store instead.
const GRAPH_ANCHOR: &str = "graph.json";

/// The graph store's anchor under `root`, through the layout ladder. Every
/// production resolver calls this, so the literal lives in one place.
pub fn graph_anchor(root: &Path) -> PathBuf {
    place(root, GRAPH_ANCHOR)
}

/// The anchor probe: a `graph.json`-shaped path exists when its `.db`
/// sibling does - the journal anchor is virtual, the store is the file.
fn db_twin(p: &Path) -> PathBuf {
    p.with_extension("db")
}

/// Where `legacy_name` lives under `root`: the new path when it exists, else
/// the legacy path when it exists, else the new path (fresh install). A
/// `cache/` or `logs/` destination also reads its spelling inside the root.
/// The
/// `anchor` kind probes the `.db` twin instead of the virtual json. A name
/// the table does not carry resolves to `root/<name>` unchanged.
pub fn place(root: &Path, legacy_name: &str) -> PathBuf {
    let Some(row) = find(legacy_name) else {
        return root.join(legacy_name);
    };
    let new = home_of(root, &row.new);
    let legacy = root.join(&row.legacy);
    match row.kind {
        Kind::Anchor => {
            if db_twin(&new).exists() {
                new
            } else if db_twin(&legacy).exists() {
                legacy
            } else {
                new
            }
        }
        _ => {
            let found = crate::state_layout_home::read_home(root, &row.new);
            if found.exists() {
                found
            } else if legacy.exists() {
                legacy
            } else {
                new
            }
        }
    }
}

/// Where a writer puts `legacy_name`: its home, always. A writer that took
/// [`place`]'s fallback would refresh the legacy copy on every write.
pub fn place_new(root: &Path, legacy_name: &str) -> PathBuf {
    find(legacy_name).map_or_else(|| root.join(legacy_name), |row| home_of(root, &row.new))
}

/// The home of a page named by a legacy spelling: right under `root`
/// (`<root>/graph.html`) or in the root's own cache folder
/// (`<root>/cache/pages/graph.html`). A render target that still names one
/// writes the home instead, so no writer re-creates a file the migration
/// must clear, and no config needs an edit.
pub fn page_home(root: &Path, path: &Path) -> Option<PathBuf> {
    let name = path.strip_prefix(root).ok()?.to_str()?;
    let row = rows().iter().find(|row| {
        row.kind == Kind::Page && row.new != row.legacy && (name == row.legacy || name == row.new)
    })?;
    Some(home_of(root, &row.new))
}

/// Where a ruled folder lives after its fold: the `dir` row's destination,
/// always, and nothing is created. `None` refuses a name the table does not
/// carry as a folder, so a caller never silently lands a new top-level
/// entry. Slices 4 to 8 route their writers through this.
pub fn place_dir(root: &Path, name: &str) -> Option<PathBuf> {
    let row = find(name)?;
    if row.kind != Kind::Dir {
        return None;
    }
    Some(home_of(root, &row.new))
}

/// The one-level-down read: `file` at the new dir when it exists, else at
/// the legacy dir when that differs and exists, else the new path (fresh
/// write lands new). The same ladder `place` runs, one level down, so a
/// straggler a stale writer left at the legacy spelling stays readable
/// until the next daemon-start pass folds it.
pub fn place_in(root: &Path, name: &str, file: &str) -> PathBuf {
    let new = place_dir(root, name).unwrap_or_else(|| root.join(name));
    let new_file = new.join(file);
    if new_file.exists() {
        return new_file;
    }
    if let Some(row) = find(name) {
        if row.kind == Kind::Dir && row.legacy != row.new {
            for dir in [&row.new, &row.legacy] {
                let older = root.join(dir).join(file);
                if older.exists() {
                    return older;
                }
            }
        }
    }
    new_file
}

/// The write path of a cache file that is read and rewritten in place (a
/// cursor file): the home, seeded once from a legacy copy.
pub(crate) fn adopt(root: &Path, name: &str, file: &str) -> PathBuf {
    let home = place_dir(root, name)
        .unwrap_or_else(|| root.join(name))
        .join(file);
    let found = place_in(root, name, file);
    if found != home {
        let seeded = std::fs::read_to_string(&found)
            .map_err(|e| e.to_string())
            .and_then(|text| crate::rundown::write_atomic(&home, &text));
        if let Err(e) = seeded {
            eprintln!("state-root: {} starts empty ({e})", home.display());
        }
    }
    home
}

/// The folder read for listers (cursors, latches, tickets): the children of
/// the new dir, then the legacy dir's children whose names the new side is
/// missing, new wins a clash. Skips both dirs when neither exists.
pub fn list_dir_children(root: &Path, name: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let new_dir = place_dir(root, name).unwrap_or_else(|| root.join(name));
    let mut seen: Vec<String> = Vec::new();
    let inside = find(name)
        .filter(|row| row.kind == Kind::Dir)
        .map(|row| root.join(&row.new))
        .filter(|dir| *dir != new_dir);
    for dir in [Some(new_dir), inside, legacy_dir_of(root, name)] {
        let Some(dir) = dir else { continue };
        let Ok(children) = std::fs::read_dir(&dir) else {
            continue;
        };
        for child in children.flatten() {
            let Some(file_name) = child.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if seen.contains(&file_name) {
                continue;
            }
            seen.push(file_name);
            out.push(child.path());
        }
    }
    out
}

fn legacy_dir_of(root: &Path, name: &str) -> Option<PathBuf> {
    let row = find(name)?;
    if row.kind != Kind::Dir || row.legacy == row.new {
        return None;
    }
    Some(root.join(&row.legacy))
}

// ── The migration ────────────────────────────────────────────────────────

/// One entry's outcome. `absent` = nothing at the legacy path and the new
/// path already in place or equally empty: no work now, none owed, and it
/// does not count toward the pending total. `deleted` = the two lawful
/// deletions: an emptied lock, and a stale copy of a page whose home already
/// holds a render. Everything else is the plan's vocabulary.
#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Moved,
    Merged,
    Parked,
    Deleted,
    Absent,
    /// A reverse put it back and recorded a hold. A forward pass leaves it.
    Held,
    Pending(String),
    Refused(String),
}

impl Status {
    fn word(&self) -> &'static str {
        match self {
            Status::Moved => "moved",
            Status::Merged => "merged",
            Status::Parked => "parked",
            Status::Deleted => "deleted",
            Status::Absent => "absent",
            Status::Held => "held",
            Status::Pending(_) => "pending",
            Status::Refused(_) => "refused",
        }
    }

    fn detail(&self) -> Option<&str> {
        match self {
            Status::Pending(d) | Status::Refused(d) => Some(d),
            _ => None,
        }
    }

    fn is_pending(&self) -> bool {
        matches!(self, Status::Pending(_))
    }
}

#[derive(Debug)]
pub struct Entry {
    pub legacy: String,
    pub status: Status,
}

#[derive(Debug, Default)]
pub struct Receipt {
    pub entries: Vec<Entry>,
}

impl Receipt {
    /// Entries still owed work: a dry run of movable rows, a later-wave kind,
    /// a mux-owned row waiting for its server, a lock waiting for its data
    /// file. The close probe reads this: `.pending == 0`.
    pub fn pending_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.status.is_pending())
            .count()
    }

    pub fn refused_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.status, Status::Refused(_)))
            .count()
    }

    fn count_matching(&self, pred: fn(&Status) -> bool) -> usize {
        self.entries.iter().filter(|e| pred(&e.status)).count()
    }

    pub fn summary(&self) -> String {
        format!(
            "{} moved, {} merged, {} parked, {} deleted, {} pending, {} refused, {} held, {} absent",
            self.count_matching(|s| matches!(s, Status::Moved)),
            self.count_matching(|s| matches!(s, Status::Merged)),
            self.count_matching(|s| matches!(s, Status::Parked)),
            self.count_matching(|s| matches!(s, Status::Deleted)),
            self.pending_count(),
            self.refused_count(),
            self.count_matching(|s| matches!(s, Status::Held)),
            self.count_matching(|s| matches!(s, Status::Absent)),
        )
    }

    /// The reclaim note: the counts, then which entries wait and why. A
    /// count alone cannot say which folder sat refused for a month.
    pub fn note(&self) -> String {
        const SHOWN: usize = 12;
        let mut note = self.summary();
        for word in ["pending", "refused", "held"] {
            let named: Vec<String> = self
                .entries
                .iter()
                .filter(|e| e.status.word() == word)
                .map(|e| match e.status.detail() {
                    Some(why) => format!("{} ({why})", e.legacy),
                    None => e.legacy.clone(),
                })
                .collect();
            if named.is_empty() {
                continue;
            }
            let shown: Vec<&str> = named.iter().take(SHOWN).map(String::as_str).collect();
            let shown = shown.join(", ");
            note.push_str(&format!("; {word}: {shown}"));
            if named.len() > SHOWN {
                note.push_str(&format!(", and {} more", named.len() - SHOWN));
            }
        }
        note
    }

    fn extend(&mut self, lane: &str, found: Vec<(String, Status)>) {
        self.entries
            .extend(found.into_iter().map(|(name, status)| Entry {
                legacy: format!("{name} ({lane})"),
                status,
            }));
    }
}

fn holds_unreadable(error: &crate::state_layout_move::MoveError) -> Entry {
    Entry {
        legacy: "layout-hold.json".to_string(),
        status: Status::Refused(format!("unreadable, so nothing moves: {error}")),
    }
}

/// One migration pass over the whole table against one state root.
/// Dry run (default) reports every owed row `pending` and writes nothing;
/// `apply` moves, merges, parks and deletes per kind. A held name stays.
/// Idempotent: a second apply over a migrated root moves nothing and writes
/// no stamp. The class homes resolve through `fno_proto::homes`, the same leg the
/// front door reads, so no pre-check holds the pass back on a setting one
/// binary would answer differently.
pub fn migrate(root: &Path, apply: bool) -> Receipt {
    let _pass = if apply {
        crate::state_layout_undo::lock_root(root)
    } else {
        None
    };
    let mut receipt = Receipt::default();
    let holds = match Holds::load(root) {
        Ok(holds) => holds,
        Err(e) => {
            receipt.entries.push(holds_unreadable(&e));
            return receipt;
        }
    };
    let stamp = fresh_stamp(root);
    // The sqlite family's deferred verify: stamps parked on earlier passes
    // get their parked copies compared against their recorded counts here.
    receipt.extend(
        "verify",
        crate::state_layout_sqlite::verify_sweep(root, &stamp, apply),
    );
    // A stale writer's reappeared legacy event-family store imports into the
    // published store, then parks. Dry runs skip it.
    receipt.extend(
        "straggler",
        crate::state_layout_sqlite::straggler_import(root, &stamp, apply, &holds),
    );
    // The retired root journal family: a reappeared `events.jsonl*` imports
    // once and parks whole, and the receipt row carries `repeat: true`.
    receipt.extend(
        "journal",
        crate::state_layout_sqlite::journal_retire(root, &stamp, apply, &holds),
    );
    // The ledger history imports once into the store: a pass ahead of the
    // carrier's deployment refuses by name, an imported root is silent.
    receipt.extend(
        "run-history",
        crate::run_import::ledger_history_import(root, &stamp, apply),
    );
    receipt
        .entries
        .extend(migrate_rows(root, rows(), apply, &stamp));
    receipt
        .entries
        .extend(park_nested_duplicates(root, apply, &stamp, &holds));
    receipt.extend(
        "cache-class",
        crate::state_layout_class::cache_pass(root, &stamp, apply, &holds),
    );
    receipt.extend(
        "logs-class",
        crate::state_layout_class::logs_pass(root, &stamp, apply, &holds),
    );
    receipt
}

/// The per-row pass over any table: the shipped rows for `migrate`, a
/// synthetic table for the tests. Glob and plain park rows need the state
/// root's own child scan; everything else dispatches on kind.
fn migrate_rows(root: &Path, table: &[Row], apply: bool, stamp: &str) -> Vec<Entry> {
    let holds = match Holds::load(root) {
        Ok(holds) => holds,
        Err(e) => return vec![holds_unreadable(&e)],
    };
    let mut out = Vec::new();
    for row in table {
        if row_held(root, row, &holds) {
            out.push(Entry {
                legacy: row.legacy.to_string(),
                status: Status::Held,
            });
            continue;
        }
        match row.kind {
            // Glob rows: every root entry the pattern matches parks.
            Kind::Park if row.legacy.contains('*') => {
                let names = glob_matches(root, &row.legacy);
                if names.is_empty() {
                    continue;
                }
                // The mux server owns its residue's timing (change 3.1); the
                // daemon never parks mux rows, glob or not.
                if row.owner == Owner::Mux {
                    out.push(Entry {
                        legacy: row.legacy.to_string(),
                        status: Status::Pending(
                            "owner mux (the mux server parks it at its start)".to_string(),
                        ),
                    });
                    continue;
                }
                for name in names {
                    let status = if holds.holds(&name) {
                        Status::Held
                    } else if apply {
                        park_entry(root, &stamp, &name)
                    } else {
                        Status::Pending("park (dry run)".to_string())
                    };
                    out.push(Entry {
                        legacy: name,
                        status,
                    });
                }
            }
            Kind::Park => {
                let status = if !root.join(&row.legacy).exists() {
                    Status::Absent
                } else if apply {
                    park_entry(root, &stamp, &row.legacy)
                } else {
                    Status::Pending("park (dry run)".to_string())
                };
                out.push(Entry {
                    legacy: row.legacy.to_string(),
                    status,
                });
            }
            _ => {
                let status = migrate_entry(root, row, apply, stamp);
                out.push(Entry {
                    legacy: row.legacy.to_string(),
                    status,
                });
            }
        }
    }
    out
}

/// A held row, or a lock or sidecar whose store is held, with work at the
/// legacy path.
fn row_held(root: &Path, row: &Row, holds: &Holds) -> bool {
    let base = [".lock", "-wal", "-shm"]
        .iter()
        .find_map(|suffix| row.legacy.strip_suffix(suffix));
    let held = holds.holds(&row.legacy) || base.is_some_and(|base| holds.holds(base));
    held && occupied(&root.join(&row.legacy))
}

fn migrate_entry(root: &Path, row: &Row, apply: bool, stamp: &str) -> Status {
    if row.kind == Kind::Lock {
        return migrate_lock(root, row, apply, stamp);
    }
    if row.kind == Kind::Dir {
        return migrate_dir(root, row, apply, stamp);
    }
    let legacy = root.join(&row.legacy);
    let new = home_of(root, &row.new);
    let legacy_exists = legacy.exists();
    let new_exists = new.exists();
    if !legacy_exists && !new_exists {
        return Status::Absent;
    }
    // Already migrated: the new path holds the file, nothing at the legacy
    // path owes a move.
    if !legacy_exists && new_exists {
        return Status::Moved;
    }
    // Skipped families. Their legacy file EXISTS here, so the work is real
    // and reads pending: the mux server moves its own rows at its start
    // (change 3.1).
    if row.owner == Owner::Mux {
        return Status::Pending("owner mux (the mux server moves it at its start)".to_string());
    }
    if row.kind == Kind::Sqlite {
        return crate::state_layout_sqlite::migrate_sqlite_row(root, row, apply, stamp);
    }
    if !apply {
        return Status::Pending(match row.kind {
            Kind::Append if legacy_exists && new_exists => "append merge (dry run)".to_string(),
            _ => "move (dry run)".to_string(),
        });
    }
    match row.kind {
        // New wins; the legacy copy parks.
        Kind::Marker if legacy_exists && new_exists => park_file(root, stamp, &legacy),
        // A page is a render the daemon rebuilds, so the stale copy goes.
        // Parking it filled the backups pile with one page per pass.
        Kind::Page if legacy_exists && new_exists => drop_page(root, stamp, &legacy),
        Kind::Overwrite if legacy_exists && new_exists => {
            let legacy_newer = mtime_of(&legacy) > mtime_of(&new);
            if legacy_newer {
                replace_older(root, stamp, &legacy, &new)
            } else {
                park_file(root, stamp, &legacy)
            }
        }
        // A JSON id set only grows: neither file's ids may drop, so the
        // newer mtime decides nothing.
        Kind::Union if legacy_exists && new_exists => match union_merge(&legacy, &new) {
            Ok(()) => match park_file(root, stamp, &legacy) {
                Status::Parked => {
                    crate::state_layout_undo::record(root, stamp, Action::Merged, &legacy, &new);
                    Status::Merged
                }
                other => other,
            },
            Err(e) => Status::Refused(format!("merge failed: {e}")),
        },
        // Rename keeps open writers on the same inode (launchd fds), so an
        // append merge must copy bytes, never re-open through the old name.
        Kind::Append if legacy_exists && new_exists => match append_merge(&legacy, &new) {
            Ok(()) => match park_file(root, stamp, &legacy) {
                Status::Parked => {
                    crate::state_layout_undo::record(root, stamp, Action::Merged, &legacy, &new);
                    Status::Merged
                }
                other => other,
            },
            Err(e) => Status::Refused(format!("merge failed: {e}")),
        },
        _ => match crate::state_layout_undo::carry(root, stamp, &legacy, &new) {
            Ok(()) => Status::Moved,
            Err(e) => Status::Refused(format!("refused: {e}")),
        },
    }
}

/// A legacy lock leaves only after its data file moved (so no waiter still
/// needs it) and a non-blocking flock succeeds (so no holder still owns it).
/// A socket never flocks; it parks once its store moved.
///
/// "Moved" is kind-aware. An `anchor` base (`graph.json.lock` waits on
/// `graph.json`) is virtual, so its probe is the `.db` twin at the new
/// location - the same probe `place` uses. Otherwise the data has moved when
/// the new path exists OR the legacy base is gone: a lock whose data file no
/// longer exists at either spelling protects nothing, and the flock below
/// still refuses while a live holder owns it. A base the table does not
/// carry (`graph-archive.json.store.sock`) reads the same way.
fn migrate_lock(root: &Path, row: &Row, apply: bool, stamp: &str) -> Status {
    let legacy = root.join(&row.legacy);
    if !legacy.exists() {
        return Status::Absent;
    }
    let base = row.legacy.strip_suffix(".lock").unwrap_or(&row.legacy);
    let legacy_base_exists = root.join(base).exists();
    let data_moved = match find(base) {
        Some(base_row) if base_row.kind == Kind::Anchor => {
            db_twin(&root.join(&base_row.new)).exists()
        }
        Some(base_row) => root.join(&base_row.new).exists() || !legacy_base_exists,
        None => !legacy_base_exists,
    };
    if !data_moved {
        return Status::Pending(format!("waiting for {base} to move"));
    }
    if !apply {
        return Status::Pending("lock removal (dry run)".to_string());
    }
    let is_socket = std::fs::symlink_metadata(&legacy)
        .map(|m| m.file_type().is_socket())
        .unwrap_or(false);
    if is_socket {
        return park_file(root, stamp, &legacy);
    }
    match std::fs::File::open(&legacy) {
        Ok(f) => {
            let rc = unsafe {
                libc::flock(
                    std::os::unix::io::AsRawFd::as_raw_fd(&f),
                    libc::LOCK_EX | libc::LOCK_NB,
                )
            };
            if rc != 0 {
                return Status::Pending("lock held".to_string());
            }
            match crate::state_layout_undo::remove_file(root, stamp, &legacy) {
                Ok(()) => Status::Deleted,
                Err(e) => Status::Refused(format!("refused: {e}")),
            }
        }
        Err(e) => Status::Refused(format!("refused: {e}")),
    }
}

/// One `dir` row's fold: each child of the legacy folder renames into the
/// new one when the name is free, a clashing child parks (the new side
/// wins), and the legacy folder is removed only once it is empty. A
/// self-mapped row (the shipped state until a group slice retargets it)
/// declares the folder and owes nothing. Runs again on every daemon start,
/// so a straggler a stale writer drops mid-pass folds in next time.
fn migrate_dir(root: &Path, row: &Row, apply: bool, stamp: &str) -> Status {
    if row.legacy == row.new {
        return Status::Absent;
    }
    if row.owner == Owner::Mux {
        return Status::Pending("owner mux (the mux server folds it at its start)".to_string());
    }
    let legacy = home_of(root, &row.legacy);
    let new = home_of(root, &row.new);
    if !legacy.exists() {
        return if new.exists() {
            Status::Moved
        } else {
            Status::Absent
        };
    }
    // A drain row never moves a child: a recorded absolute path a registry
    // row still names must stay put until its prune. Only the emptied shell
    // goes.
    if DRAIN_ONLY_FOLDERS.contains(&row.legacy.as_str()) {
        if matches!(
            row.legacy.as_str(),
            "cargo-build" | "plugin-stage" | "route-settings"
        ) {
            let remaining = drain_legacy_children(root, &legacy, stamp, apply);
            if !remaining.is_empty() {
                return Status::Pending(format!(
                    "drains: {} child path(s) remain",
                    remaining.len()
                ));
            }
        } else {
            let emptied = std::fs::read_dir(&legacy)
                .map(|mut d| d.next().is_none())
                .unwrap_or(false);
            if !emptied {
                return Status::Pending("drains: recorded paths stay until pruned".to_string());
            }
        }
        if !apply {
            return Status::Pending("fold (dry run)".to_string());
        }
        let emptied = std::fs::read_dir(&legacy)
            .map(|mut d| d.next().is_none())
            .unwrap_or(false);
        if !emptied {
            return Status::Pending("drains: recorded paths stay until pruned".to_string());
        }
        return match crate::state_layout_undo::remove_shell(root, stamp, &legacy) {
            Ok(()) => Status::Moved,
            Err(e) => Status::Refused(format!("refused: {e}")),
        };
    }
    // The folder's own name, whichever way the row points: `--reverse` swaps
    // the ends and the same rules still apply.
    let name = legacy
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&row.legacy);
    let merges = MERGE_FOLDERS.contains(&name);
    let mut held_locks: Vec<std::fs::File> = Vec::new();
    if LOCK_BEARING_FOLDERS.contains(&name) && !dir_children_lockable(&legacy, &mut held_locks) {
        return Status::Pending("a child lock is held".to_string());
    }
    // A claim-aux lane dir belongs to a live waiter that polls its path, and
    // every claim-aux child is a dir, so the lock probe never sees a ticket.
    // The fold waits until every child dir is empty; the next daemon-start
    // pass retries.
    if name == "claim-aux" && !lane_dirs_empty(&legacy) {
        return Status::Pending("a waiter holds a ticket".to_string());
    }
    if name == "sidecar" && wizard_lock_live(&legacy) {
        return Status::Pending("wizard-lock names a live setup run".to_string());
    }
    // The probe fds stay open through the fold: a lock another writer takes
    // between the probe and a rename cannot split a child from its holder.
    // The vec drops when the fold ends and releases them.
    if !apply {
        return Status::Pending("fold (dry run)".to_string());
    }
    // claim-aux, locks and the message folders fold whole: a directory rename is atomic, so no
    // waiter's ticket path (claim-aux) or held lock inode (locks) ever moves
    // mid-write - the kernel carries every child to its new name in one
    // step, and a taker that already opened the file keeps it. The emptiness
    // probe re-runs right before the rename (claim-aux only; locks' guard
    // is the flock sweep above), and any lane holding a ticket skips the
    // row for this pass with place() still answering the legacy dir. Only
    // the destination's parent is created first; the rename carries every
    // child in one step.
    if name == "claim-aux" || name == "locks" || merges {
        if name == "claim-aux" && !lane_dirs_empty(&legacy) {
            return Status::Pending("a waiter holds a ticket".to_string());
        }
        if !new.exists() {
            return match crate::state_layout_undo::carry(root, stamp, &legacy, &new) {
                Ok(()) => Status::Moved,
                Err(e) => Status::Refused(format!("refused: {e}")),
            };
        }
        // Both folders exist: a straddler recreated the legacy spelling
        // after the fold. The whole-dir rename cannot run (the destination
        // is taken), so fall through to the per-child fold: its flock probe
        // covers the legacy children, and its emptied-folder removal drains
        // the residue the whole-dir rename cannot touch.
        if merges {
            return match crate::state_layout_merge::merge_tree(root, stamp, &legacy, &new) {
                Ok(true) => Status::Merged,
                Ok(false) => Status::Pending("a destination lock is held".to_string()),
                Err(e) => Status::Refused(e),
            };
        }
    }
    fold_dir_children(root, row, stamp, &legacy, &new)
}

/// The per-child fold. A clash parks, but a cache clash first waits until
/// the legacy copy's writer has been quiet.
fn fold_dir_children(root: &Path, row: &Row, stamp: &str, legacy: &Path, new: &Path) -> Status {
    if let Err(e) = ensure_dir_like(legacy, new) {
        return Status::Refused(format!("refused: {e}"));
    }
    let children = match std::fs::read_dir(legacy) {
        Ok(children) => children,
        Err(e) => return Status::Refused(format!("refused: {e}")),
    };
    let cache = row.new.starts_with("cache/") && crate::state_layout_home::is_default_root(root);
    let (mut moved, mut waiting, mut refused) = (false, None, None);
    for child in children.flatten() {
        let from = child.path();
        let target = new.join(child.file_name());
        let pinned = PINNED_CHILDREN
            .iter()
            .find(|(folder, kid, _)| row.legacy == *folder && child.file_name() == *kid);
        let status = if let Some((_, _, holder)) = pinned {
            Status::Pending((*holder).to_string())
        } else if !occupied(&target) {
            match crate::state_layout_undo::carry(root, stamp, &from, &target) {
                Ok(()) => Status::Moved,
                Err(e) => Status::Refused(format!("refused: {e}")),
            }
        } else if is_page_home(root, &target) {
            drop_page(root, stamp, &from)
        } else if let Some(wait) = cache
            .then(|| crate::state_layout_class::waits_for_quiet(&from))
            .flatten()
        {
            wait
        } else {
            park_file(root, stamp, &from)
        };
        match status {
            Status::Pending(_) => waiting = Some(status),
            Status::Refused(_) => refused = Some(status),
            _ => moved = true,
        }
    }
    crate::state_layout_undo::remove_if_empty(root, stamp, legacy);
    refused
        .or(waiting)
        .unwrap_or(if moved { Status::Moved } else { Status::Absent })
}

/// Whether `path` is the home a page row names.
fn is_page_home(root: &Path, path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .and_then(find)
        .is_some_and(|row| row.kind == Kind::Page && home_of(root, &row.new) == path)
}

/// Remove a stale page copy whose home already holds a render.
fn drop_page(root: &Path, stamp: &str, legacy: &Path) -> Status {
    match crate::state_layout_undo::remove_file(root, stamp, legacy) {
        Ok(()) => Status::Deleted,
        Err(e) => Status::Refused(format!("refused: {e}")),
    }
}

/// Every regular-file child of `dir` takes a non-blocking exclusive flock,
/// and each taken `File` lands in `held` so the caller keeps the locks
/// until its fold ends. Subdirs and sockets are neither probes nor locks:
/// their writers fold by rename together with the folder, and an fd that
/// cannot open refuses the fold for this pass rather than guessing.
fn dir_children_lockable(dir: &Path, held: &mut Vec<std::fs::File>) -> bool {
    let Ok(children) = std::fs::read_dir(dir) else {
        return false;
    };
    for child in children.flatten() {
        let is_file = child.file_type().map(|t| t.is_file()).unwrap_or(false);
        if !is_file {
            continue;
        }
        match std::fs::OpenOptions::new().read(true).open(child.path()) {
            Ok(f) => {
                let rc = unsafe {
                    libc::flock(
                        std::os::unix::io::AsRawFd::as_raw_fd(&f),
                        libc::LOCK_EX | libc::LOCK_NB,
                    )
                };
                if rc != 0 {
                    return false;
                }
                held.push(f);
            }
            Err(_) => return false,
        }
    }
    true
}

/// Whether every child dir of `dir` is empty: the `claim-aux` fold guard.
/// Tickets live one level down (`<lane>/<NNNNNN>/holder`), a depth the lock
/// probe's file-only walk never reaches.
fn lane_dirs_empty(dir: &Path) -> bool {
    let Ok(children) = std::fs::read_dir(dir) else {
        return false;
    };
    for child in children.flatten() {
        if !child.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let empty = std::fs::read_dir(child.path())
            .map(|mut d| d.next().is_none())
            .unwrap_or(false);
        if !empty {
            return false;
        }
    }
    true
}

/// The dead duplicate the table's root-level park rows cannot reach: the
/// pre-dedup `graph.db.*` rotation copies inside `backups/` (the one home
/// is `db/backups`). Root scan only sees the root's own children, so this
/// runs beside it. `agents/migrations` is deliberately absent: the role
/// migration writes that folder live (its receipt path derives from the
/// agents home's parent), so folding it into `migrations/` fights the
/// writer and re-fills every pass.
fn park_nested_duplicates(root: &Path, apply: bool, stamp: &str, holds: &Holds) -> Vec<Entry> {
    let mut out = Vec::new();
    let backups = root.join("backups");
    if backups.is_dir() {
        for name in glob_matches(&backups, "graph.db.*") {
            let path = backups.join(&name);
            let status = if holds.holds(&format!("backups/{name}")) {
                Status::Held
            } else if apply {
                park_file(root, stamp, &path)
            } else {
                Status::Pending("park backups rotation (dry run)".to_string())
            };
            out.push(Entry {
                legacy: format!("backups/{name}"),
                status,
            });
        }
    }
    out
}

/// The legacy copy is newer: the older one keeps a name in the stamp, then
/// the rename replaces it, so readers never see the path empty.
fn replace_older(root: &Path, stamp: &str, legacy: &Path, new: &Path) -> Status {
    let dir = backup_dir(root, stamp);
    let Some(name) = new.file_name() else {
        return Status::Refused("refused: no file name".to_string());
    };
    let parked = park_target(&dir, name);
    let replaced = std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::hard_link(new, &parked))
        .and_then(|()| std::fs::rename(legacy, new));
    if let Err(e) = replaced {
        // Either copy of the older bytes is whole; the extra name is harmless.
        return Status::Refused(format!("rename over new failed: {e}"));
    }
    crate::state_layout_undo::record(root, stamp, Action::Parked, new, &parked);
    crate::state_layout_undo::record(root, stamp, Action::Moved, legacy, new);
    Status::Moved
}

/// Legacy bytes then new bytes, through a tmp file in the new folder, fsync,
/// rename over the new file. The new file's mode carries over (same dir).
fn append_merge(legacy: &Path, new: &Path) -> std::io::Result<()> {
    let perms = std::fs::metadata(new)?.permissions();
    let tmp = new.with_extension(format!("migrating.{}", std::process::id()));
    let mut dst = std::fs::File::create(&tmp)?;
    // Streamed: the logs this merges are documented unbounded, and a full
    // read would spike the daemon's memory by both files' size.
    std::io::copy(&mut std::fs::File::open(legacy)?, &mut dst)?;
    std::io::copy(&mut std::fs::File::open(new)?, &mut dst)?;
    dst.sync_all()?;
    std::fs::set_permissions(&tmp, perms)?;
    std::fs::rename(&tmp, new)?;
    Ok(())
}

/// Rewrite `new` as the sorted union of two JSON string arrays. A file that
/// does not parse refuses the merge and leaves both inputs in place.
fn union_merge(legacy: &Path, new: &Path) -> std::io::Result<()> {
    let read = |p: &Path| -> std::io::Result<Vec<String>> {
        serde_json::from_slice(&std::fs::read(p)?).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{} is not a JSON array of strings", p.display()),
            )
        })
    };
    let ids: std::collections::BTreeSet<String> =
        read(legacy)?.into_iter().chain(read(new)?).collect();
    let perms = std::fs::metadata(new)?.permissions();
    let tmp = new.with_extension(format!("migrating.{}", std::process::id()));
    let mut dst = std::fs::File::create(&tmp)?;
    serde_json::to_writer(&mut dst, &ids)?;
    dst.sync_all()?;
    std::fs::set_permissions(&tmp, perms)?;
    std::fs::rename(&tmp, new)
}

fn mtime_of(p: &Path) -> std::time::SystemTime {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .unwrap_or(std::time::UNIX_EPOCH)
}

fn drain_legacy_children(root: &Path, legacy: &Path, stamp: &str, apply: bool) -> Vec<String> {
    let Some(folder) = legacy.file_name().and_then(|name| name.to_str()) else {
        return vec![legacy.display().to_string()];
    };
    let Ok(entries) = std::fs::read_dir(legacy) else {
        eprintln!(
            "state-root drain: kept {} (directory unreadable)",
            legacy.display()
        );
        return vec![legacy.display().to_string()];
    };
    let now = std::time::SystemTime::now();
    let mut remaining = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            remaining.push(legacy.display().to_string());
            continue;
        };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let park_reason = match folder {
            "cargo-build" => match quiet_untagged_tree(&path, now) {
                Ok(true) => Some("untagged cargo residue quiet past the age limit"),
                Ok(false) => None,
                Err(reason) => {
                    eprintln!("state-root drain: kept {} ({reason})", path.display());
                    remaining.push(name);
                    continue;
                }
            },
            "route-settings" if path.is_file() => match quiet_tree(&path, now) {
                Ok(true) => Some("route-settings file quiet past the age limit"),
                Ok(false) => None,
                Err(reason) => {
                    eprintln!("state-root drain: kept {} ({reason})", path.display());
                    remaining.push(name);
                    continue;
                }
            },
            "plugin-stage"
                if path.is_dir()
                    && (name.starts_with(".fno.new-") || name.starts_with(".fno.old-")) =>
            {
                match quiet_tree(&path, now) {
                    Ok(true) => Some("stale plugin-stage swap residue"),
                    Ok(false) => None,
                    Err(reason) => {
                        eprintln!("state-root drain: kept {} ({reason})", path.display());
                        remaining.push(name);
                        continue;
                    }
                }
            }
            _ => None,
        };
        let Some(reason) = park_reason else {
            let detail = if folder == "plugin-stage" {
                "live stage or unknown entry"
            } else {
                "tagged, recent, or unknown entry"
            };
            eprintln!("state-root drain: kept {} ({detail})", path.display());
            remaining.push(name);
            continue;
        };
        if !apply {
            eprintln!("state-root drain: would park {} ({reason})", path.display());
            remaining.push(name);
            continue;
        }
        match park_file_at(root, stamp, &path) {
            Ok(parked) => eprintln!("state-root drain: parked {} ({reason})", parked.display()),
            Err(error) => {
                eprintln!("state-root drain: kept {} ({error})", path.display());
                remaining.push(name);
            }
        }
    }
    remaining
}

fn quiet_untagged_tree(path: &Path, now: std::time::SystemTime) -> Result<bool, &'static str> {
    if contains_cache_tag(path)? {
        return Err("contains CACHEDIR.TAG");
    }
    quiet_tree(path, now)
}

fn contains_cache_tag(path: &Path) -> Result<bool, &'static str> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| "path unreadable")?;
    if metadata.file_type().is_symlink() {
        return Err("symlink is not safe to park");
    }
    if !metadata.is_dir() {
        return Ok(path.file_name().and_then(|n| n.to_str()) == Some("CACHEDIR.TAG"));
    }
    for entry in std::fs::read_dir(path).map_err(|_| "directory unreadable")? {
        let entry = entry.map_err(|_| "directory entry unreadable")?;
        if contains_cache_tag(&entry.path())? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn quiet_tree(path: &Path, now: std::time::SystemTime) -> Result<bool, &'static str> {
    fn newest(path: &Path, latest: &mut std::time::SystemTime) -> Result<(), &'static str> {
        let metadata = std::fs::symlink_metadata(path).map_err(|_| "path unreadable")?;
        if metadata.file_type().is_symlink() {
            return Err("symlink is not safe to park");
        }
        let modified = metadata.modified().map_err(|_| "mtime unavailable")?;
        *latest = (*latest).max(modified);
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path).map_err(|_| "directory unreadable")? {
                newest(
                    &entry.map_err(|_| "directory entry unreadable")?.path(),
                    latest,
                )?;
            }
        }
        Ok(())
    }

    let mut latest = std::time::SystemTime::UNIX_EPOCH;
    newest(path, &mut latest)?;
    let quiet = now.duration_since(latest).unwrap_or_default();
    Ok(quiet >= std::time::Duration::from_secs(LEGACY_DRAIN_AGE_SECS))
}

/// The run's backup folder: `backups/state-root-migration/<utc stamp>/`.
pub(crate) fn backup_dir(root: &Path, stamp: &str) -> PathBuf {
    root.join("backups")
        .join("state-root-migration")
        .join(stamp)
}

fn park_entry(root: &Path, stamp: &str, name: &str) -> Status {
    let p = root.join(name);
    if !p.exists() {
        return Status::Absent;
    }
    park_file(root, stamp, &p)
}

/// Rename one legacy path into the run's backup folder, returning the parked
/// path. Never deletes: a name collision in the same stamp gains `.1`, `.2`,
/// ... so a second pass over the same stamp never clobbers the first copy.
pub(crate) fn park_file_at(root: &Path, stamp: &str, legacy: &Path) -> Result<PathBuf, String> {
    let dir = backup_dir(root, stamp);
    let Some(name) = legacy.file_name() else {
        return Err("refused: no file name".to_string());
    };
    let target = park_target(&dir, name);
    match move_path(legacy, &target) {
        Ok(()) => {
            crate::state_layout_undo::record(root, stamp, Action::Parked, legacy, &target);
            Ok(target)
        }
        Err(e) => {
            // A failed park leaves no empty stamp behind.
            std::fs::remove_dir(&dir).ok();
            Err(format!("refused: {e}"))
        }
    }
}

/// A free name in the stamp. The manifest's own name is never free.
fn park_target(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let mut target = dir.join(name);
    let mut n = 0;
    while occupied(&target) || target == dir.join(MANIFEST_NAME) {
        n += 1;
        let mut os = name.to_os_string();
        os.push(format!(".{n}"));
        target = dir.join(os);
    }
    target
}

/// [`park_file_at`] as a [`Status`], for callers that only report the fold.
pub(crate) fn park_file(root: &Path, stamp: &str, legacy: &Path) -> Status {
    match park_file_at(root, stamp, legacy) {
        Ok(_) => Status::Parked,
        Err(e) => Status::Refused(e),
    }
}

/// Single-`*` glob match: prefix and suffix around the star. Enough for the
/// table's residue rows; no dependency.
fn glob_matches(root: &Path, pattern: &str) -> Vec<String> {
    let Some((prefix, suffix)) = pattern.split_once('*') else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let Ok(read) = std::fs::read_dir(root) else {
        return out;
    };
    for entry in read.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.len() >= prefix.len() + suffix.len()
            && name.starts_with(prefix)
            && name.ends_with(suffix)
        {
            out.push(name.to_string());
        }
    }
    out.sort();
    out
}

/// A stamp no earlier pass used: a reverse by stamp must name one pass.
fn fresh_stamp(root: &Path) -> String {
    let base = utc_stamp();
    let mut stamp = base.clone();
    let mut n = 1;
    while backup_dir(root, &stamp).exists() {
        n += 1;
        stamp = format!("{base}-{n}");
    }
    stamp
}

fn utc_stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    // Civil-from-days (Howard Hinnant's algorithm); no chrono dependency.
    let days = (now / 86_400) as i64;
    let secs = (now % 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        y,
        m,
        d,
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// The daemon bin calls this once at startup, BEFORE `daemon::run` opens a
/// store: one apply pass over the state root. Best effort - a refusal only
/// prints, and the daemon's reclaim lane retries it (law: the mover runs
/// from the daemon, never an operator command).
pub fn run_at_daemon_start(home: &crate::paths::AgentsHome) {
    let root = crate::reclaim::reclaim_state_root(home);
    let receipt = migrate(&root, true);
    if receipt.refused_count() > 0 {
        eprintln!(
            "fno-agent-daemon: state-root migration: {}",
            receipt.summary()
        );
    }
}

/// The rollback. A stamp restores what that pass recorded. A folder name
/// swaps its `dir` row's ends and the same mover (merge lane included)
/// carries it home. Both record a hold. A name that is neither is an error,
/// so a typo never reads as a clean rollback.
fn migrate_reverse(root: &Path, names: &[String], apply: bool) -> Result<Receipt, String> {
    let _pass = if apply {
        crate::state_layout_undo::lock_root(root)
    } else {
        None
    };
    let mut folders = Vec::new();
    let mut stamps = Vec::new();
    for name in names {
        if crate::state_layout_undo::is_stamp(root, name) {
            stamps.push(name);
            continue;
        }
        let row = find(name)
            .filter(|r| r.kind == Kind::Dir && r.legacy != r.new)
            .ok_or_else(|| format!("no stamp with a manifest and no moved dir row named {name}"))?;
        folders.push(row);
    }
    let mut receipt = Receipt::default();
    for from_stamp in stamps {
        let stamp = fresh_stamp(root);
        let part = crate::state_layout_undo::reverse_stamp(root, from_stamp, &stamp, apply)
            .map_err(|e| e.to_string())?;
        receipt.entries.extend(part.entries);
    }
    for row in folders {
        let stamp = fresh_stamp(root);
        receipt.entries.push(Entry {
            legacy: row.new.clone(),
            status: reverse_folder(root, row, &stamp, apply),
        });
    }
    Ok(receipt)
}

/// One folder home, held before it moves.
fn reverse_folder(root: &Path, row: &Row, stamp: &str, apply: bool) -> Status {
    let swapped = Row {
        legacy: row.new.clone(),
        new: row.legacy.clone(),
        ..row.clone()
    };
    let now = home_of(root, &row.new);
    let home = root.join(&row.legacy);
    if !MERGE_FOLDERS.contains(&row.legacy.as_str()) {
        for child in std::fs::read_dir(&now).into_iter().flatten().flatten() {
            let back = home.join(child.file_name());
            if occupied(&back) {
                let clash = crate::state_layout_move::MoveError::Occupied {
                    from: child.path(),
                    to: back,
                };
                return Status::Refused(format!("a reverse never overwrites: {clash}"));
            }
        }
    }
    if !apply {
        return migrate_dir(root, &swapped, false, stamp);
    }
    let held = Holds::load(root).and_then(|mut holds| {
        let added = holds.add(root, [row.legacy.clone()])?;
        Ok((holds, added))
    });
    let (mut holds, added) = match held {
        Ok(held) => held,
        Err(e) => return Status::Refused(format!("the hold was not recorded: {e}")),
    };
    let status = migrate_dir(root, &swapped, true, stamp);
    if matches!(status, Status::Pending(_)) && !added.is_empty() {
        if let Err(e) = holds.drop_names(root, &added) {
            return Status::Refused(format!("nothing moved and the hold stays: {e}"));
        }
        return status;
    }
    if let Some(parent) = now.parent() {
        if parent.starts_with(root) && parent != root && parent.parent() != Some(root) {
            crate::state_layout_undo::remove_if_empty(root, stamp, parent);
        }
    }
    status
}

/// What one `state migrate` call asks for.
enum Ask {
    Forward,
    Release(Vec<String>),
    Reverse(Vec<String>),
}

fn parse_ask(args: &[String]) -> Result<(bool, Ask), &'static str> {
    let (mut apply, mut reverse) = (false, false);
    let mut names = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--apply" => apply = true,
            "--reverse" => reverse = true,
            other if crate::json_output::is_flag(other) => {}
            other if other.starts_with('-') => return Err("unknown flag"),
            other => names.push(other.to_string()),
        }
    }
    let ask = match (reverse, names.is_empty()) {
        (true, true) => return Err("--reverse needs at least one folder name or stamp"),
        (true, false) => Ask::Reverse(names),
        (false, true) => Ask::Forward,
        (false, false) if apply => Ask::Release(names),
        (false, false) => return Err("a name clears a hold, and that needs --apply"),
    };
    Ok((apply, ask))
}

/// `fno-agent state migrate [--apply [<held name>...]] [--reverse
/// <name|stamp>...] [--json|-J]`: dry run by default, and a dry run writes
/// nothing. A name after `--apply` clears that hold. Resolves the state root
/// the way every other state-root reader does.
pub fn run_migrate_cli(args: &[String]) -> i32 {
    let (apply, ask) = match parse_ask(args) {
        Ok(asked) => asked,
        Err(why) => {
            eprintln!("fno-agent state migrate: {why}: {}", args.join(" "));
            return 2;
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let root = crate::agents_config::state_dir(&cwd).unwrap_or_else(|| {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        home.join(".fno")
    });
    let receipt = match ask {
        Ask::Forward => migrate(&root, apply),
        Ask::Release(names) => match crate::state_layout_undo::release(&root, &names) {
            Ok(()) => migrate(&root, apply),
            Err(e) => {
                eprintln!("fno-agent state migrate: {e}");
                return 2;
            }
        },
        Ask::Reverse(names) => match migrate_reverse(&root, &names, apply) {
            Ok(receipt) => receipt,
            Err(e) => {
                eprintln!("fno-agent state migrate: {e}");
                return 2;
            }
        },
    };
    print_receipt(&root, &receipt, apply, crate::json_output::requested(args));
    if receipt.refused_count() > 0 {
        1
    } else {
        0
    }
}

fn print_receipt(root: &Path, receipt: &Receipt, apply: bool, json: bool) {
    if json {
        let entries: Vec<String> = receipt
            .entries
            .iter()
            .map(|e| {
                let detail = match e.status.detail() {
                    Some(d) => format!(",\"detail\":\"{}\"", json_escape(d)),
                    None => String::new(),
                };
                format!(
                    "{{\"legacy\":\"{}\",\"status\":\"{}\"{}}}",
                    json_escape(&e.legacy),
                    e.status.word(),
                    detail
                )
            })
            .collect();
        println!(
            "{{\"root\":\"{}\",\"pending\":{},\"entries\":[{}]}}",
            json_escape(&root.display().to_string()),
            receipt.pending_count(),
            entries.join(",")
        );
        return;
    }
    for e in &receipt.entries {
        match e.status.detail() {
            Some(d) => println!("  {}: {} ({})", e.status.word(), e.legacy, d),
            None => println!("  {}: {}", e.status.word(), e.legacy),
        }
    }
    println!(
        "state migrate ({}): {}",
        if apply { "applied" } else { "dry run" },
        receipt.summary()
    );
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
#[path = "state_layout_tests.rs"]
mod tests;
