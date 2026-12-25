//! What a spawned worker loads beyond the blank slate: `--kit <id>` resolves
//! a pack's declared skill list against this machine's installed plugins
//! and home skill folders, builds a small second `--plugin-dir`, and cleans
//! up the folders old spawns left behind. A kit grants nothing: no hook, no
//! permission, no MCP server travels with it (a skill that carries one is
//! reported and left out, never copied).
//!
//! Three steps, so a test needs no spawn: [`resolve`] reads only, [`build`]
//! copies files, [`prune`] removes old folders a live job or process does
//! not still name. [`settle`] joins them for the client, the one entry a
//! spawn calls.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::plugins::manifest::{Kit, KitSkill};
use super::plugins::verify::load_manifest;
use crate::backlog::dispatch_resolve::{
    read_installed_plugins, InstalledPlugins, PluginInstallRow,
};

/// Why a kit never resolved at all: every variant stops the spawn before
/// anything is built.
#[derive(Debug, PartialEq, Eq)]
pub enum KitError {
    /// No pack under `<plugin_root>/plugins/*` declares this kit id.
    Unknown(String),
    /// Two packs declare the same kit id; the lead must rename one.
    DeclaredTwice {
        kit_id: String,
        first_pack: String,
        second_pack: String,
    },
    /// A required skill did not resolve. Each entry is `(id, reason)`.
    RequiredMissing(Vec<(String, String)>),
}

impl std::fmt::Display for KitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KitError::Unknown(id) => write!(f, "no installed pack declares kit {id:?}"),
            KitError::DeclaredTwice {
                kit_id,
                first_pack,
                second_pack,
            } => write!(
                f,
                "kit {kit_id:?} is declared by two packs: {first_pack} and {second_pack}"
            ),
            KitError::RequiredMissing(missing) => {
                let names = missing
                    .iter()
                    .map(|(id, reason)| format!("{id} ({reason})"))
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(f, "required skill(s) did not load: {names}")
            }
        }
    }
}

/// Why one declared skill did not load. Not a [`resolve`]-level failure: a
/// kit still resolves with it left out, unless it was required. A newtype
/// rather than a bare string, so a reader sees a typed reason on the seam.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LeftOutReason(String);

impl LeftOutReason {
    fn new(text: impl Into<String>) -> Self {
        LeftOutReason(text.into())
    }
}

impl std::fmt::Display for LeftOutReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// One skill the kit actually loads: its id and the real folder to copy.
#[derive(Debug)]
pub struct Loaded {
    pub id: String,
    pub dir: PathBuf,
}

/// One skill the kit asked for that did not load, and why.
#[derive(Debug)]
pub struct LeftOut {
    pub id: String,
    pub required: bool,
    pub reason: String,
}

/// A kit read against this machine, read-only. Carries enough to print the
/// status line and to [`build`] the folder; never touches disk beyond the
/// read that produced it.
#[derive(Debug)]
pub struct Resolved {
    pub kit_id: String,
    pub pack_id: String,
    pub loaded: Vec<Loaded>,
    pub left_out: Vec<LeftOut>,
    /// A loaded `plugin:skill` whose own plugin declares hooks or an MCP
    /// server at the plugin level: named once even when several of the
    /// kit's skills come from the same plugin (decision 6).
    pub plugin_notes: Vec<String>,
}

impl Resolved {
    /// `kit growth: 2 loaded, 1 missing (survey-design: ...)`.
    pub fn status_line(&self) -> String {
        let mut line = format!("kit {}: {} loaded", self.kit_id, self.loaded.len());
        if !self.left_out.is_empty() {
            let detail = self
                .left_out
                .iter()
                .map(|l| format!("{}: {}", l.id, l.reason))
                .collect::<Vec<_>>()
                .join("; ");
            line.push_str(&format!(", {} missing ({detail})", self.left_out.len()));
        }
        for note in &self.plugin_notes {
            line.push_str(&format!(". {note}"));
        }
        line
    }
}

/// Read every pack's manifest under `<plugin_root>/plugins/*`, find the one
/// that declares `kit_id`, and resolve each of its skills against `home`.
/// Read-only: no folder is built here.
pub fn resolve(kit_id: &str, plugin_root: &Path, home: &Path) -> Result<Resolved, KitError> {
    let (pack_id, kit) = find_kit(kit_id, plugin_root)?;
    let installed = read_installed_plugins(home);
    let mut loaded = Vec::new();
    let mut left_out = Vec::new();
    let mut plugin_notes = Vec::new();
    let mut missing_required = Vec::new();
    for skill in &kit.skills {
        match resolve_skill(skill, home, &installed, &mut plugin_notes) {
            Ok(dir) => loaded.push(Loaded {
                id: skill.id.clone(),
                dir,
            }),
            Err(reason) => {
                if skill.required {
                    missing_required.push((skill.id.clone(), reason.to_string()));
                }
                left_out.push(LeftOut {
                    id: skill.id.clone(),
                    required: skill.required,
                    reason: reason.to_string(),
                });
            }
        }
    }
    if !missing_required.is_empty() {
        return Err(KitError::RequiredMissing(missing_required));
    }
    Ok(Resolved {
        kit_id: kit_id.to_string(),
        pack_id,
        loaded,
        left_out,
        plugin_notes,
    })
}

/// The one pack under `plugin_root/plugins/*` that declares `kit_id`, or
/// the typed refusal when none or two do.
fn find_kit(kit_id: &str, plugin_root: &Path) -> Result<(String, Kit), KitError> {
    let packs_dir = plugin_root.join("plugins");
    let mut owner: Option<(String, Kit)> = None;
    let Ok(entries) = std::fs::read_dir(&packs_dir) else {
        return Err(KitError::Unknown(kit_id.to_string()));
    };
    for entry in entries.flatten() {
        let pack_dir = entry.path();
        if !pack_dir.is_dir() {
            continue;
        }
        let Ok(manifest) = load_manifest(&pack_dir) else {
            continue;
        };
        let Some(kit) = manifest.kits.iter().find(|k| k.id == kit_id) else {
            continue;
        };
        if let Some((first_pack, _)) = &owner {
            return Err(KitError::DeclaredTwice {
                kit_id: kit_id.to_string(),
                first_pack: first_pack.clone(),
                second_pack: manifest.id.clone(),
            });
        }
        owner = Some((manifest.id.clone(), kit.clone()));
    }
    owner.ok_or_else(|| KitError::Unknown(kit_id.to_string()))
}

/// Resolve one declared skill to a real, readable folder. `plugin_notes`
/// collects decision 6's note the first time a loaded `plugin:skill`'s own
/// plugin declares plugin-level hooks or an MCP server.
fn resolve_skill(
    skill: &KitSkill,
    home: &Path,
    installed: &InstalledPlugins,
    plugin_notes: &mut Vec<String>,
) -> Result<PathBuf, LeftOutReason> {
    let dir = match skill.id.split_once(':') {
        Some((plugin, name)) => plugin_skill_dir(plugin, name, installed, plugin_notes)?,
        None => home_skill_dir(home, &skill.id).ok_or_else(|| {
            LeftOutReason::new("not under the user's own skill or plugin folders")
        })?,
    };
    let dir = real_path_if_allowed(&dir, home)?;
    check_skill_folder(&dir)?;
    Ok(dir)
}

/// A skill folder that is itself a symlink loads from its real path, kept
/// only when that real path stays under `~/.claude/skills`, `~/.agents` or
/// `~/.claude/plugins` (plan decision 4). A symlink elsewhere inside the
/// folder still refuses, via `walk_files` below. A non-symlink folder
/// passes through unchanged.
fn real_path_if_allowed(dir: &Path, home: &Path) -> Result<PathBuf, LeftOutReason> {
    if !dir
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        return Ok(dir.to_path_buf());
    }
    let real = std::fs::canonicalize(dir)
        .map_err(|e| LeftOutReason::new(format!("the skill folder's link target: {e}")))?;
    // `real` is canonicalized, so each root is too (macOS's /tmp -> /private/tmp
    // is the live case: an uncanonicalized root would never prefix-match a
    // folder actually under it). A root that cannot canonicalize (missing) is
    // kept as-is; it only needs to match an existing, canonicalized `real`.
    let canon_or_self = |p: PathBuf| std::fs::canonicalize(&p).unwrap_or(p);
    let allowed = [
        canon_or_self(home.join(".claude").join("skills")),
        canon_or_self(home.join(".agents")),
        canon_or_self(home.join(".claude").join("plugins")),
    ];
    if allowed.iter().any(|root| real.starts_with(root)) {
        Ok(real)
    } else {
        Err(LeftOutReason::new(
            "the skill folder's real path leaves ~/.claude/skills, ~/.agents or ~/.claude/plugins",
        ))
    }
}

/// `~/.claude/skills/<id>` then `~/.agents/skills/<id>`: the first with a
/// `SKILL.md` wins, the same order Claude itself loads a bare skill in.
fn home_skill_dir(home: &Path, id: &str) -> Option<PathBuf> {
    for base in [
        home.join(".claude").join("skills"),
        home.join(".agents").join("skills"),
    ] {
        let dir = base.join(id);
        if dir.join("SKILL.md").is_file() {
            return Some(dir);
        }
    }
    None
}

/// A `plugin:skill` id's folder: the installed plugin record's newest
/// non-project-scope row, then that plugin's own `skills/<name>`. Two
/// installs of the same plugin name under different marketplaces is
/// reported, naming both, never guessed.
fn plugin_skill_dir(
    plugin: &str,
    name: &str,
    installed: &InstalledPlugins,
    plugin_notes: &mut Vec<String>,
) -> Result<PathBuf, LeftOutReason> {
    let matches: Vec<(&String, &Vec<PluginInstallRow>)> = installed
        .plugins
        .iter()
        .filter(|(key, _)| key.split('@').next() == Some(plugin))
        .collect();
    if matches.is_empty() {
        return Err(LeftOutReason::new(format!(
            "plugin {plugin} is not installed"
        )));
    }
    if matches.len() > 1 {
        let names: Vec<&str> = matches.iter().map(|(key, _)| key.as_str()).collect();
        return Err(LeftOutReason::new(format!(
            "plugin {plugin} is installed under more than one marketplace ({})",
            names.join(", ")
        )));
    }
    let (key, installs) = *matches.first().expect("checked non-empty above");
    if installed.disabled.contains(key) {
        return Err(LeftOutReason::new(format!("plugin {plugin} is turned off")));
    }
    let row = installs
        .iter()
        .rev()
        .find(|r| r.scope.as_deref() != Some("project"))
        .ok_or_else(|| {
            LeftOutReason::new(format!("plugin {plugin} has only a project-scope install"))
        })?;
    let install_path = Path::new(&row.install_path);
    let dir = install_path.join("skills").join(name);
    if !dir.join("SKILL.md").is_file() {
        return Err(LeftOutReason::new(format!("{key} has no skill {name}")));
    }
    if install_path.join("hooks").join("hooks.json").is_file()
        || install_path.join(".mcp.json").is_file()
    {
        let note = format!(
            "{key} declares hooks or an MCP server at the plugin level; \
             the kit folder carries neither"
        );
        if !plugin_notes.contains(&note) {
            plugin_notes.push(note);
        }
    }
    Ok(dir)
}

/// The SKILL.md frontmatter fields decision 5 checks for, typed rather
/// than read by string key off a generic map (docs/rust-style.md R1).
#[derive(Debug, serde::Deserialize, Default)]
struct SkillFrontmatter {
    hooks: Option<Value>,
    #[serde(rename = "allowed-tools")]
    allowed_tools: Option<Value>,
}

fn read_skill_frontmatter(skill_md: &Path) -> Result<SkillFrontmatter, LeftOutReason> {
    let text = std::fs::read_to_string(skill_md)
        .map_err(|e| LeftOutReason::new(format!("SKILL.md did not read: {e}")))?;
    // CRLF opens the same block: a bare "\n" check would miss it and read
    // the file as carrying no frontmatter at all, hiding a real hooks or
    // allowed-tools line instead of refusing it.
    let rest = match text
        .strip_prefix("---\r\n")
        .or_else(|| text.strip_prefix("---\n"))
    {
        Some(rest) => rest,
        None => return Ok(SkillFrontmatter::default()),
    };
    let Some(end) = rest.find("\n---") else {
        return Err(LeftOutReason::new(
            "SKILL.md opens a frontmatter block with no closing line",
        ));
    };
    serde_yaml_ng::from_str(&rest[..end])
        .map_err(|e| LeftOutReason::new(format!("SKILL.md frontmatter did not parse: {e}")))
}

/// Decision 5's left-out checks, shared by a `plugin:skill` and a bare
/// skill: a declared hook, a pre-approved tool, a nested plugin or its own
/// hook/MCP file, a symlink anywhere inside, and a reach outside the
/// folder (`CLAUDE_PLUGIN_ROOT`, or `SKILL.md` naming `../`). Read-only;
/// fails closed on unreadable or unparseable frontmatter.
fn check_skill_folder(dir: &Path) -> Result<(), LeftOutReason> {
    if dir.join("hooks").join("hooks.json").is_file() {
        return Err(LeftOutReason::new("the skill folder carries its own hooks"));
    }
    if dir.join(".mcp.json").is_file() {
        return Err(LeftOutReason::new(
            "the skill folder carries its own MCP config",
        ));
    }
    if dir.join(".claude-plugin").is_dir() {
        return Err(LeftOutReason::new(
            "the skill folder is a nested plugin of its own",
        ));
    }
    let skill_md = dir.join("SKILL.md");
    let frontmatter = read_skill_frontmatter(&skill_md)?;
    if frontmatter.hooks.is_some() {
        return Err(LeftOutReason::new("the skill declares hooks"));
    }
    if frontmatter.allowed_tools.is_some() {
        return Err(LeftOutReason::new(
            "the skill pre-approves tools (allowed-tools)",
        ));
    }
    if std::fs::read_to_string(&skill_md).is_ok_and(|text| text.contains("../")) {
        return Err(LeftOutReason::new(
            "SKILL.md reaches outside its own folder (../)",
        ));
    }
    for file in walk_files(dir)? {
        let is_text = file.extension().and_then(|e| e.to_str()).is_some_and(|e| {
            matches!(
                e,
                "md" | "txt" | "sh" | "py" | "js" | "ts" | "json" | "yaml" | "yml"
            )
        });
        if is_text
            && std::fs::read_to_string(&file).is_ok_and(|text| text.contains("CLAUDE_PLUGIN_ROOT"))
        {
            return Err(LeftOutReason::new(
                "a file in the skill reaches outside its own folder (CLAUDE_PLUGIN_ROOT)",
            ));
        }
    }
    Ok(())
}

/// Every file under `dir`, recursively. A symlink anywhere inside refuses
/// the whole skill, the same rule `spawn/plugins/install.rs`'s `walk` holds
/// for a pack.
fn walk_files(dir: &Path) -> Result<Vec<PathBuf>, LeftOutReason> {
    let mut out = Vec::new();
    let entries = std::fs::read_dir(dir)
        .map_err(|e| LeftOutReason::new(format!("{}: {e}", dir.display())))?;
    for entry in entries {
        let entry = entry.map_err(|e| LeftOutReason::new(e.to_string()))?;
        let kind = entry
            .file_type()
            .map_err(|e| LeftOutReason::new(e.to_string()))?;
        let path = entry.path();
        if kind.is_symlink() {
            return Err(LeftOutReason::new("the skill folder holds a symlink"));
        }
        if kind.is_dir() {
            out.extend(walk_files(&path)?);
        } else {
            out.push(path);
        }
    }
    Ok(out)
}

/// Copy a resolved kit's loaded skills into one small folder: a minimal
/// `.claude-plugin/plugin.json` beside a `skills/<name>` per loaded skill.
/// Builds in a dot-prefixed sibling and renames into place, so a half-built
/// folder is never passed to a worker. `fs::copy` keeps the executable bit.
pub fn build(resolved: &Resolved, kits_dir: &Path, worker: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(kits_dir)?;
    let name = format!("{worker}-{}", super::plugins::random_hex(6));
    let building = kits_dir.join(format!(".{name}"));
    let finished = kits_dir.join(&name);
    if building.exists() {
        std::fs::remove_dir_all(&building)?;
    }
    std::fs::create_dir_all(building.join(".claude-plugin"))?;
    std::fs::write(
        building.join(".claude-plugin").join("plugin.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "name": format!("kit-{}", resolved.kit_id),
        }))?,
    )?;
    let skills_root = building.join("skills");
    for loaded in &resolved.loaded {
        let folder_name = loaded.id.rsplit(':').next().unwrap_or(&loaded.id);
        copy_dir(&loaded.dir, &skills_root.join(folder_name))?;
    }
    std::fs::rename(&building, &finished)?;
    Ok(finished)
}

fn copy_dir(src: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Decision 8: remove every built kit folder in `kits_dir` older than one
/// day, unless `named` says a saved job or a live process still holds it
/// (checked by folder name, the injected seam a test fakes without
/// touching real jobs, mirroring `unnamed_route_files`).
pub fn prune(kits_dir: &Path, named: &dyn Fn(&str) -> bool, now: SystemTime) {
    const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
    let Ok(entries) = std::fs::read_dir(kits_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let age = now.duration_since(modified).unwrap_or(Duration::ZERO);
        // A dot-prefixed folder is `build`'s own staging sibling: nothing
        // ever names it by that path, so one past MAX_AGE is a crashed or
        // interrupted build, not a live kit, and is always removed - the
        // `named` check below only applies to a build's final, renamed name.
        if age < MAX_AGE || (!file_name.starts_with('.') && named(file_name)) {
            continue;
        }
        if let Err(e) = std::fs::remove_dir_all(&path) {
            eprintln!(
                "fno agent spawn: kit cleanup: {} did not remove: {e}",
                path.display()
            );
        }
    }
}

/// Whether a saved job's `respawnFlags` or a live process argv still names
/// `folder_name` under `kits_dir`.
fn kit_folder_named(folder_name: &str, kits_dir: &Path, jobs_roots: &[PathBuf]) -> bool {
    let needle = kits_dir.join(folder_name);
    let needle = needle.to_string_lossy();
    if crate::census::live_argv_contains(&needle) {
        return true;
    }
    // `None` means a saved job's state.json did not read: that job could be
    // the one naming this folder, so an unreadable job means keep, the same
    // sense resume_reroute.rs's own callers give it, never "nobody names it".
    match crate::runtime::resume_reroute::saved_job_texts(jobs_roots) {
        Some(texts) => texts.iter().any(|text| text.contains(needle.as_ref())),
        None => true,
    }
}

/// The client's one entry point: with no `kit` param, returns at once and
/// touches nothing (today's lane, unchanged). Otherwise refuses a harness
/// that is not Claude, `--as cloud`, and `--print` (none of them can carry
/// a second `--plugin-dir`), then prunes, resolves, prints the status
/// line, builds, and writes `kit_dir` into `params` for the launch lane to
/// read. The error is the process exit code.
pub fn settle(params: &mut Value, name: &str) -> Result<(), i32> {
    let Some(kit_id) = params
        .pointer("/kit")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(());
    };
    let kit_id = kit_id.to_string();
    let harness = params
        .pointer("/provider")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            crate::provider::infer_dispatch_provider(|k| std::env::var(k).ok()).to_string()
        });
    let substrate = params.pointer("/substrate").and_then(Value::as_str);
    let print = params.pointer("/print").and_then(Value::as_bool) == Some(true);
    if harness != "claude" || substrate == Some("cloud") || print {
        eprintln!(
            "fno agent spawn: --kit {kit_id} needs a Claude thread, pane or headless launch; \
             refused on {harness}{}; no worker launched, node stays dispatchable.",
            substrate.map(|s| format!(" ({s})")).unwrap_or_default()
        );
        return Err(2);
    }
    let Some(plugin_root) = crate::claude_ask::claude_plugin_root() else {
        eprintln!("fno agent spawn: --kit {kit_id}: no fno plugin root to read packs from");
        return Err(2);
    };
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let claude_home = crate::claude_ask::ClaudeHome::from_env();
    let kits_dir = crate::paths::AgentsHome::from_env().kits_dir();
    let jobs_roots = claude_home.jobs_roots();
    prune(
        &kits_dir,
        &|folder_name| kit_folder_named(folder_name, &kits_dir, &jobs_roots),
        SystemTime::now(),
    );
    let resolved = resolve(&kit_id, &plugin_root, &home).map_err(|e| {
        eprintln!(
            "fno agent spawn: --kit {kit_id}: {e}; no worker launched, node stays dispatchable."
        );
        2
    })?;
    eprintln!("{}", resolved.status_line());
    let built = build(&resolved, &kits_dir, name).map_err(|e| {
        eprintln!("fno agent spawn: --kit {kit_id}: could not build the kit folder: {e}");
        1
    })?;
    if let Some(map) = params.as_object_mut() {
        map.insert(
            "kit_dir".to_string(),
            Value::String(built.to_string_lossy().into_owned()),
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "loadout_tests.rs"]
mod tests;
