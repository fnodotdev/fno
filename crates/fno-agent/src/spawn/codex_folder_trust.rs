//! What Codex's screen would stop on in a folder, asked before a pane opens.
//!
//! The screen waits for a key when the folder is marked untrusted, and when a
//! hook that would run is not approved. A pane has nobody to press that key, so
//! a pane start or a pane resume refuses first and names what to review. A
//! thread and a one-time worker have no such screen: Codex leaves those hooks
//! off and goes on.
//!
//! The hooks come from Codex's own `hooks/list`. It names a project's hooks only
//! while the folder is trusted, so the question goes to an app-server of its own
//! that reads the folder as trusted for this one answer. Nothing is written, and
//! a refused start leaves no mark behind.

use serde::Deserialize;
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// How long a pane waits for the answer. A listing without plugins takes 0.1s.
const ANSWER_WAIT: Duration = Duration::from_secs(5);

const LIST_ID: u64 = 2;

/// One answer about the hooks of a launch.
#[derive(Debug, PartialEq)]
pub(crate) enum Checked {
    Clear,
    Refused(String),
    /// Codex gave no answer. The launch goes on, and this line says so.
    Unanswered(String),
}

impl Checked {
    /// The refusal, or None after the no-answer line is printed.
    pub(crate) fn refusal(self) -> Option<String> {
        match self {
            Checked::Clear => None,
            Checked::Refused(why) => Some(why),
            Checked::Unanswered(line) => {
                // The mux shows a person only marked lines, see `person_lines`.
                eprintln!("hook check: {line}");
                None
            }
        }
    }
}

/// The path fno names a folder by to Codex, whatever the spawn called it: `.`,
/// `../repo`, `repo/` or a link. Codex keeps marks and hook approvals by path, so
/// the check and the pane must both use this one.
pub(crate) fn real_folder(cwd: &Path) -> PathBuf {
    let whole = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    crate::paths::resolve_loose(&whole)
}

/// The refusal for a pane start in `cwd`. The operator's typed hook setting
/// answers the hook question, never the folder one.
pub(crate) fn pane_refusal(cwd: &Path, harness_args: &[String]) -> Option<String> {
    let cwd = &real_folder(cwd);
    if let Some(why) = untrusted_refusal(cwd) {
        return Some(why);
    }
    if crate::codex_hook_trust::hooks_unreviewed_by_operator(harness_args) {
        return None;
    }
    folder_hooks(cwd).refusal()
}

/// The refusal for a pane resume in `cwd`: the folder, its hooks and the fno
/// hooks. A refusal is the only line printed, because the mux shows one.
pub(crate) fn resume_refusal(cwd: &Path) -> Option<String> {
    let cwd = &real_folder(cwd);
    if let Some(why) = untrusted_refusal(cwd) {
        return Some(why);
    }
    let (hooks, fno) = (
        folder_hooks(cwd),
        crate::codex_hook_trust::check_before_launch(),
    );
    match (hooks, fno) {
        (Checked::Refused(why), _) | (_, Checked::Refused(why)) => Some(why),
        (hooks, fno) => [hooks, fno].into_iter().find_map(Checked::refusal),
    }
}

// ---------------------------------------------------------------------------
// The mark of a folder
// ---------------------------------------------------------------------------

/// The folders whose mark covers `cwd`, in the order Codex reads them: the
/// folder, the root of its worktree, and the main checkout.
fn covering_folders(cwd: &Path) -> Vec<String> {
    let mut folders: Vec<PathBuf> = vec![cwd.to_path_buf()];
    folders.extend(crate::paths::worktree_toplevel(cwd));
    folders.extend(crate::paths::canonical_repo_root(cwd));
    let mut keys: Vec<String> = Vec::new();
    for folder in folders {
        for path in [crate::paths::resolve_loose(&folder), folder] {
            let key = path.to_string_lossy().into_owned();
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    keys
}

fn mark_of<'a>(doc: &'a toml_edit::DocumentMut, folder: &str) -> Option<&'a str> {
    doc.get("projects")?
        .get(folder)?
        .get("trust_level")?
        .as_str()
}

/// The name of the `untrusted` mark that covers these folders. The first folder
/// with a mark decides, as in Codex, but a mark a person left under another name
/// of a folder, such as a link, counts too: Codex reads that name only when it is
/// started with it.
fn untrusted_folder(doc: &toml_edit::DocumentMut, folders: &[String]) -> Option<String> {
    let untrusted: Vec<(&str, PathBuf)> = doc
        .get("projects")
        .and_then(|projects| projects.as_table_like())?
        .iter()
        .map(|(name, _)| name)
        .filter(|name| mark_of(doc, name) == Some("untrusted"))
        .map(|name| (name, crate::paths::resolve_loose(Path::new(name))))
        .collect();
    for folder in folders {
        let named = untrusted
            .iter()
            .find(|(name, real)| name == folder || real == Path::new(folder));
        if let Some((name, _)) = named {
            return Some(name.to_string());
        }
        if mark_of(doc, folder).is_some() {
            return None;
        }
    }
    None
}

/// `$CODEX_HOME/config.toml` and its content, empty when there is none. None for
/// a file that does not read or parse: it is left alone, and Codex names the
/// error itself.
fn user_config() -> Option<(PathBuf, toml_edit::DocumentMut)> {
    let path = crate::codex_store::codex_home()?.join("config.toml");
    // Behind a link the real file is the one to write.
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return None,
    };
    Some((path, text.parse().ok()?))
}

fn untrusted_refusal(cwd: &Path) -> Option<String> {
    let (config, doc) = user_config()?;
    let marked = untrusted_folder(&doc, &covering_folders(cwd))?;
    Some(format!(
        "Codex marks {marked:?} untrusted, and its screen stops there until a person answers, so no pane was started and the mark stays. Change that mark in {config:?} if you trust the folder, or start the worker as a thread or a one-time worker (`--as thread`, `--as headless`), where the hooks of that project stay off."
    ))
}

/// Mark `cwd` trusted when nothing marks it yet, so a pane reaches its prompt
/// and not the folder question, which has no session id and stalls every read
/// behind it. A mark that is there stays as it is. Best effort: on any failure
/// the pane still starts.
pub(crate) fn trust_unmarked_folder(cwd: &Path) -> bool {
    let Some((path, mut doc)) = user_config() else {
        return false;
    };
    let cwd = real_folder(cwd);
    let folders = covering_folders(&cwd);
    if !fill_missing_mark(&mut doc, &cwd, &folders) {
        return false;
    }
    write_atomic(&path, &doc.to_string()).is_ok()
}

/// Whether `doc` changed.
fn fill_missing_mark(doc: &mut toml_edit::DocumentMut, cwd: &Path, folders: &[String]) -> bool {
    let key = cwd.to_string_lossy().into_owned();
    if mark_of(doc, &key).is_some() || untrusted_folder(doc, folders).is_some() {
        return false;
    }
    // A `projects` key that is not a table means the config is not the shape
    // codex reads; it is left as it is.
    let row = doc
        .entry("projects")
        .or_insert(toml_edit::table())
        .as_table_like_mut()
        .and_then(|projects| {
            projects
                .entry(&key)
                .or_insert(toml_edit::value(toml_edit::InlineTable::new()))
                .as_table_like_mut()
        });
    match row {
        Some(row) => row
            .insert("trust_level", toml_edit::value("trusted"))
            .is_none(),
        None => false,
    }
}

/// Temp file plus rename: two starts of one folder never leave a torn file.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    // The file can hold keys, so it is private until it has the mode of the file
    // it replaces.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    if let Ok(now) = std::fs::metadata(path) {
        file.set_permissions(now.permissions())?;
    }
    file.write_all(text.as_bytes())?;
    std::fs::rename(&tmp, path)
}

// ---------------------------------------------------------------------------
// The hooks of a folder
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct Frame {
    id: Option<serde_json::Value>,
    result: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Listing {
    data: Vec<Folder>,
}

#[derive(Deserialize)]
struct Folder {
    hooks: Vec<Hook>,
    /// What Codex could not read there. Its hooks are then not all listed.
    #[serde(default)]
    errors: Vec<serde::de::IgnoredAny>,
}

/// The row of `hooks/list` this check needs. A row that lacks one of these is
/// no answer, never a hook left out.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hook {
    /// The file, the event and the place in it.
    key: String,
    enabled: bool,
    trust_status: String,
}

impl Hook {
    fn waits_for_review(&self) -> bool {
        self.enabled && !matches!(self.trust_status.as_str(), "trusted" | "managed")
    }
}

fn folder_hooks(cwd: &Path) -> Checked {
    match list_hooks(cwd) {
        Some(hooks) => verdict(&hooks, cwd),
        None => Checked::Unanswered(format!(
            "Codex gave no answer about the hooks in {cwd:?}, so they were not checked"
        )),
    }
}

fn verdict(hooks: &[Hook], cwd: &Path) -> Checked {
    // Quoted: a project picks its own file names, and this line reaches a
    // terminal and a one-line mux notice.
    let waiting: Vec<String> = hooks
        .iter()
        .filter(|hook| hook.waits_for_review())
        .map(|hook| format!("{:?}", hook.key))
        .collect();
    if waiting.is_empty() {
        return Checked::Clear;
    }
    Checked::Refused(format!(
        "Codex would stop in {cwd:?} to ask about hooks nobody approved, so no pane was started: {}. Open Codex in that folder and review them, or start the worker as a thread or a one-time worker (`--as thread`, `--as headless`), where those hooks stay off.",
        waiting.join(", ")
    ))
}

/// Codex's list of the hooks a trusted `cwd` has. None without an answer in
/// time. Plugins are off: the fno ones have their own check, a pane runs no
/// other, and a start with plugins syncs the git marketplaces.
fn list_hooks(cwd: &Path) -> Option<Vec<Hook>> {
    let trusted = json!({cwd.to_string_lossy(): {"trust_level": "trusted"}});
    let projects = crate::codex_profile::toml_inline(&trusted);
    let mut child = Command::new("codex")
        .args(["app-server", "-c", "features.plugins=false", "-c"])
        .arg(format!("projects={projects}"))
        // Away from the folder, so only the question names it.
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let answer = ask_child(&mut child, cwd);
    // It ends at the end of its input too, so a failed kill leaves nothing.
    drop(child.kill());
    drop(child.wait());
    answer
}

fn ask_child(child: &mut std::process::Child, cwd: &Path) -> Option<Vec<Hook>> {
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let client = json!({"name": "fno", "version": env!("CARGO_PKG_VERSION")});
    for frame in [
        json!({"id": 1, "method": "initialize", "params": {"clientInfo": client}}),
        json!({"method": "initialized"}),
        json!({"id": LIST_ID, "method": "hooks/list", "params": {"cwds": [cwd]}}),
    ] {
        writeln!(stdin, "{frame}").ok()?;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let listed = BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
            .find_map(|line| listing(&line));
        // The receiver is gone once the wait ran out, so the send may fail.
        drop(tx.send(listed));
    });
    // `stdin` stays open until here: Codex stops at the end of its input.
    rx.recv_timeout(ANSWER_WAIT).ok()??
}

/// The answer to the question, when `line` is that answer. The inner None is an
/// answer with no whole list.
fn listing(line: &str) -> Option<Option<Vec<Hook>>> {
    let frame: Frame = serde_json::from_str(line).ok()?;
    if frame.id != Some(json!(LIST_ID)) {
        return None;
    }
    let listed = frame
        .result
        .and_then(|result| serde_json::from_value::<Listing>(result).ok())
        .filter(|listed| !listed.data.is_empty())
        .filter(|listed| listed.data.iter().all(|at| at.errors.is_empty()));
    Some(listed.map(|listed| listed.data.into_iter().flat_map(|at| at.hooks).collect()))
}

#[cfg(test)]
#[path = "codex_folder_trust_tests.rs"]
mod tests;
