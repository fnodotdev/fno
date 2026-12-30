//! The skills Claude Code, Codex and OpenCode read from disk, and each
//! harness's own off switch: `skillOverrides` in a Claude settings file,
//! `[[skills.config]]` in the Codex `config.toml`, a `skill` permission rule
//! in an OpenCode config. A switch writes, reads the state back, and reports
//! what is true now, never what was asked for.

use crate::cli_hooks::{atomic_write, env_path, load_settings, write_json, write_json_in_project};
use jsonc_parser::cst::CstRootNode;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Harness {
    Claude,
    Codex,
    Opencode,
}

impl Harness {
    pub const ALL: [Harness; 3] = [Harness::Claude, Harness::Codex, Harness::Opencode];

    pub fn title(self) -> &'static str {
        match self {
            Harness::Claude => "Claude",
            Harness::Codex => "Codex",
            Harness::Opencode => "OpenCode",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    Project,
    User,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    On,
    Off,
    /// Claude's `name-only` or `user-invocable-only`: neither on nor off.
    Limited,
}

#[derive(Clone, Copy)]
enum Base {
    Claude,
    Codex,
    Opencode,
    Home,
    Project,
}

struct Folder {
    base: Base,
    rel: &'static str,
    readers: &'static [Harness],
}

const CLAUDE_AND_OPENCODE: &[Harness] = &[Harness::Claude, Harness::Opencode];
const CODEX_AND_OPENCODE: &[Harness] = &[Harness::Codex, Harness::Opencode];
const CODEX: &[Harness] = &[Harness::Codex];
const OPENCODE: &[Harness] = &[Harness::Opencode];

/// Which harness lists a skill from which folder, measured with one probe
/// skill per folder.
#[rustfmt::skip]
const FOLDERS: [Folder; 8] = [
    Folder { base: Base::Project, rel: ".claude/skills", readers: CLAUDE_AND_OPENCODE },
    Folder { base: Base::Project, rel: ".agents/skills", readers: CODEX_AND_OPENCODE },
    Folder { base: Base::Project, rel: ".codex/skills", readers: CODEX },
    Folder { base: Base::Project, rel: ".opencode/skills", readers: OPENCODE },
    Folder { base: Base::Claude, rel: "skills", readers: CLAUDE_AND_OPENCODE },
    Folder { base: Base::Home, rel: ".agents/skills", readers: CODEX_AND_OPENCODE },
    Folder { base: Base::Codex, rel: "skills", readers: CODEX },
    Folder { base: Base::Opencode, rel: "skills", readers: OPENCODE },
];

/// Where each harness keeps its home files.
#[derive(Clone)]
pub struct Homes {
    pub home: PathBuf,
    pub claude: PathBuf,
    pub codex: PathBuf,
    pub opencode: PathBuf,
    /// Picks the rule shape for an OpenCode config that shows neither.
    pub opencode_major: fn() -> Option<u32>,
}

impl Homes {
    /// The default layout under one home folder.
    pub fn under(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            claude: home.join(".claude"),
            codex: home.join(".codex"),
            opencode: home.join(".config/opencode"),
            opencode_major: || Some(2),
        }
    }

    /// `HOME` with each harness's own override. `None` without a `HOME`.
    pub fn from_env() -> Option<Self> {
        let home = env_path("HOME")?;
        let mut homes = Self::under(&home);
        if let Some(dir) = env_path("CLAUDE_CONFIG_DIR") {
            homes.claude = dir;
        }
        if let Some(dir) = env_path("CODEX_HOME") {
            homes.codex = dir;
        }
        if let Some(dir) = env_path("OPENCODE_CONFIG_DIR") {
            homes.opencode = dir;
        }
        homes.opencode_major = crate::must_enable::opencode_major;
        Some(homes)
    }
}

/// One folder entry a skill was found through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The entry's own folder name, which Claude and OpenCode match.
    pub name: String,
    /// The skills folder as the page names it.
    pub folder: String,
    pub scope: Scope,
    pub readers: &'static [Harness],
}

/// One real `SKILL.md`, however many folders link to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub real: PathBuf,
    pub name: String,
    /// The frontmatter `name:`, which Codex matches and completes.
    pub front_name: Option<String>,
    pub description: String,
    pub scope: Scope,
    pub entries: Vec<Entry>,
    /// One state per harness that reads this skill.
    pub states: Vec<(Harness, State)>,
    /// The entry names Claude refuses, even while another name of this
    /// file is on.
    pub claude_off: Vec<String>,
}

impl Row {
    pub fn state(&self, harness: Harness) -> Option<State> {
        self.states
            .iter()
            .find(|(h, _)| *h == harness)
            .map(|(_, s)| *s)
    }

    /// The entry names `harness` reads this skill under.
    pub fn names(&self, harness: Harness) -> BTreeSet<(Scope, &str)> {
        self.entries
            .iter()
            .filter(|e| e.readers.contains(&harness))
            .map(|e| (e.scope, e.name.as_str()))
            .collect()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Read {
    pub rows: Vec<Row>,
    /// What could not be read, each naming its path.
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchError {
    /// A config file that cannot be read, parsed or written. Left unchanged.
    Config { path: PathBuf, reason: String },
    /// The write landed and another file still decides the state.
    StillDecided { path: PathBuf, on: bool },
    /// The harness reads this skill from no folder.
    NotRead(Harness),
}

impl std::fmt::Display for SwitchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Config { path, reason } => write!(f, "{}: {reason}", path.display()),
            Self::StillDecided { path, on } => write!(
                f,
                "still {}: {} decides it",
                if *on { "off" } else { "on" },
                path.display()
            ),
            Self::NotRead(h) => write!(f, "{} does not read this skill", h.title()),
        }
    }
}

fn config_error(path: &Path, reason: impl std::fmt::Display) -> SwitchError {
    SwitchError::Config {
        path: path.to_path_buf(),
        reason: reason.to_string(),
    }
}

/// The first 4 KiB of a SKILL.md, which holds the frontmatter.
pub fn read_head(path: &Path) -> std::io::Result<String> {
    use std::io::Read as _;
    let mut buf = Vec::new();
    std::fs::File::open(path)?
        .take(4096)
        .read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// One frontmatter value as one line; empty when absent. A YAML block scalar
/// (`>` or `|`) reads as its first indented line.
fn frontmatter(text: &str, key: &str) -> String {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return String::new();
    }
    let mut found = false;
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        if found {
            let t = line.trim();
            if !t.is_empty() {
                return t.to_string();
            }
            continue;
        }
        if let Some(v) = line.strip_prefix(key).and_then(|v| v.strip_prefix(':')) {
            let v = v.trim();
            if matches!(v, ">" | "|" | ">-" | "|-") {
                found = true;
                continue;
            }
            return v.trim_matches(|c| c == '"' || c == '\'').to_string();
        }
    }
    String::new()
}

/// The frontmatter `description:`.
pub fn description(text: &str) -> String {
    frontmatter(text, "description")
}

fn folder_path(folder: &Folder, project: &Path, homes: &Homes) -> PathBuf {
    match folder.base {
        Base::Claude => homes.claude.join(folder.rel),
        Base::Codex => homes.codex.join(folder.rel),
        Base::Opencode => homes.opencode.join(folder.rel),
        Base::Home => homes.home.join(folder.rel),
        Base::Project => project.join(folder.rel),
    }
}

/// A project that is empty or is the home folder itself has no skills of
/// its own.
fn has_project(project: &Path, homes: &Homes) -> bool {
    !project.as_os_str().is_empty() && real(project) != real(&homes.home)
}

fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn scan(project: &Path, homes: &Homes, read: &mut Read) {
    let own = has_project(project, homes);
    let mut at: BTreeMap<PathBuf, usize> = BTreeMap::new();
    for folder in &FOLDERS {
        let scope = match folder.base {
            Base::Project => Scope::Project,
            _ => Scope::User,
        };
        if scope == Scope::Project && !own {
            continue;
        }
        let dir = folder_path(folder, project, homes);
        let listing = match std::fs::read_dir(&dir) {
            Ok(listing) => listing,
            // Absent is normal; a link to nowhere is not.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !dir.is_symlink() => continue,
            Err(e) => {
                read.errors
                    .push(format!("{}: could not be read ({e})", dir.display()));
                continue;
            }
        };
        let label = match (scope, dir.strip_prefix(&homes.home)) {
            (Scope::Project, _) => folder.rel.to_string(),
            (Scope::User, Ok(rel)) => format!("~/{}", rel.display()),
            (Scope::User, Err(_)) => dir.display().to_string(),
        };
        let mut names: Vec<String> = Vec::new();
        for entry in listing {
            match entry {
                Ok(e) => names.extend(e.file_name().to_str().map(str::to_string)),
                Err(e) => read
                    .errors
                    .push(format!("{}: could not be read ({e})", dir.display())),
            }
        }
        names.sort();
        for name in names.into_iter().filter(|n| !n.starts_with('.')) {
            let skill = dir.join(&name);
            let md = skill.join("SKILL.md");
            match std::fs::metadata(&skill) {
                Ok(meta) if !meta.is_dir() => continue,
                Ok(_) => {}
                Err(e) => {
                    read.errors
                        .push(format!("{}: points nowhere ({e})", skill.display()));
                    continue;
                }
            }
            // A folder with no SKILL.md is not a skill.
            if std::fs::symlink_metadata(&md)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                continue;
            }
            let text = match read_head(&md) {
                Ok(text) => text,
                Err(e) => {
                    read.errors
                        .push(format!("{}: could not be read ({e})", md.display()));
                    continue;
                }
            };
            let real = real(&md);
            let entry = Entry {
                name: name.clone(),
                folder: label.clone(),
                scope,
                readers: folder.readers,
            };
            if let Some(row) = at.get(&real).and_then(|i| read.rows.get_mut(*i)) {
                row.entries.push(entry);
                continue;
            }
            at.insert(real.clone(), read.rows.len());
            let front = frontmatter(&text, "name");
            read.rows.push(Row {
                real,
                name,
                front_name: (!front.is_empty()).then_some(front),
                description: description(&text),
                scope,
                entries: vec![entry],
                states: Vec::new(),
                claude_off: Vec::new(),
            });
        }
    }
    read.rows
        .sort_by(|a, b| (a.scope, &a.name, &a.real).cmp(&(b.scope, &b.name, &b.real)));
}

#[derive(Deserialize)]
struct ClaudeRead {
    #[serde(default, rename = "skillOverrides")]
    overrides: BTreeMap<String, Value>,
}

#[derive(Default, Deserialize)]
struct CodexRead {
    #[serde(default)]
    skills: CodexSkills,
}

#[derive(Default, Deserialize)]
struct CodexSkills {
    #[serde(default)]
    config: Vec<CodexRule>,
}

#[derive(Deserialize)]
struct CodexRule {
    path: Option<PathBuf>,
    name: Option<String>,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
struct OpencodeRow {
    action: String,
    resource: String,
    effect: String,
}

struct OpencodeRule {
    pattern: String,
    deny: bool,
    file: PathBuf,
}

/// Every rule file a state comes from, read once.
#[derive(Default)]
struct Configs {
    /// The files that set `skillOverrides`, the one that wins first.
    claude: Vec<(PathBuf, BTreeMap<String, Value>)>,
    codex_file: PathBuf,
    codex: Vec<CodexRule>,
    /// In the order OpenCode applies them: the last match wins.
    opencode: Vec<OpencodeRule>,
}

/// The files a skill state comes from, for a cache to watch.
pub fn config_files(project: &Path, homes: &Homes) -> Vec<PathBuf> {
    let mut files = claude_files(project, homes);
    files.push(homes.codex.join("config.toml"));
    files.extend(opencode_files(project, homes));
    files
}

fn claude_files(project: &Path, homes: &Homes) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if has_project(project, homes) {
        files.push(project.join(".claude/settings.local.json"));
        files.push(project.join(".claude/settings.json"));
    }
    files.push(homes.claude.join("settings.json"));
    files
}

fn opencode_files(project: &Path, homes: &Homes) -> Vec<PathBuf> {
    let mut files = vec![crate::must_enable::opencode_file(&homes.opencode)];
    if has_project(project, homes) {
        files.push(crate::must_enable::opencode_file(project));
    }
    files
}

/// The file's text, `None` when absent.
fn text_of(path: &Path, errors: &mut Vec<String>) -> Option<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            errors.push(format!("{}: could not be read ({e})", path.display()));
            None
        }
    }
}

fn load(project: &Path, homes: &Homes, errors: &mut Vec<String>) -> Configs {
    let mut configs = Configs {
        codex_file: homes.codex.join("config.toml"),
        ..Configs::default()
    };
    for path in claude_files(project, homes) {
        let Some(text) = text_of(&path, errors) else {
            continue;
        };
        match serde_json::from_str::<ClaudeRead>(&text) {
            Ok(read) => configs.claude.push((path, read.overrides)),
            Err(e) => errors.push(format!("{}: does not parse ({e})", path.display())),
        }
    }
    if let Some(text) = text_of(&configs.codex_file, errors) {
        match toml::from_str::<CodexRead>(&text) {
            Ok(read) => configs.codex = read.skills.config,
            Err(e) => errors.push(format!(
                "{}: does not parse ({e})",
                configs.codex_file.display()
            )),
        }
    }
    for path in opencode_files(project, homes) {
        let Some(text) = text_of(&path, errors) else {
            continue;
        };
        // OpenCode reads comments; only a write refuses them.
        match CstRootNode::parse(&text, &Default::default()) {
            Ok(root) => {
                if let Some(Value::Object(map)) = root.to_serde_value() {
                    opencode_rules(&map, &path, &mut configs.opencode);
                }
            }
            Err(e) => errors.push(format!("{}: does not parse ({e})", path.display())),
        }
    }
    configs
}

/// The `skill` rules of one OpenCode config: the v2 `permissions` array and
/// the v1 `permission` map.
fn opencode_rules(map: &Map<String, Value>, file: &Path, out: &mut Vec<OpencodeRule>) {
    let mut push = |pattern: &str, effect: &Value| {
        out.push(OpencodeRule {
            pattern: pattern.to_string(),
            deny: effect.as_str() == Some("deny"),
            file: file.to_path_buf(),
        })
    };
    for (key, value) in map {
        match (key.as_str(), value) {
            ("permissions", Value::Array(rows)) => {
                for row in rows {
                    if let Ok(row) = OpencodeRow::deserialize(row) {
                        if row.action == "skill" || row.action == "*" {
                            push(&row.resource, &Value::String(row.effect));
                        }
                    }
                }
            }
            ("permission", Value::String(_)) => push("*", value),
            ("permission", Value::Object(tools)) => {
                for (tool, rule) in tools {
                    match (tool.as_str(), rule) {
                        ("skill" | "*", Value::Object(patterns)) => {
                            for (pattern, effect) in patterns {
                                push(pattern, effect);
                            }
                        }
                        ("skill" | "*", effect) => push("*", effect),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// `*` matches any run, `?` one character.
fn wildcard(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        match p.get(pi) {
            Some('*') => {
                star = Some((pi, ti));
                pi += 1;
            }
            Some(c) if *c == '?' || Some(c) == t.get(ti) => {
                pi += 1;
                ti += 1;
            }
            _ => match star {
                Some((sp, st)) => {
                    pi = sp + 1;
                    ti = st + 1;
                    star = Some((sp, st + 1));
                }
                None => return false,
            },
        }
    }
    p.iter().skip(pi).all(|c| *c == '*')
}

impl Configs {
    fn claude(&self, name: &str) -> (State, Option<&Path>) {
        for (file, overrides) in &self.claude {
            if let Some(value) = overrides.get(name) {
                let state = match value.as_str() {
                    Some("off") => State::Off,
                    Some("on") => State::On,
                    _ => State::Limited,
                };
                return (state, Some(file));
            }
        }
        (State::On, None)
    }

    fn codex(&self, row: &Row) -> State {
        let hit = self.codex.iter().rev().find(|rule| {
            rule.path.as_deref().is_some_and(|p| real(p) == row.real)
                || (rule.name.is_some()
                    && rule.name.as_deref() == Some(row.front_name.as_deref().unwrap_or(&row.name)))
        });
        match hit.and_then(|rule| rule.enabled) {
            Some(false) => State::Off,
            _ => State::On,
        }
    }

    fn opencode(&self, name: &str) -> (State, Option<&Path>) {
        let hit = self
            .opencode
            .iter()
            .rev()
            .find(|rule| wildcard(&rule.pattern, name));
        match hit {
            Some(rule) if rule.deny => (State::Off, Some(&rule.file)),
            Some(rule) => (State::On, Some(&rule.file)),
            None => (State::On, None),
        }
    }

    /// One skill under several names is off only when every name is.
    fn state(&self, row: &Row, harness: Harness) -> State {
        if harness == Harness::Codex {
            return self.codex(row);
        }
        let states: Vec<State> = row
            .names(harness)
            .into_iter()
            .map(|(_, name)| match harness {
                Harness::Claude => self.claude(name).0,
                _ => self.opencode(name).0,
            })
            .collect();
        if !states.is_empty() && states.iter().all(|s| *s == State::Off) {
            State::Off
        } else if states.contains(&State::Limited) {
            State::Limited
        } else {
            State::On
        }
    }
}

/// Every project and user skill `project` sees, with its state per harness.
pub fn read(project: &Path, homes: &Homes) -> Read {
    let mut read = Read::default();
    scan(project, homes, &mut read);
    let configs = load(project, homes, &mut read.errors);
    for row in &mut read.rows {
        row.states = Harness::ALL
            .into_iter()
            .filter(|h| row.entries.iter().any(|e| e.readers.contains(h)))
            .map(|h| (h, configs.state(row, h)))
            .collect();
        row.claude_off = row
            .names(Harness::Claude)
            .into_iter()
            .filter(|(_, name)| configs.claude(name).0 == State::Off)
            .map(|(_, name)| name.to_string())
            .collect();
    }
    read
}

/// Turn `row` on or off for one harness, and return the state read back.
pub fn switch(
    project: &Path,
    homes: &Homes,
    row: &Row,
    harness: Harness,
    on: bool,
) -> Result<State, SwitchError> {
    // One lock over read, edit and write, so two switches keep both changes.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if row.names(harness).is_empty() {
        return Err(SwitchError::NotRead(harness));
    }
    match harness {
        Harness::Claude => switch_claude(project, homes, row, on)?,
        Harness::Codex => switch_codex(project, homes, row, on)?,
        Harness::Opencode => switch_opencode(project, homes, row, on)?,
    }
    let configs = load(project, homes, &mut Vec::new());
    let state = configs.state(row, harness);
    let wanted = if on { State::On } else { State::Off };
    if state == wanted {
        return Ok(state);
    }
    let decides = row.names(harness).into_iter().find_map(|(_, name)| {
        let (state, file) = match harness {
            Harness::Claude => configs.claude(name),
            Harness::Opencode => configs.opencode(name),
            Harness::Codex => (configs.codex(row), Some(configs.codex_file.as_path())),
        };
        file.filter(|_| state != wanted)
    });
    Err(SwitchError::StillDecided {
        path: decides.unwrap_or(&configs.codex_file).to_path_buf(),
        on,
    })
}

/// Set or remove `names` in one Claude settings file.
fn edit_claude(path: &Path, names: &[&str], value: Option<&str>) -> Result<(), SwitchError> {
    if value.is_none() && !path.exists() {
        return Ok(());
    }
    let mut data = load_settings(path).map_err(|e| config_error(path, e))?;
    let Some(overrides) = data
        .entry("skillOverrides")
        .or_insert_with(|| json!({}))
        .as_object_mut()
    else {
        return Err(config_error(
            path,
            "`skillOverrides` is not an object; left unchanged",
        ));
    };
    match value {
        Some(value) => {
            for name in names {
                overrides.insert((*name).to_string(), Value::String(value.into()));
            }
        }
        None => without(overrides, |key| names.contains(&key)),
    }
    if overrides.is_empty() {
        without(&mut data, |key| key == "skillOverrides");
    }
    let data = Value::Object(data);
    // The local file sits in the user's project; the user file does not.
    if path.ends_with(".claude/settings.local.json") {
        write_json_in_project(path, &data)
    } else {
        write_json(path, &data).map(|_| ())
    }
    .map_err(|e| config_error(path, e))
}

/// Drop keys and keep the order of the rest.
fn without(map: &mut Map<String, Value>, gone: impl Fn(&str) -> bool) {
    *map = std::mem::take(map)
        .into_iter()
        .filter(|(key, _)| !gone(key))
        .collect();
}

/// A user skill writes the user file; a project skill writes the project's
/// local file, where Claude's own `/skills` menu writes.
fn switch_claude(project: &Path, homes: &Homes, row: &Row, on: bool) -> Result<(), SwitchError> {
    let names = row.names(Harness::Claude);
    let of = |scope: Scope| -> Vec<&str> {
        names
            .iter()
            .filter(|(s, _)| *s == scope)
            .map(|(_, n)| *n)
            .collect()
    };
    let user = homes.claude.join("settings.json");
    let local = project.join(".claude/settings.local.json");
    for (path, names) in [(&user, of(Scope::User)), (&local, of(Scope::Project))] {
        if !names.is_empty() {
            edit_claude(path, &names, (!on).then_some("off"))?;
        }
    }
    if on {
        // A wider file can still say off for a project skill.
        let configs = load(project, homes, &mut Vec::new());
        let held: Vec<&str> = of(Scope::Project)
            .into_iter()
            .filter(|name| configs.claude(name).0 != State::On)
            .collect();
        if !held.is_empty() {
            edit_claude(&local, &held, Some("on"))?;
        }
    }
    Ok(())
}

/// Edit the user `config.toml` by its real path. A project config changes
/// nothing for skills.
fn switch_codex(project: &Path, homes: &Homes, row: &Row, on: bool) -> Result<(), SwitchError> {
    use toml_edit::{value, ArrayOfTables, DocumentMut, Item, Table};
    let path = homes.codex.join("config.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(config_error(&path, e)),
    };
    let doc: DocumentMut = text
        .parse()
        .map_err(|e| config_error(&path, format!("does not parse; left unchanged ({e})")))?;
    let edit = |mut doc: DocumentMut, add: Option<bool>| -> Result<(), SwitchError> {
        let shape = || config_error(&path, "`skills.config` is not a table list; left unchanged");
        let skills = doc
            .as_table_mut()
            .entry("skills")
            .or_insert_with(|| {
                let mut table = Table::new();
                table.set_implicit(true);
                Item::Table(table)
            })
            .as_table_mut()
            .ok_or_else(shape)?;
        let rules = skills
            .entry("config")
            .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()))
            .as_array_of_tables_mut()
            .ok_or_else(shape)?;
        rules.retain(|rule| {
            !rule.iter().any(|(key, item)| {
                key == "path"
                    && item
                        .as_str()
                        .is_some_and(|p| real(Path::new(p)) == row.real)
            })
        });
        if let Some(enabled) = add {
            let mut rule = Table::new();
            rule.insert("path", value(row.real.to_string_lossy().into_owned()));
            rule.insert("enabled", value(enabled));
            rules.push(rule);
        }
        if rules.is_empty() {
            skills.remove("config");
        }
        if skills.is_empty() && skills.is_implicit() {
            doc.as_table_mut().remove("skills");
        }
        let fresh = doc.to_string();
        if fresh == text {
            return Ok(());
        }
        atomic_write(&path, &fresh).map_err(|e| config_error(&path, e))
    };
    if !on {
        return edit(doc, Some(false));
    }
    edit(doc.clone(), None)?;
    // A `name` rule outlives the path rules; a later path rule beats it.
    if load(project, homes, &mut Vec::new()).codex(row) == State::Off {
        edit(doc, Some(true))?;
    }
    Ok(())
}

/// Edit the user OpenCode config, keeping its v1 map or v2 array.
fn switch_opencode(project: &Path, homes: &Homes, row: &Row, on: bool) -> Result<(), SwitchError> {
    let path = crate::must_enable::opencode_file(&homes.opencode);
    let names: Vec<&str> = row
        .names(Harness::Opencode)
        .into_iter()
        .map(|(_, n)| n)
        .collect();
    let load_map = || crate::must_enable::read_opencode(&path).map_err(|e| config_error(&path, e));
    let save = |data: Map<String, Value>| {
        write_json(&path, &Value::Object(data))
            .map(|_| ())
            .map_err(|e| config_error(&path, e))
    };
    let data = load_map()?;
    let v2 = data.contains_key("permissions")
        || (!data.contains_key("permission") && (homes.opencode_major)().is_some_and(|m| m >= 2));
    let edit = if v2 { opencode_v2 } else { opencode_v1 };
    let set = |names: &[&str], effect: Option<&str>| -> Result<(), SwitchError> {
        // A v1 map keeps a key where it was, so a rule that must be last
        // leaves the file first.
        if !v2 && effect.is_some() {
            let mut bare = load_map()?;
            if let Some(skill) = bare
                .get_mut("permission")
                .and_then(Value::as_object_mut)
                .and_then(|tools| tools.get_mut("skill"))
                .and_then(Value::as_object_mut)
            {
                without(skill, |key| names.contains(&key));
                save(bare)?;
            }
        }
        let mut fresh = load_map()?;
        edit(&mut fresh, names, effect).map_err(|e| config_error(&path, e))?;
        save(fresh)
    };
    set(&names, (!on).then_some("deny"))?;
    if on {
        let configs = load(project, homes, &mut Vec::new());
        let denied: Vec<&str> = names
            .iter()
            .copied()
            .filter(|name| configs.opencode(name).0 == State::Off)
            .collect();
        if !denied.is_empty() {
            set(&denied, Some("allow"))?;
        }
    }
    Ok(())
}

/// Remove fno's exact rule for each name; with an effect, append it last,
/// since the last match wins. `None` removes the exact deny only.
fn opencode_v2(
    data: &mut Map<String, Value>,
    names: &[&str],
    effect: Option<&str>,
) -> Result<(), &'static str> {
    let rows = data
        .entry("permissions")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or("`permissions` is not an array; left unchanged")?;
    for name in names {
        let rule = |effect: &str| json!({"action": "skill", "resource": name, "effect": effect});
        let drop = rule(effect.unwrap_or("deny"));
        rows.retain(|row| *row != drop);
        if let Some(effect) = effect {
            rows.push(rule(effect));
        }
    }
    if rows.is_empty() {
        without(data, |key| key == "permissions");
    }
    Ok(())
}

fn opencode_v1(
    data: &mut Map<String, Value>,
    names: &[&str],
    effect: Option<&str>,
) -> Result<(), &'static str> {
    let skill = data
        .entry("permission")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("`permission` is not an object; left unchanged")?
        .entry("skill")
        .or_insert_with(|| json!({}));
    if skill.is_string() {
        *skill = json!({ "*": skill.clone() });
    }
    let skill = skill
        .as_object_mut()
        .ok_or("`permission.skill` is not an object; left unchanged")?;
    for name in names {
        let gone = effect.unwrap_or("deny");
        if skill.iter().any(|(k, v)| k == name && v == gone) || effect.is_some() {
            without(skill, |key| key == *name);
        }
        if let Some(effect) = effect {
            skill.insert((*name).to_string(), Value::String(effect.into()));
        }
    }
    if skill.is_empty() {
        if let Some(tools) = data.get_mut("permission").and_then(Value::as_object_mut) {
            without(tools, |key| key == "skill");
            if tools.is_empty() {
                without(data, |key| key == "permission");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(dir: PathBuf, name: &str) {
        let d = dir.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: does {name}\n---\n"),
        )
        .unwrap();
    }

    fn put(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn world() -> (tempfile::TempDir, PathBuf, Homes) {
        let t = tempfile::tempdir().unwrap();
        let root = real(t.path());
        let project = root.join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let homes = Homes::under(&root.join("home"));
        (t, project, homes)
    }

    fn row(project: &Path, homes: &Homes, name: &str) -> Row {
        read(project, homes)
            .rows
            .into_iter()
            .find(|r| r.name == name)
            .unwrap_or_else(|| panic!("no row {name}"))
    }

    fn state(project: &Path, homes: &Homes, name: &str, h: Harness) -> State {
        row(project, homes, name).state(h).unwrap()
    }

    #[test]
    fn skill_folders_follow_the_table() {
        let (_t, project, homes) = world();
        let table = [
            (homes.claude.join("skills"), "h-claude", "Claude OpenCode"),
            (
                project.join(".claude/skills"),
                "p-claude",
                "Claude OpenCode",
            ),
            (
                homes.home.join(".agents/skills"),
                "h-agents",
                "Codex OpenCode",
            ),
            (project.join(".agents/skills"), "p-agents", "Codex OpenCode"),
            (homes.codex.join("skills"), "h-codex", "Codex"),
            (project.join(".codex/skills"), "p-codex", "Codex"),
            (homes.opencode.join("skills"), "h-open", "OpenCode"),
            (project.join(".opencode/skills"), "p-open", "OpenCode"),
        ];
        for (dir, name, _) in &table {
            skill(dir.clone(), name);
        }
        for (_, name, readers) in &table {
            let got: Vec<_> = row(&project, &homes, name)
                .states
                .iter()
                .map(|(h, _)| h.title())
                .collect();
            assert_eq!(got.join(" "), *readers, "{name}");
        }
        // One file linked into three folders is one row.
        let shared = homes.claude.join("skills/h-claude");
        for dir in [
            homes.codex.join("skills"),
            homes.home.join(".agents/skills"),
        ] {
            std::os::unix::fs::symlink(&shared, dir.join("h-claude")).unwrap();
        }
        let linked = row(&project, &homes, "h-claude");
        assert_eq!(linked.entries.len(), 3);
        // A dead link and an unreadable SKILL.md are named; the rest list.
        std::os::unix::fs::symlink("/nowhere", homes.claude.join("skills/dead")).unwrap();
        std::fs::create_dir_all(homes.claude.join("skills/bad/SKILL.md")).unwrap();
        let got = read(&project, &homes);
        assert_eq!(got.rows.len(), 8);
        for name in ["dead", "bad"] {
            assert!(got.errors.iter().any(|e| e.contains(name)), "{got:?}");
        }
    }

    #[test]
    fn claude_switch_round_trips() {
        let (_t, project, homes) = world();
        skill(homes.claude.join("skills"), "a");
        std::os::unix::fs::symlink(homes.claude.join("skills/a"), homes.claude.join("skills/b"))
            .unwrap();
        skill(homes.claude.join("skills"), "other");
        let user = homes.claude.join("settings.json");
        let before =
            "{\n  \"model\": \"x\",\n  \"skillOverrides\": {\n    \"zed\": \"off\",\n    \"odd\": true\n  }\n}\n";
        put(&user, before);
        let linked = row(&project, &homes, "a");
        let off = switch(&project, &homes, &linked, Harness::Claude, false);
        assert_eq!(off, Ok(State::Off));
        let text = std::fs::read_to_string(&user).unwrap();
        assert!(text.contains("\"a\"") && text.contains("\"b\""), "{text}");
        assert_eq!(row(&project, &homes, "a").claude_off, ["a", "b"]);
        assert_eq!(state(&project, &homes, "a", Harness::Opencode), State::On);
        // Two switches at once keep both changes.
        let other = row(&project, &homes, "other");
        std::thread::scope(|s| {
            s.spawn(|| switch(&project, &homes, &linked, Harness::Claude, false));
            s.spawn(|| switch(&project, &homes, &other, Harness::Claude, false));
        });
        assert_eq!(state(&project, &homes, "a", Harness::Claude), State::Off);
        assert_eq!(
            state(&project, &homes, "other", Harness::Claude),
            State::Off
        );
        for r in [&linked, &other] {
            assert_eq!(
                switch(&project, &homes, r, Harness::Claude, true),
                Ok(State::On)
            );
        }
        assert_eq!(std::fs::read_to_string(&user).unwrap(), before);
        // A project skill writes the local file and leaves no copy beside it.
        let local = project.join(".claude/settings.local.json");
        skill(project.join(".claude/skills"), "p");
        put(&local, "{}\n");
        let p = row(&project, &homes, "p");
        assert_eq!(
            switch(&project, &homes, &p, Harness::Claude, false),
            Ok(State::Off)
        );
        assert!(!local.with_file_name("settings.local.json.fno-bak").exists());
        // A project rule that says on beats the user file.
        put(&local, r#"{"skillOverrides":{"a":"on"}}"#);
        assert_eq!(
            switch(&project, &homes, &linked, Harness::Claude, false),
            Err(SwitchError::StillDecided {
                path: local,
                on: false
            })
        );
        put(&user, "{ not json");
        let refused = switch(&project, &homes, &linked, Harness::Claude, false);
        assert!(matches!(refused, Err(SwitchError::Config { .. })));
        assert_eq!(std::fs::read_to_string(&user).unwrap(), "{ not json");
    }

    #[test]
    fn codex_switch_round_trips() {
        let (_t, project, homes) = world();
        skill(homes.home.join(".agents/skills"), "a");
        let config = homes.codex.join("config.toml");
        let before = "# mine\nmodel = \"x\"\n\n[tui]\nnotify = true\n";
        put(&config, before);
        let a = row(&project, &homes, "a");
        assert_eq!(
            switch(&project, &homes, &a, Harness::Codex, false),
            Ok(State::Off)
        );
        assert_eq!(state(&project, &homes, "a", Harness::Opencode), State::On);
        assert_eq!(
            switch(&project, &homes, &a, Harness::Codex, true),
            Ok(State::On)
        );
        assert_eq!(std::fs::read_to_string(&config).unwrap(), before);
        // A `name` rule stays; a later path rule beats it.
        let named = "[[skills.config]]\nname = \"a\"\nenabled = false\n";
        put(&config, named);
        assert_eq!(
            switch(&project, &homes, &a, Harness::Codex, true),
            Ok(State::On)
        );
        assert!(std::fs::read_to_string(&config).unwrap().starts_with(named));
        put(&config, "not = [toml");
        let refused = switch(&project, &homes, &a, Harness::Codex, false);
        assert!(matches!(refused, Err(SwitchError::Config { .. })));
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "not = [toml");
    }

    #[test]
    fn opencode_switch_round_trips() {
        let (_t, project, homes) = world();
        skill(homes.opencode.join("skills"), "a");
        let config = homes.opencode.join("opencode.json");
        let a = row(&project, &homes, "a");
        let v2 = "{\n  \"permissions\": [\n    {\n      \"action\": \"bash\",\n      \"resource\": \"*\",\n      \"effect\": \"ask\"\n    }\n  ]\n}\n";
        let v1 = "{\n  \"permission\": {\n    \"bash\": \"ask\"\n  }\n}\n";
        for before in [v2, v1] {
            put(&config, before);
            assert_eq!(
                switch(&project, &homes, &a, Harness::Opencode, false),
                Ok(State::Off)
            );
            assert_eq!(
                switch(&project, &homes, &a, Harness::Opencode, true),
                Ok(State::On)
            );
            assert_eq!(std::fs::read_to_string(&config).unwrap(), before);
        }
        // A v1 key that sits before a wildcard allow still turns off.
        put(
            &config,
            r#"{"permission":{"skill":{"a":"allow","*":"allow"}}}"#,
        );
        assert_eq!(
            switch(&project, &homes, &a, Harness::Opencode, false),
            Ok(State::Off)
        );
        // A wider deny gets an exact allow after it.
        put(
            &config,
            r#"{"permissions":[{"action":"skill","resource":"*","effect":"deny"}]}"#,
        );
        assert_eq!(
            switch(&project, &homes, &a, Harness::Opencode, true),
            Ok(State::On)
        );
        // A project `allow *` undoes a user deny.
        let own = project.join("opencode.json");
        put(
            &own,
            r#"{"permissions":[{"action":"skill","resource":"*","effect":"allow"}]}"#,
        );
        assert_eq!(
            switch(&project, &homes, &a, Harness::Opencode, false),
            Err(SwitchError::StillDecided {
                path: own,
                on: false
            })
        );
        let commented = "{\n  // mine\n}\n";
        put(&config, commented);
        let refused = switch(&project, &homes, &a, Harness::Opencode, false);
        assert!(matches!(refused, Err(SwitchError::Config { .. })));
        assert_eq!(std::fs::read_to_string(&config).unwrap(), commented);
    }
}
