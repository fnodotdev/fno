//! The fleet signal table: every fleet problem is a condition, declared as
//! one row, and one store decides when it speaks. A condition speaks when
//! its key opens, when its state changes, and when its receipt deadline
//! passes with the state unchanged. Every other repeat is quiet: a
//! condition that fires a hundred times with the same text is one notice.
//!
//! The rows are built in, so a fresh install needs no config. A project
//! overrides a row's receipt under `[signal.conditions.<name>]`:
//!
//! ```toml
//! [signal.conditions.notice-route]
//! receipt_s = 43200
//! ```
//!
//! The store is `<agents home>/conditions/open.json`: condition key -> the state it
//! last spoke, its owner, and when it opened and last spoke. Every write
//! prunes the keys whose receipt passed and the keys quiet for a week.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One condition row. The descriptive fields are the table the doc page
/// shows: what reads the world, what keys one open condition, which holds
/// it respects, who acts, where it starts on the ladder, what the engine
/// may do, and what closes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Condition {
    pub name: &'static str,
    pub detect: &'static str,
    pub key: &'static str,
    pub respects: &'static str,
    pub owner: &'static str,
    pub severity: &'static str,
    pub remedy: &'static str,
    /// Seconds an unchanged open condition stays quiet before it speaks
    /// again. 0 never speaks again until the state changes or it resolves.
    pub receipt_s: i64,
    pub resolve: &'static str,
}

pub const HELP: &str = "help";
pub const NOTICE_ROUTE: &str = "notice-route";
pub const PROVIDER_CAP: &str = "provider-cap";
pub const LANE_HEADROOM_LOW: &str = "lane-headroom-low";
pub const SESSION_ZOMBIE: &str = "session-zombie";
pub const NODE_STALE_BEFORE_DISPATCH: &str = "node-stale-before-dispatch";
pub const ASK_NOT_SURFACED: &str = "ask-not-surfaced";
pub const MERGED_NOT_LIVE: &str = "merged-not-live";

/// The built-in table, one row per condition an arm reads.
pub const TABLE: [Condition; 8] = [
    Condition {
        name: HELP,
        detect: "a <help> tag or RESULT: BLOCKED in a stopping turn",
        key: "help:<node, else run>:<class>",
        respects: "a live ruling on the node",
        owner: "the help route: the session, its holder, its lead, or the ladder",
        severity: "owner",
        remedy: "the class route: in-session block, timer wake, or off-session mail",
        receipt_s: 0,
        resolve: "a different reason, or a route that still climbs",
    },
    Condition {
        name: NOTICE_ROUTE,
        detect: "a reconcile or orphan-plan warning, or a folded failure",
        key: "sha256 of kind:node:cause",
        respects: "settled nodes",
        owner: "the owner ladder's scope",
        severity: "lead",
        remedy: "one mail to the scope's lead, else a question page",
        receipt_s: 86_400,
        resolve: "the receipt window passes",
    },
    Condition {
        name: PROVIDER_CAP,
        detect: "a fresh capped tail on a provider lane's members",
        key: "provider-cap:<provider>:<reset epoch>",
        respects: "the provider-cap mode and the user's away hours",
        owner: "the leads of the capped members",
        severity: "lead",
        remedy: "park, triage, ask, or move the members off the lane",
        receipt_s: 0,
        resolve: "the lane returns",
    },
    Condition {
        name: LANE_HEADROOM_LOW,
        detect: "a lane's quota read is LOW or EXHAUSTED with accounts.quota.observe on",
        key: "lane-headroom-low:<provider>:<reset epoch>",
        respects: "a pinned launch, a p0 node and a deferring window",
        owner: "the dispatcher",
        severity: "journal",
        remedy: "route the new spawn to the fallback lane",
        receipt_s: 0,
        resolve: "the window resets: a new reset epoch is a new key",
    },
    Condition {
        name: SESSION_ZOMBIE,
        detect:
            "a row served orphaned or harness_error, quiet for an hour, on a done or unclaimed node",
        key: "session-zombie:<row label>",
        respects: "open work on the node and a live holder pid",
        owner: "the daemon",
        severity: "journal",
        remedy: "release the row's claims by holder lookup so the retire pass reaps it",
        receipt_s: 0,
        resolve: "the row retires",
    },
    Condition {
        name: NODE_STALE_BEFORE_DISPATCH,
        detect: "a bug node over 7 days old whose cited paths a merged PR changed, with no recurrence since",
        key: "node-stale-before-dispatch:<node>",
        respects: "a node with a live claim and a node whose recurrence cannot be read",
        owner: "the dispatcher",
        severity: "journal",
        remedy: "close the node with the PR evidence and skip the worker",
        receipt_s: 0,
        resolve: "the node closes: reopening it is a new decision",
    },
    Condition {
        name: ASK_NOT_SURFACED,
        detect: "an open operator_question in a project journal with no recall-index row after 5 minutes",
        key: "ask-not-surfaced:<question id>",
        respects: "a question younger than 5 minutes and one that is closed",
        owner: "the daemon",
        severity: "owner mail",
        remedy: "write the index row when the question is complete, and tell the asker",
        receipt_s: 0,
        resolve: "the index holds the row, or the asker files it again complete",
    },
    Condition {
        name: MERGED_NOT_LIVE,
        detect: "the deployed fno-agent's crates rev is an ancestor of the source checkout's",
        key: "merged-not-live:<deployed crates rev>",
        respects: "one CI publish cycle of grace, and the autonomy restart policy",
        owner: "the daemon",
        severity: "daemon",
        remedy: "install the CI-published build, then restart the daemon; never compile",
        receipt_s: 0,
        resolve: "the deployed rev matches the source rev",
    },
];

/// A key quiet this long is dropped, so a store never grows past the
/// conditions the fleet still carries. A dropped key that recurs speaks
/// once more, one reminder a week.
const STALE_S: i64 = 7 * 86_400;

/// The row named `name` with the config overlay applied. An unknown name
/// is a caller bug and reads as a row that always speaks.
pub fn condition(name: &str, cwd: &Path) -> Condition {
    let mut row = TABLE
        .iter()
        .find(|c| c.name == name)
        .cloned()
        .unwrap_or(Condition {
            name: "unknown",
            receipt_s: 1,
            ..TABLE[0].clone()
        });
    if let Some(receipt) =
        crate::agents_config::config_lookup(cwd, &["signal", "conditions", name, "receipt_s"])
            .and_then(|v| v.as_integer())
            .filter(|s| *s >= 0)
    {
        row.receipt_s = receipt;
    }
    row
}

/// One open condition as the store holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Open {
    pub condition: String,
    pub state: String,
    #[serde(default)]
    pub owner: String,
    pub opened: i64,
    pub spoke: i64,
    #[serde(default)]
    pub receipt_s: i64,
}

/// One read of the store: every decision in a pass weighs this map.
#[derive(Debug, Clone, Default)]
pub struct Snapshot(BTreeMap<String, Open>);

impl Snapshot {
    /// True when `key` is open with this `state` and its receipt has not
    /// passed: speaking now would repeat it.
    pub fn quiet(&self, key: &str, state: &str, now: i64) -> bool {
        self.0
            .get(key)
            .is_some_and(|o| o.state == state && (o.receipt_s <= 0 || now - o.spoke < o.receipt_s))
    }

    /// When `key` opened with this `state`, or None when it is not open.
    pub fn opened(&self, key: &str, state: &str) -> Option<i64> {
        self.0
            .get(key)
            .filter(|o| o.state == state)
            .map(|o| o.opened)
    }

    /// Open conditions per owner for one condition name, counting only the
    /// keys still inside their receipt window.
    pub fn open_counts(&self, name: &str, now: i64) -> BTreeMap<String, u32> {
        let mut out = BTreeMap::new();
        for o in self.0.values().filter(|o| o.condition == name) {
            if o.receipt_s <= 0 || now - o.spoke < o.receipt_s {
                *out.entry(o.owner.clone()).or_insert(0) += 1;
            }
        }
        out
    }

    /// The key spoke `state` now. An unchanged state keeps its open time.
    fn put(&mut self, cond: &Condition, key: &str, state: &str, owner: &str, now: i64) {
        let opened = self
            .0
            .get(key)
            .filter(|o| o.state == state)
            .map_or(now, |o| o.opened);
        self.0.insert(
            key.to_string(),
            Open {
                condition: cond.name.to_string(),
                state: state.to_string(),
                owner: owner.to_string(),
                opened,
                spoke: now,
                receipt_s: cond.receipt_s,
            },
        );
    }

    fn prune(&mut self, now: i64) {
        self.0.retain(|_, o| {
            let age = now - o.spoke;
            age < STALE_S && (o.receipt_s <= 0 || age < o.receipt_s)
        });
    }
}

/// The open-condition store. Every write is one locked read-modify-write.
#[derive(Debug, Clone)]
pub struct Store {
    path: PathBuf,
}

impl Store {
    /// The store inside the agents home, or None when a test declared no
    /// home: the caller then speaks every time.
    pub fn from_env() -> Option<Store> {
        crate::paths::AgentsHome::from_env_opt().map(|home| Store::for_home(&home))
    }

    /// The store inside an explicit agents home: `<home>/conditions`.
    pub fn for_home(home: &crate::paths::AgentsHome) -> Store {
        Store::at(home.root().join("conditions"))
    }

    pub fn at(dir: impl Into<PathBuf>) -> Store {
        Store {
            path: dir.into().join("open.json"),
        }
    }

    /// The store as one snapshot. A missing or malformed file reads empty:
    /// the store is dedup memory, never truth.
    pub fn read(&self) -> Snapshot {
        let map = std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        Snapshot(map)
    }

    fn write(&self, snap: &Snapshot) {
        let tmp = self.path.with_extension("json.tmp");
        let written = self
            .path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .map_err(|e| e.to_string())
            .and_then(|()| serde_json::to_string(&snap.0).map_err(|e| e.to_string()))
            .and_then(|body| std::fs::write(&tmp, body).map_err(|e| e.to_string()))
            .and_then(|()| std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string()));
        if let Err(e) = written {
            eprintln!("signal: store write failed (non-fatal): {e}");
        }
    }

    /// Run `f` over the snapshot under the store lock and write the result.
    /// A lock that cannot be taken skips the write: a lost record speaks
    /// once more, and a racing write can never erase another key.
    fn update<T>(&self, now: i64, f: impl FnOnce(&mut Snapshot) -> T) -> Option<T> {
        let lock = crate::gh_budget::lock_path(&self.path);
        let _guard = match crate::gh_budget::FileLock::try_acquire(&lock) {
            Ok(g) => g,
            Err(e) => {
                eprintln!("signal: store lock skipped (non-fatal): {e}");
                return None;
            }
        };
        let mut snap = self.read();
        snap.prune(now);
        let out = f(&mut snap);
        self.write(&snap);
        Some(out)
    }

    /// Record that `keys` spoke `state` to `owner` now.
    pub fn record(&self, cond: &Condition, keys: &[String], state: &str, owner: &str, now: i64) {
        self.update(now, |snap| {
            for key in keys {
                snap.put(cond, key, state, owner, now);
            }
        });
    }

    /// Decide and record in one lock: true when `key` speaks now, and the
    /// store then holds `state` as its spoken state. A store that cannot be
    /// locked speaks.
    pub fn speak(&self, cond: &Condition, key: &str, state: &str, owner: &str, now: i64) -> bool {
        self.update(now, |snap| {
            let speaks = !snap.quiet(key, state, now);
            if speaks {
                snap.put(cond, key, state, owner, now);
            }
            speaks
        })
        .unwrap_or(true)
    }

    /// Close `key`: the next occurrence opens it again and speaks.
    pub fn resolve(&self, key: &str, now: i64) {
        self.update(now, |snap| {
            snap.0.remove(key);
        });
    }
}

/// Seconds since the epoch.
pub fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "signal_tests.rs"]
mod tests;
