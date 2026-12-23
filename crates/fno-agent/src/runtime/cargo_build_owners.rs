//! Which build folders each registered tree owns, kept between sweeps.
//!
//! The `cargo_build_dirs` sweep needs the owner of every folder before it may
//! call one an orphan, and only cargo can name them: two launches for each
//! manifest of each tree. An answer changes with the files and values it was
//! read from, so each one is stored under a fingerprint of those, and a sweep
//! asks cargo only for a tree whose fingerprint is new. A sweep that runs out
//! of time keeps what it learned, so the next one gets further.
//!
//! The same file records when the size cap last ran, for `fno doctor`.
use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use crate::cargo_build_dirs::{answer_tree, cargo_bin, workspace_manifests, TreeAnswer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// `fno doctor` names a cap that has not run for this long.
const CAP_LATE: Duration = Duration::from_secs(24 * 3600);

/// Files cargo looks for in a folder and in every folder above it.
const LOOKED_UP: [&str; 5] = [
    "Cargo.toml",
    ".cargo/config.toml",
    ".cargo/config",
    "rust-toolchain.toml",
    "rust-toolchain",
];

/// Values outside any file that move a build folder or change the cargo.
const ENV: [&str; 7] = [
    "HOME",
    "CARGO",
    "CARGO_HOME",
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_TARGET_DIR",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
];

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Store {
    trees: BTreeMap<String, Kept>,
    /// By fno build base: one lane run sweeps each base on its own.
    caps: BTreeMap<String, Cap>,
}

/// The size cap of one build base. Only an apply run writes it.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Cap {
    /// Unix seconds of the last sweep that read every size. The first sweep
    /// sets it too, so a new machine has a day before it reads late.
    ran_at: u64,
    /// Bytes a first cut would remove, while it waits for a person.
    waiting_bytes: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    fingerprint: String,
    answer: TreeAnswer,
}

/// The manifest cargo could not answer for.
#[derive(Debug)]
pub(crate) struct Unanswered(pub(crate) String);

pub(crate) struct Owners {
    path: Option<PathBuf>,
    store: Store,
    fno_base: PathBuf,
    /// `cargo --version`. Without it nothing is kept: a new cargo can name
    /// the folders in another way.
    version: Option<String>,
}

fn store_path(home: &crate::paths::AgentsHome) -> PathBuf {
    crate::state_layout::place(&crate::reclaim::reclaim_state_root(home), "reclaim")
        .join("cargo-build-owners.json")
}

/// A missing or damaged store reads as empty, and every tree is asked again.
fn load(path: &Path) -> Store {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn unix_secs(at: SystemTime) -> u64 {
    at.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn cargo_version() -> Option<String> {
    let mut cmd = std::process::Command::new(cargo_bin()?);
    let out = cmd.arg("--version").output_bounded(LOCAL_SECS).ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !text.is_empty()).then_some(text)
}

impl Owners {
    /// The production store; `None` keeps nothing (no state root is declared).
    pub(crate) fn default_path() -> Option<PathBuf> {
        crate::paths::AgentsHome::from_env_opt().map(|home| store_path(&home))
    }

    pub(crate) fn open(path: Option<PathBuf>, fno_base: &Path) -> Self {
        Self {
            store: path.as_deref().map(load).unwrap_or_default(),
            version: path.is_some().then(cargo_version).flatten(),
            path,
            fno_base: fno_base.to_path_buf(),
        }
    }

    /// The kept answer when nothing it was read from has changed, else cargo's.
    pub(crate) fn answer(&mut self, tree: &Path) -> Result<TreeAnswer, Unanswered> {
        let key = tree.to_string_lossy().into_owned();
        if let Some(kept) = self.store.trees.get(&key) {
            if self.fingerprint(tree, &kept.answer.manifests).as_ref() == Some(&kept.fingerprint) {
                return Ok(kept.answer.clone());
            }
        }
        let before = self.fingerprint(tree, &[]);
        let answer = answer_tree(tree, &self.fno_base).map_err(Unanswered)?;
        self.store.trees.remove(&key);
        // A file that changed while cargo ran leaves no answer behind.
        if before.is_some() && before == self.fingerprint(tree, &[]) {
            if let Some(fingerprint) = self.fingerprint(tree, &answer.manifests) {
                let answer = answer.clone();
                self.store.trees.insert(
                    key,
                    Kept {
                        fingerprint,
                        answer,
                    },
                );
            }
        }
        Ok(answer)
    }

    /// Everything a tree's answer was read from, absent files included. `None`
    /// means the answer cannot be kept: a file did not read, a workspace lists
    /// `members`, whose patterns can match a folder nobody has made yet, or a
    /// config names an `include`, a file this list does not hold.
    fn fingerprint(&self, tree: &Path, packages: &[PathBuf]) -> Option<String> {
        let mut files: BTreeSet<PathBuf> = BTreeSet::new();
        let manifests = workspace_manifests(tree);
        for manifest in manifests.iter().chain(packages) {
            files.insert(manifest.clone());
            for dir in manifest.ancestors().skip(1) {
                files.extend(LOOKED_UP.iter().map(|name| dir.join(name)));
            }
        }
        // Cargo reads its config from the folder it is started in.
        for dir in std::env::current_dir().ok()?.ancestors() {
            files.extend(LOOKED_UP.iter().skip(1).map(|name| dir.join(name)));
        }
        let cargo_home = std::env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cargo")));
        for name in ["config.toml", "config"] {
            files.extend(cargo_home.as_ref().map(|home| home.join(name)));
        }

        let mut hash = Sha256::new();
        let mut add = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        };
        add(self.version.as_ref()?.as_bytes());
        add(self.fno_base.to_string_lossy().as_bytes());
        for name in ENV {
            add(format!("{:?}", std::env::var_os(name)).as_bytes());
        }
        for manifest in &manifests {
            add(manifest.to_string_lossy().as_bytes());
        }
        for file in files {
            add(file.to_string_lossy().as_bytes());
            match std::fs::read(&file) {
                Ok(bytes) => {
                    let elsewhere = match file.file_name().and_then(|n| n.to_str()) {
                        Some("Cargo.toml") => "members",
                        _ => "include",
                    };
                    if String::from_utf8_lossy(&bytes).contains(elsewhere) {
                        return None;
                    }
                    add(b"file");
                    add(&bytes);
                }
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                    add(b"absent")
                }
                Err(_) => return None,
            }
        }
        Some(format!("{:x}", hash.finalize()))
    }

    /// Store the answers of every tree still on disk. `waiting` is `None` for a
    /// dry run, which says nothing about the cap. For an apply run it holds the
    /// bytes that wait for a person, or `None` when a size was not read and the
    /// cap had nothing to judge.
    pub(crate) fn save(mut self, now: SystemTime, waiting: Option<Option<u64>>) {
        let Some(path) = &self.path else {
            return;
        };
        self.store.trees.retain(|tree, _| Path::new(tree).is_dir());
        // Another sweep can have ended since this one opened the store.
        self.store.caps = load(path).caps;
        self.store.caps.retain(|base, _| Path::new(base).is_dir());
        if let Some(waiting) = waiting {
            let base = self.fno_base.to_string_lossy().into_owned();
            let cap = self.store.caps.entry(base).or_default();
            if waiting.is_some() || cap.ran_at == 0 {
                cap.ran_at = unix_secs(now);
            }
            cap.waiting_bytes = waiting.unwrap_or(cap.waiting_bytes);
        }
        let Ok(bytes) = serde_json::to_vec(&self.store) else {
            return;
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        if std::fs::write(&tmp, bytes).is_err() || std::fs::rename(&tmp, path).is_err() {
            eprintln!("cargo-build-dirs: cannot keep owners at {}", path.display());
            std::fs::remove_file(&tmp).ok();
        }
    }
}

/// What `fno doctor` says about the build-folder cap, `None` when it runs.
pub fn cap_warning() -> Option<String> {
    warning(&load(&Owners::default_path()?), SystemTime::now())
}

/// The worst base speaks: the largest cut that waits, else the oldest cap.
fn warning(store: &Store, now: SystemTime) -> Option<String> {
    let (base, cap) = store
        .caps
        .iter()
        .max_by_key(|(_, cap)| (cap.waiting_bytes, std::cmp::Reverse(cap.ran_at)))?;
    if cap.waiting_bytes > 0 {
        return Some(format!(
            "the cargo build folders of {base} need a first cut of {} GB, which waits for a person. See the list: fno-agent reclaim cargo-build-dirs. Fix: add --apply",
            cap.waiting_bytes >> 30
        ));
    }
    let late = unix_secs(now).saturating_sub(cap.ran_at);
    (late >= CAP_LATE.as_secs()).then(|| {
        format!(
            "the size cap of the cargo build folders of {base} has not run for {} hours: each sweep ended before it had read every size. Fix: fno-agent reclaim cargo-build-dirs --apply",
            late / 3600
        )
    })
}

#[cfg(test)]
#[path = "cargo_build_owners_tests.rs"]
mod tests;
