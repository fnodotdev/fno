//! The one config file that can grant access or widen what fno may do.
//!
//! Two kinds of key live here. The grant lists, `web.invites` and
//! `attention.sinks`, come from the trusted file alone, so a served or cloned
//! folder cannot invite a login, add a bearer or choose where a secret is
//! sent. The authority keys (approvals, guards, autonomy, dispatch, routing,
//! accounts and review identity) may also read a project value, but only
//! where it narrows what the trusted file allows: [`TrustedKey::tighten`]
//! holds that rule for every reader. The file is the one `fno config set`
//! writes, so a revoke lands where the readers look. An environment in which
//! those two would differ names no file at all.
//!
//! The tables that shape how an agent starts work the other way round: a
//! project file sets only what [`PROJECT_LAUNCH_KEYS`] names, and a new key
//! is closed until it is added there.
//! The fno crate compiles a generated copy (`build.rs` `sync_module_copy`;
//! refreshable without a build through `scripts/regen-generated-copies.py`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use toml::Value;

/// A key whose project value is either ignored or can only narrow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrustedKey {
    WebInvites,
    AttentionSinks,
    ApprovalPrincipals,
    StateDir,
    GuardsPreset,
    EventRules,
    AutonomyMode,
    AutonomyAllow,
    AutonomyEnabled,
    DispatchAllowedCommands,
    DispatchCommandRegistry,
    DispatchCommand,
    RoutingProviders,
    RoutingExtraEnv,
    AccountsRecords,
    AccountsCombos,
    AccountsFailover,
    AccountsActive,
    AccountsActiveCombo,
    AccountsAutoSwitch,
    ReviewBotIdentity,
    ReviewBotTokenEnv,
    ReviewPeerIdentity,
    ReviewPeerTokenEnv,
}

/// How a project value of one key counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// A list of grants the trusted file alone holds.
    Rows,
    /// Only the trusted file counts.
    MachineOnly,
    /// Words from strictest to loosest. A project word counts when it is at
    /// least as strict as the trusted one; a word outside the order reads as
    /// the strictest.
    Order(&'static [&'static str]),
    /// A project `false` counts; a project `true` never turns on what the
    /// trusted file leaves off.
    FalseWins,
    /// A project list, or table of lists, counts only when every entry is one
    /// the trusted value already grants.
    Subset,
    /// A project value counts only when it names an entry the trusted file
    /// defines.
    Names,
}

impl TrustedKey {
    pub const ALL: [Self; 24] = [
        Self::WebInvites,
        Self::AttentionSinks,
        Self::ApprovalPrincipals,
        Self::StateDir,
        Self::GuardsPreset,
        Self::EventRules,
        Self::AutonomyMode,
        Self::AutonomyAllow,
        Self::AutonomyEnabled,
        Self::DispatchAllowedCommands,
        Self::DispatchCommandRegistry,
        Self::DispatchCommand,
        Self::RoutingProviders,
        Self::RoutingExtraEnv,
        Self::AccountsRecords,
        Self::AccountsCombos,
        Self::AccountsFailover,
        Self::AccountsActive,
        Self::AccountsActiveCombo,
        Self::AccountsAutoSwitch,
        Self::ReviewBotIdentity,
        Self::ReviewBotTokenEnv,
        Self::ReviewPeerIdentity,
        Self::ReviewPeerTokenEnv,
    ];

    pub fn dotted(self) -> &'static str {
        match self {
            Self::WebInvites => "web.invites",
            Self::AttentionSinks => "attention.sinks",
            Self::ApprovalPrincipals => "approvals.authorized_principals",
            Self::StateDir => "state_dir",
            Self::GuardsPreset => "guards.preset",
            Self::EventRules => "event_rules",
            Self::AutonomyMode => "autonomy.mode",
            Self::AutonomyAllow => "autonomy.allow",
            Self::AutonomyEnabled => "autonomy.enabled",
            Self::DispatchAllowedCommands => "dispatch.allowed_commands",
            Self::DispatchCommandRegistry => "dispatch.command_registry",
            Self::DispatchCommand => "dispatch.command",
            Self::RoutingProviders => "model_routing.providers",
            Self::RoutingExtraEnv => "model_routing.extra_env",
            Self::AccountsRecords => "accounts.records",
            Self::AccountsCombos => "accounts.combos",
            Self::AccountsFailover => "accounts.failover",
            Self::AccountsActive => "accounts.active",
            Self::AccountsActiveCombo => "accounts.active_combo",
            Self::AccountsAutoSwitch => "accounts.auto_switch",
            Self::ReviewBotIdentity => "review.bot_identity",
            Self::ReviewBotTokenEnv => "review.bot_token_env",
            Self::ReviewPeerIdentity => "review.peer_identity",
            Self::ReviewPeerTokenEnv => "review.peer_token_env",
        }
    }

    pub fn rule(self) -> Rule {
        match self {
            Self::WebInvites | Self::AttentionSinks => Rule::Rows,
            Self::GuardsPreset => Rule::Order(&["strict", "standard", "off"]),
            Self::AutonomyMode => Rule::Order(&["ask", "balanced", "yolo"]),
            Self::AutonomyEnabled | Self::AccountsAutoSwitch => Rule::FalseWins,
            Self::ApprovalPrincipals | Self::AutonomyAllow | Self::DispatchAllowedCommands => {
                Rule::Subset
            }
            Self::AccountsActive | Self::AccountsActiveCombo => Rule::Names,
            _ => Rule::MachineOnly,
        }
    }

    fn parts(self) -> std::str::Split<'static, char> {
        self.dotted().split('.')
    }

    /// True when no reader of this key takes a project value.
    pub fn machine_only(self) -> bool {
        matches!(self.rule(), Rule::Rows | Rule::MachineOnly)
    }

    /// True when a project write of this key refuses and a save goes to the
    /// trusted file. `state_dir` binds only the approvals store here: its
    /// other readers still take a per-project root, so a project may write it.
    pub fn refuses_project_write(self) -> bool {
        self.machine_only() && self != Self::StateDir
    }

    /// The line a project write of a machine-only key refuses with.
    pub fn project_write_refusal(self) -> String {
        let name = self.dotted();
        let mut text = format!(
            "{name} is set by the machine config only, so a project file cannot set it. Nothing was written."
        );
        if self.suggests_global_write() {
            text.push_str(&format!(
                " Set it for this machine: fno config set {name} '<value>'"
            ));
        }
        text
    }

    /// Whether a line about this key may name the global write. One machine
    /// table that reaches every worker on it is never offered as a copy
    /// target.
    pub fn suggests_global_write(self) -> bool {
        !matches!(self, Self::RoutingExtraEnv | Self::AccountsRecords)
    }

    /// The machine-only key a write at `parts` changes: the key, a part of
    /// it, or a table that holds it. A key a project may narrow is not one.
    pub fn covering(parts: &[String]) -> Option<Self> {
        Self::ALL
            .into_iter()
            .filter(|key| key.refuses_project_write())
            .find(|key| {
                let own: Vec<&str> = key.parts().collect();
                parts.iter().zip(own).all(|(part, own)| part == own)
            })
    }

    /// What a project value leaves in force over `machine`, the trusted value
    /// or the shipped default. `known` answers whether a [`Rule::Names`]
    /// value names an entry the trusted file defines.
    pub fn tighten(
        self,
        machine: Option<&Value>,
        project: &Value,
        known: &dyn Fn(&str) -> bool,
    ) -> Tightened {
        let counts = |value: Value| Tightened {
            value: Some(value),
            ignored: false,
        };
        let ignored = Tightened {
            value: machine.cloned(),
            ignored: true,
        };
        match self.rule() {
            Rule::Rows | Rule::MachineOnly => ignored,
            Rule::Order(order) => {
                let rank = |value: &Value| {
                    value
                        .as_str()
                        .and_then(|word| order.iter().position(|o| *o == word.trim()))
                        .unwrap_or(0)
                };
                // No machine value and no default: the strictest word is
                // the ceiling, so a reader that forgets its default reads
                // strict.
                let ceiling = machine.map_or(0, rank);
                let at = rank(project);
                // The canonical word, never the project's own text: a reader
                // that parses the raw text by other rules could read it looser.
                match order.get(at) {
                    Some(word) if at <= ceiling => counts(Value::String(word.to_string())),
                    _ => ignored,
                }
            }
            Rule::FalseWins => {
                let on = |value: &Value| value.as_bool() == Some(true);
                if !on(project) {
                    counts(Value::Boolean(false))
                } else if machine.is_some_and(on) {
                    counts(Value::Boolean(true))
                } else {
                    ignored
                }
            }
            Rule::Subset => match narrowed(machine, project) {
                Some(value) => counts(value),
                None => ignored,
            },
            Rule::Names => match project.as_str() {
                Some(name) if known(name) => counts(project.clone()),
                _ => ignored,
            },
        }
    }

    /// The value a reader takes when the trusted file cannot be read: the
    /// strictest word, `false`, no entries, or nothing at all.
    pub fn denied(self) -> Option<Value> {
        match self.rule() {
            Rule::Order(order) => order.first().map(|word| Value::String(word.to_string())),
            Rule::FalseWins => Some(Value::Boolean(false)),
            Rule::Subset => Some(Value::Array(Vec::new())),
            Rule::Rows | Rule::MachineOnly | Rule::Names => None,
        }
    }

    /// The one line a reader prints for a project value it does not use.
    /// It never carries the value, which can hold a URL, a sender or a token
    /// name.
    pub fn ignored_note(self, file: &Path) -> String {
        let name = self.dotted();
        let file = file.display();
        if !self.machine_only() {
            return format!(
                "{name} in {file} is ignored: a project file may narrow it, never widen it. The machine value stands; set it with `fno config set {name} '<value>'`"
            );
        }
        if !self.suggests_global_write() {
            return format!("{name} in {file} is ignored: only the machine config sets it");
        }
        format!(
            "{name} in {file} is ignored: only the machine config sets it. Set it there with `fno config set {name} '<value>'`, then run `fno config unset {name} --local` in that project"
        )
    }
}

/// A project value's effect: the value in force, and whether the project
/// value was set aside because it would widen.
#[derive(Debug, Clone, PartialEq)]
pub struct Tightened {
    pub value: Option<Value>,
    pub ignored: bool,
}

/// The project value when every entry is already granted: a list inside the
/// machine list, or a table of lists where each class stays inside what the
/// machine grants that class or `*`. `None` when any entry would widen.
fn narrowed(machine: Option<&Value>, project: &Value) -> Option<Value> {
    let inside = |rows: &Value, grants: &[&Value]| -> bool {
        rows.as_array().is_some_and(|rows| {
            rows.iter().all(|row| {
                grants
                    .iter()
                    .filter_map(|grant| grant.as_array())
                    .any(|list| list.contains(row))
            })
        })
    };
    match project {
        Value::Array(_) => {
            let grants: Vec<&Value> = machine.into_iter().collect();
            inside(project, &grants).then(|| project.clone())
        }
        Value::Table(classes) => {
            let machine = machine.and_then(Value::as_table);
            let grants = |class: &str| -> Vec<&Value> {
                [class, "*"]
                    .into_iter()
                    .filter_map(|name| machine.and_then(|m| m.get(name)))
                    .collect()
            };
            if !classes
                .iter()
                .all(|(class, rows)| inside(rows, &grants(class)))
            {
                return None;
            }
            let mut out = machine.cloned().unwrap_or_default();
            out.extend(classes.clone());
            Some(Value::Table(out))
        }
        _ => None,
    }
}

/// Why no trusted row could be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// The environment names no file. The text is the rule it broke.
    Untrusted(&'static str),
    Missing(PathBuf),
    Unreadable(PathBuf),
    NotToml(PathBuf),
    NotAList(PathBuf, TrustedKey),
    /// A part of the key's path holds a value that is not a table.
    NotATable(PathBuf, TrustedKey),
    /// Only a legacy yaml exists, and a write would replace its rows unread.
    Unmigrated(PathBuf),
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Untrusted(rule) => f.write_str(rule),
            Self::Missing(path) => write!(f, "{} does not exist", path.display()),
            Self::Unreadable(path) => write!(f, "{} cannot be read", path.display()),
            Self::NotToml(path) => write!(f, "{} is not valid TOML", path.display()),
            Self::NotAList(path, key) => {
                write!(f, "{} in {} is not a list", key.dotted(), path.display())
            }
            Self::NotATable(path, key) => write!(
                f,
                "{} in {} sits under a value that is not a table",
                key.dotted(),
                path.display()
            ),
            Self::Unmigrated(path) => write!(
                f,
                "{} is not converted yet: a `fno config set` of any other key converts it to config.toml",
                path.display()
            ),
        }
    }
}

/// What the trusted file holds for one grant list.
#[derive(Debug, Clone, PartialEq)]
pub enum Rows {
    /// No key, an empty list, or no global file.
    Absent,
    List(Vec<Value>),
    /// Never read as absent: the caller grants nothing.
    Invalid(Fault),
}

/// What one file holds at a key's path.
#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    Absent,
    Value(Value),
    /// Never read as absent: the caller takes [`TrustedKey::denied`].
    Invalid(Fault),
}

/// One authority key as a reader takes it, with the lines to print.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub value: Option<Value>,
    /// The file whose value is in force; `None` for a default or a denial.
    pub source: Option<PathBuf>,
    pub notes: Vec<String>,
}

/// Where the trusted rows live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustedFile {
    /// An absolute `.toml` `FNO_CONFIG`. It must exist, and no project file is read.
    Pin(PathBuf),
    /// The global file the writer writes. A missing file is no list.
    Global(PathBuf),
    /// The environment names no file the reader and the writer share.
    Untrusted(&'static str),
}

impl TrustedFile {
    pub fn from_env() -> Self {
        Self::resolve(&|key| std::env::var_os(key))
    }

    pub fn resolve(var: &dyn Fn(&str) -> Option<OsString>) -> Self {
        let set = |key: &str| var(key).filter(|v| !v.is_empty()).map(PathBuf::from);
        let extension = |path: &Path| path.extension().and_then(|e| e.to_str()).map(str::to_owned);
        if let Some(pin) = set("FNO_CONFIG") {
            return if pin.is_absolute() && extension(&pin).as_deref() == Some("toml") {
                Self::Pin(pin)
            } else {
                Self::Untrusted("FNO_CONFIG must be an absolute path to a .toml file")
            };
        }
        if let Some(at) = set("FNO_GLOBAL_SETTINGS_PATH") {
            if !at.is_absolute() {
                return Self::Untrusted("FNO_GLOBAL_SETTINGS_PATH must be an absolute path");
            }
            // The loader reads a custom toml or yaml name as it is. The writer
            // always writes its config.toml sibling.
            let name = at.file_name().and_then(|n| n.to_str());
            let loader_reads_it =
                matches!(extension(&at).as_deref(), Some("toml" | "yaml" | "yml"));
            if loader_reads_it && !matches!(name, Some("settings.yaml" | "config.toml")) {
                return Self::Untrusted(
                    "FNO_GLOBAL_SETTINGS_PATH must name settings.yaml or config.toml: fno config set writes the config.toml beside it",
                );
            }
            return Self::Global(at.with_file_name("config.toml"));
        }
        match set("HOME").filter(|home| home.is_absolute()) {
            Some(home) => Self::Global(home.join(".fno").join("config.toml")),
            None => Self::Untrusted("HOME must be an absolute path"),
        }
    }

    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Pin(path) | Self::Global(path) => Some(path),
            Self::Untrusted(_) => None,
        }
    }

    /// True when `file` is the trusted file itself.
    pub fn is(&self, file: &Path) -> bool {
        self.path().is_some_and(|own| same_file(own, file))
    }

    /// What the trusted file holds at `key`'s path.
    pub fn value(&self, key: TrustedKey) -> Read {
        match self {
            Self::Untrusted(rule) => Read::Invalid(Fault::Untrusted(rule)),
            // A pin that names no file sets no key. Only a grant list must
            // find its pin: a missing one grants nothing.
            Self::Pin(path) => match file_value(path, key) {
                Read::Invalid(Fault::Missing(_)) if key.rule() != Rule::Rows => Read::Absent,
                read => read,
            },
            Self::Global(path) => match file_value(path, key) {
                Read::Invalid(Fault::Missing(_)) => Read::Absent,
                read => read,
            },
        }
    }

    pub fn rows(&self, key: TrustedKey) -> Rows {
        let path = self.path().map(Path::to_path_buf).unwrap_or_default();
        match self.value(key) {
            Read::Absent => Rows::Absent,
            Read::Invalid(fault) => Rows::Invalid(fault),
            Read::Value(Value::Array(rows)) if rows.is_empty() => Rows::Absent,
            Read::Value(Value::Array(rows)) => Rows::List(rows),
            Read::Value(_) => Rows::Invalid(Fault::NotAList(path, key)),
        }
    }

    /// The rows a writer must carry over. It never answers "none" for rows it
    /// could not read, because the write replaces the whole list.
    pub fn rows_to_rewrite(&self, key: TrustedKey) -> Result<Vec<Value>, Fault> {
        if let Self::Global(path) = self {
            let legacy = path.with_file_name("settings.yaml");
            if !path.exists() && legacy.is_file() {
                return Err(Fault::Unmigrated(legacy));
            }
        }
        match self.rows(key) {
            Rows::List(rows) => Ok(rows),
            // The write creates a pin that does not exist yet.
            Rows::Absent | Rows::Invalid(Fault::Missing(_)) => Ok(Vec::new()),
            Rows::Invalid(fault) => Err(fault),
        }
    }

    /// Every project file with rows for `key`, in the order they used to win.
    /// They grant nothing, so a caller reads them only to say so. A pin skips
    /// the probe, and the trusted file itself is not a project file.
    pub fn ignored_rows(
        &self,
        key: TrustedKey,
        project_files: &[PathBuf],
    ) -> Vec<(PathBuf, Vec<Value>)> {
        if matches!(self, Self::Pin(_)) {
            return Vec::new();
        }
        project_files
            .iter()
            .filter(|file| !self.is(file))
            .filter_map(|file| match file_value(file, key) {
                Read::Value(Value::Array(rows)) if !rows.is_empty() => Some((file.clone(), rows)),
                _ => None,
            })
            .collect()
    }

    /// What a reader says about a grant list: a fault, and project rows it
    /// ignores. No line carries a row, which can hold a URL, a sender or a
    /// token name.
    pub fn notes(&self, key: TrustedKey, project_files: &[PathBuf]) -> Vec<String> {
        let name = key.dotted();
        let mut notes = Vec::new();
        if let Rows::Invalid(fault) = self.rows(key) {
            notes.push(format!("{name} grants nothing: {fault}"));
        }
        for (file, _) in self.ignored_rows(key, project_files) {
            notes.push(format!(
                "{name} in {} is ignored: a project file never grants it. Write the rows you want with `fno config set {name} '<value>'`, then run `fno config unset {name} --local` there",
                file.display()
            ));
        }
        notes
    }

    /// One authority key: the trusted value (or `default` when the trusted
    /// file has none), narrowed by every project file that sets it. An
    /// unreadable trusted file answers [`TrustedKey::denied`], and so does an
    /// unreadable project file for a key a project may narrow: it could be
    /// the file doing the narrowing.
    pub fn authority(
        &self,
        key: TrustedKey,
        project_files: &[PathBuf],
        default: Option<&Value>,
    ) -> Resolved {
        let denied = |fault: Fault| Resolved {
            value: key.denied(),
            source: None,
            notes: vec![format!("{} grants nothing: {fault}", key.dotted())],
        };
        let (machine, source) = match self.value(key) {
            Read::Value(value) => (Some(value), self.path().map(Path::to_path_buf)),
            Read::Absent => (default.cloned(), None),
            Read::Invalid(fault) => return denied(fault),
        };
        let mut out = Resolved {
            value: machine,
            source,
            notes: Vec::new(),
        };
        // Lowest precedence first: each project file narrows what the ones
        // below it left, so a closer file never undoes a farther narrowing.
        for file in project_files.iter().rev().filter(|file| !self.is(file)) {
            let project = match file_value(file, key) {
                Read::Value(value) => value,
                Read::Absent | Read::Invalid(Fault::Missing(_)) => continue,
                Read::Invalid(fault) if !key.machine_only() => return denied(fault),
                Read::Invalid(_) => continue,
            };
            let tight = key.tighten(out.value.as_ref(), &project, &|name: &str| {
                self.knows(key, name)
            });
            if tight.ignored {
                out.notes.push(key.ignored_note(file));
            } else {
                out.value = tight.value;
                out.source = Some(file.clone());
            }
        }
        out
    }
}

impl TrustedFile {
    /// The line a spawn refuses with when it names `name` and only a project
    /// file defines it under `key`: running it on anything else would use a
    /// lane nobody chose.
    pub fn ignored_entry(
        &self,
        key: TrustedKey,
        project_files: &[PathBuf],
        name: &str,
    ) -> Option<String> {
        let names = |value: &Value| names_in(value, name);
        if let Read::Value(machine) = self.value(key) {
            if names(&machine) {
                return None;
            }
        }
        project_files
            .iter()
            .filter(|file| !self.is(file))
            .find(|file| matches!(file_value(file, key), Read::Value(value) if names(&value)))
            .map(|file| key.ignored_note(file))
    }
}

impl TrustedFile {
    /// Whether `name`, a project's [`Rule::Names`] value for `key`, names a
    /// combo or an account record this file defines. It reads the accounts
    /// block where the account loader finds it in a config.toml: `accounts`,
    /// else the older `providers`.
    fn knows(&self, key: TrustedKey, name: &str) -> bool {
        let field = match key {
            TrustedKey::AccountsActiveCombo => "combos",
            _ => "records",
        };
        let Some(text) = self
            .path()
            .and_then(|path| std::fs::read_to_string(path).ok())
        else {
            return false;
        };
        let Ok(table) = text.parse::<toml::Table>() else {
            return false;
        };
        ["accounts", "providers"]
            .into_iter()
            .find_map(|section| table.get(section).and_then(Value::as_table))
            .and_then(|block| block.get(field))
            .is_some_and(|list| names_in(list, name))
    }
}

/// A table keyed by `name`, or a list of rows one of which has `id = name`.
fn names_in(value: &Value, name: &str) -> bool {
    match value {
        Value::Table(table) => table.contains_key(name),
        Value::Array(rows) => rows
            .iter()
            .filter_map(Value::as_table)
            .flat_map(|row| row.iter())
            .any(|(field, id)| field == "id" && id.as_str() == Some(name)),
        _ => false,
    }
}

/// The tables that shape how an agent starts, and the one key outside them
/// that says whether it may merge.
const LAUNCH_TABLES: [&str; 11] = [
    "agents",
    "allow_rules",
    "auto_merge.grant",
    "dispatch",
    "harness",
    "join",
    "model_routing",
    "provider_cap",
    "routing",
    "sandbox",
    "think_spawn",
];

/// Which project value of an allowed launch key counts.
#[derive(Debug, Clone, Copy)]
enum Take {
    /// One value or list. A table is not one, so a name added under the key
    /// later stays closed.
    Any,
    /// Only this side of a switch, the strict one.
    Switch(bool),
    /// Only this word, the strict one.
    Word(&'static str),
    /// Everything but this word, the loose one. The reader takes any other
    /// value as the strict one.
    Not(&'static str),
    /// Every value. The reader narrows it: a [`TrustedKey`] rule, or the
    /// sandbox provider's own check.
    Ruled,
}

impl Take {
    fn admits(self, value: &serde_json::Value) -> bool {
        match self {
            Self::Any => !value.is_object(),
            Self::Switch(side) => value.as_bool() == Some(side),
            Self::Word(word) => value.as_str().map(str::trim) == Some(word),
            Self::Not(word) => value.as_str().map(str::trim) != Some(word),
            Self::Ruled => true,
        }
    }
}

/// Every launch-table key a project file may set; `*` stands for one name.
/// Add a key only when no value of it can start an agent with fewer checks,
/// on another harness, or through another provider. Limits on how many agents
/// run, and when one retires, are here: they are not a check on what an agent
/// may do. `dispatch.auto_merge` is the old name of `auto_merge.grant`.
const PROJECT_LAUNCH_KEYS: [(&str, Take); 85] = [
    ("agents.a2a.auto", Take::Switch(false)),
    ("agents.a2a.turn_ceiling", Take::Any),
    ("agents.auto_register_sessions", Take::Any),
    ("agents.capacity.cut_fleet_share", Take::Any),
    ("agents.capacity.cut_fraction", Take::Any),
    ("agents.capacity.cut_hold_seconds", Take::Any),
    ("agents.capacity.floor", Take::Any),
    ("agents.capacity.raise_fleet_share", Take::Any),
    ("agents.capacity.raise_hold_seconds", Take::Any),
    ("agents.claude.beat", Take::Any),
    ("agents.codex.beat", Take::Any),
    ("agents.confirm", Take::Word("always")),
    ("agents.consult.context_bytes", Take::Any),
    ("agents.consult.max_calls", Take::Any),
    ("agents.defaults.effort", Take::Any),
    ("agents.defaults.harness.*.effort", Take::Any),
    ("agents.defaults.pane_group", Take::Any),
    ("agents.first_check_minutes", Take::Any),
    ("agents.footprint_sustained_cpu_cores", Take::Any),
    ("agents.footprint_vault_root", Take::Any),
    ("agents.hold_escalate_after_s", Take::Any),
    ("agents.max_fleet_cpu_share", Take::Any),
    ("agents.max_lanes", Take::Any),
    ("agents.max_lanes.*", Take::Any),
    ("agents.max_lanes.*.lanes", Take::Any),
    ("agents.max_lanes.*.subagents", Take::Any),
    ("agents.max_live", Take::Any),
    ("agents.max_live_per_territory", Take::Any),
    ("agents.max_load_per_cpu", Take::Any),
    ("agents.max_open_prs", Take::Any),
    ("agents.max_swap_pct", Take::Any),
    ("agents.min_free_disk_gb", Take::Any),
    ("agents.min_free_gb", Take::Any),
    ("agents.naming.worker", Take::Any),
    ("agents.orphan_reap_after_seconds", Take::Any),
    ("agents.pane_group_max", Take::Any),
    ("agents.profiles.*.effort", Take::Any),
    ("agents.profiles.*.harness.*.effort", Take::Any),
    ("agents.profiles.*.max_live", Take::Any),
    ("agents.profiles.*.max_live_per_territory", Take::Any),
    ("agents.profiles.*.pane_group", Take::Any),
    ("agents.provider_limits.*", Take::Any),
    ("agents.provider_limits.*.lanes", Take::Any),
    ("agents.provider_limits.*.subagents", Take::Any),
    ("agents.reap.roster_scope", Take::Any),
    ("agents.reap_receipts.retain_days", Take::Any),
    ("agents.reserve_apps", Take::Any),
    ("agents.reserve_auto", Take::Any),
    ("agents.retire_grace_s", Take::Any),
    ("agents.retire_interval_s", Take::Any),
    ("agents.silence_deadline_seconds", Take::Any),
    ("agents.single_flight_join_budget_seconds", Take::Any),
    ("agents.single_flight_ttl_seconds", Take::Any),
    ("agents.state_reap.enabled", Take::Any),
    ("agents.state_reap.expired_claims_retain_days", Take::Any),
    ("agents.state_reap.locks_retain_days", Take::Any),
    ("agents.state_reap.pr_status_cache_retain_days", Take::Any),
    ("agents.territory_caps.*", Take::Any),
    ("agents.thread_permission.hold_minutes", Take::Any),
    ("agents.worker_qos", Take::Any),
    ("auto_merge.grant", Take::Not("dispatch")),
    ("dispatch.allowed_commands", Take::Ruled),
    ("dispatch.auto_merge", Take::Switch(false)),
    ("dispatch.blueprint_floor", Take::Any),
    ("dispatch.command", Take::Ruled),
    ("dispatch.command_registry", Take::Ruled),
    ("dispatch.cutover_low_after_minutes", Take::Any),
    ("dispatch.on_exhaustion", Take::Word("defer")),
    ("join.sandbox", Take::Switch(true)),
    ("model_routing.extra_env", Take::Ruled),
    ("model_routing.providers", Take::Ruled),
    ("provider_cap.canary_survive_minutes", Take::Any),
    ("provider_cap.enabled", Take::Any),
    ("provider_cap.min_wait_minutes", Take::Any),
    ("provider_cap.mode", Take::Word("park")),
    ("provider_cap.quorum", Take::Any),
    ("sandbox.on_unavailable", Take::Word("refuse")),
    ("sandbox.provider", Take::Ruled),
    ("think_spawn.attended", Take::Any),
    ("think_spawn.daily_cap", Take::Any),
    ("think_spawn.enabled", Take::Any),
    ("think_spawn.idle_threshold_s", Take::Any),
    ("think_spawn.max_per_run", Take::Any),
    ("think_spawn.on_decompose_wave0", Take::Any),
    ("think_spawn.on_work_start", Take::Any),
];

/// The block a legacy file holds every setting in.
const WRAPPER: &str = "config";

/// The launch settings in a parsed config that a project file may not set,
/// each as its path of names. The highest closed table answers for all it
/// holds. A `config:` block is read at every depth, because a reader that
/// lifts one can lift another.
pub fn project_launch_drops(doc: &serde_json::Value) -> Vec<Vec<String>> {
    let mut drops = Vec::new();
    let mut wrapper: Vec<String> = Vec::new();
    let mut level = Some(doc);
    while let Some(doc) = level {
        for table in LAUNCH_TABLES {
            let mut path: Vec<String> = table.split('.').map(str::to_string).collect();
            let Some(value) = path.iter().try_fold(doc, |value, name| value.get(name)) else {
                continue;
            };
            let mut closed = Vec::new();
            closed_keys(value, &mut path, &mut closed);
            drops.extend(
                closed
                    .into_iter()
                    .map(|path| [&wrapper[..], &path].concat()),
            );
        }
        wrapper.push(WRAPPER.to_string());
        level = doc.get(WRAPPER);
    }
    drops
}

fn closed_keys(value: &serde_json::Value, path: &mut Vec<String>, drops: &mut Vec<Vec<String>>) {
    let mut holds_open_keys = false;
    for (key, take) in PROJECT_LAUNCH_KEYS {
        let mut names = key.split('.');
        let on_path = path
            .iter()
            .all(|part| names.next().is_some_and(|name| name == "*" || name == part));
        if !on_path {
            continue;
        }
        if names.next().is_some() {
            holds_open_keys = true;
        } else if take.admits(value) {
            return;
        }
    }
    match value {
        serde_json::Value::Object(entries) if holds_open_keys => {
            for (name, entry) in entries {
                path.push(name.clone());
                closed_keys(entry, path, drops);
                path.pop();
            }
        }
        _ => drops.push(path.clone()),
    }
}

/// True for the files that belong to the person: the absolute `FNO_CONFIG`
/// pin, and the global `config.toml` with its legacy yaml.
pub fn is_machine_file(file: &Path) -> bool {
    let set = |key: &str| {
        std::env::var_os(key)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let global = set("FNO_GLOBAL_SETTINGS_PATH")
        .or_else(|| set("HOME").map(|home| home.join(".fno").join("settings.yaml")));
    let beside = |name: &str| global.as_ref().map(|path| path.with_file_name(name));
    [
        set("FNO_CONFIG"),
        beside("config.toml"),
        beside("settings.yaml"),
        global.clone(),
    ]
    .into_iter()
    .flatten()
    .any(|own| own.is_absolute() && same_file(&own, file))
}

/// How a person sets what a project file may not. `fno config set` does not
/// know every key a reader takes, so the file is named too.
fn own_config() -> String {
    let file = TrustedFile::from_env().path().map_or_else(
        || "your own config.toml".to_string(),
        |path| printable(&path.display().to_string()),
    );
    format!("Set it for this machine: fno config set <key> '<value>', or edit {file} for a key that command does not know")
}

/// `text` with nothing a terminal acts on: a project file chooses its key
/// names, and they are printed.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            ' '..='~' => c.to_string(),
            _ => c.escape_debug().to_string(),
        })
        .collect()
}

/// The names of `paths` as one printable line, cut at a length no real list
/// reaches.
fn key_names(paths: &[Vec<String>]) -> String {
    const MAX_CHARS: usize = 400;
    let names: Vec<String> = paths.iter().map(|path| path.join(".")).collect();
    let names = printable(&names.join(", "));
    match names.char_indices().nth(MAX_CHARS) {
        Some((end, _)) => format!("{}...", names.get(..end).unwrap_or_default()),
        None => names,
    }
}

/// The line a reader prints for launch settings it leaves out of a project
/// file. It names keys, never values. Two spellings of one file read the same.
pub fn project_launch_note(file: &Path, drops: &[Vec<String>]) -> String {
    let file = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
    format!(
        "{} in {} ignored: a project file does not change how an agent starts. {}",
        key_names(drops),
        printable(&file.display().to_string()),
        own_config()
    )
}

/// The line a project write of a launch setting refuses with.
pub fn project_launch_refusal(path: &[String]) -> String {
    format!(
        "{} shapes how an agent starts, so a project file cannot set it to this value. Nothing was written. {}",
        key_names(&[path.to_vec()]),
        own_config()
    )
}

/// Take every closed launch setting out of `doc`, one layer read from
/// `file`. A machine file keeps them all.
pub fn strip_project_launch(file: &Path, doc: &mut serde_json::Value) {
    let drops = project_launch_drops(doc);
    if drops.is_empty() || is_machine_file(file) {
        return;
    }
    print_notes_once(&[project_launch_note(file, &drops)]);
    for path in &drops {
        let Some((leaf, parents)) = path.split_last() else {
            continue;
        };
        let table = parents
            .iter()
            .try_fold(&mut *doc, |table, name| table.get_mut(name));
        if let Some(entries) = table.and_then(serde_json::Value::as_object_mut) {
            entries.shift_remove(leaf);
        }
    }
}

static NOTE_SINK: std::sync::OnceLock<fn(&str)> = std::sync::OnceLock::new();

/// Send this process's notes to `sink`. A full-screen client sets one, because
/// a byte on its stderr lands on the screen.
pub fn set_note_sink(sink: fn(&str)) {
    NOTE_SINK.set(sink).ok();
}

/// Print each line once per process: a daemon reads these keys every tick.
pub fn print_notes_once(notes: &[String]) {
    static PRINTED: std::sync::Mutex<std::collections::BTreeSet<String>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    let Ok(mut printed) = PRINTED.lock() else {
        return;
    };
    for note in notes {
        if printed.insert(note.clone()) {
            match NOTE_SINK.get() {
                Some(sink) => sink(note),
                None => eprintln!("fno: {note}"),
            }
        }
    }
}

pub fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn file_value(path: &Path, key: TrustedKey) -> Read {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Read::Invalid(Fault::Missing(path.to_path_buf()));
        }
        Err(_) => return Read::Invalid(Fault::Unreadable(path.to_path_buf())),
    };
    let Ok(table) = text.parse::<toml::Table>() else {
        return Read::Invalid(Fault::NotToml(path.to_path_buf()));
    };
    let mut parts = key.parts();
    let Some(first) = parts.next() else {
        return Read::Absent;
    };
    let mut cur = match table.get(first) {
        Some(value) => value,
        None => return Read::Absent,
    };
    for part in parts {
        let Some(block) = cur.as_table() else {
            return Read::Invalid(Fault::NotATable(path.to_path_buf(), key));
        };
        match block.get(part) {
            Some(value) => cur = value,
            None => return Read::Absent,
        }
    }
    Read::Value(cur.clone())
}

#[cfg(test)]
#[path = "trusted_config_tests.rs"]
mod tests;
