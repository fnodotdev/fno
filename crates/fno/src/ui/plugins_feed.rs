//! The `fno config plugin` feeds both hosts read: the mux settings tab and
//! the desktop app's Mods view. One parser, one door to the `fno`
//! front door, one pane launcher, so the two hosts show one list and the
//! consent prompt stays the CLI's.

use serde::Deserialize;

pub const LS: [&str; 4] = ["config", "plugin", "ls", "--json"];
pub const GALLERY: [&str; 4] = ["config", "plugin", "gallery", "--json"];

/// One mod or layout row of `ls --json`, with its pack's install commit.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Component {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub preview: String,
    #[serde(default)]
    pub recipe: String,
    pub enabled: bool,
    #[serde(default)]
    pub runs_code: bool,
    /// `run`, `feed`, `native` or `view`; a layout carries none.
    #[serde(default)]
    pub kind: String,
    /// A command mod's argv.
    #[serde(default)]
    pub run: Option<Vec<String>>,
    /// A view mod's resolved view path; empty for every other kind.
    #[serde(default)]
    pub view: Option<String>,
    /// The commit a URL install recorded; empty for a local pack.
    #[serde(skip)]
    pub commit: String,
}

#[derive(Debug, Clone, Deserialize)]
struct SourceRow {
    commit: String,
}

#[derive(Debug, Clone, Deserialize)]
struct PackRow {
    pack_id: String,
    #[serde(default)]
    source: Option<SourceRow>,
    #[serde(default)]
    mods: Vec<Component>,
    #[serde(default)]
    layouts: Vec<Component>,
}

#[derive(Debug, Deserialize)]
struct Listing {
    packs: Vec<PackRow>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Published {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub stars: u64,
    pub install: String,
    #[serde(default)]
    pub reviewed: bool,
}

#[derive(Debug, Deserialize)]
struct GalleryRead {
    repos: Vec<Published>,
}

/// A failed `fno config plugin` read, as the one line a page paints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadFailed(pub String);

impl std::fmt::Display for ReadFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// One argv shown so a reader can paste it: plain words bare, anything
/// else single-quoted.
pub fn shell_words(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            let plain = !a.is_empty()
                && a.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:@,+".contains(c));
            if plain {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The one door to the plugins owner: every read and pane runs the fno front
/// door, which hands `config plugin` to fno-agent.
fn fno_door() -> std::path::PathBuf {
    found_door().unwrap_or_else(|| "fno".into())
}

/// The door's `fno`: `$FNO_BIN`, else this executable, else for the desktop
/// app the `fno` it finds.
fn found_door() -> Option<std::path::PathBuf> {
    door_for(crate::server::fno_bin())
}

/// The `fno` this process runs for its own work: itself, or in the desktop
/// app the door's `fno`. `None` when the app finds none.
pub fn fno_path() -> Option<std::path::PathBuf> {
    own_fno(std::env::current_exe().ok()?, found_door)
}

/// `exe` itself, whatever `$FNO_BIN` pins, or `door`'s answer for the app.
fn own_fno(
    exe: std::path::PathBuf,
    door: impl FnOnce() -> Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    if is_app(&exe) {
        door()
    } else {
        Some(exe)
    }
}

/// The desktop app is its own executable, which speaks none of fno's commands.
fn is_app(exe: &std::path::Path) -> bool {
    exe.file_stem().is_some_and(|s| s == "fno-app")
}

fn door_for(exe: std::path::PathBuf) -> Option<std::path::PathBuf> {
    door_in(exe, || fno_proto::lane::which("fno"))
}

/// `exe` when it speaks fno's commands, else the `fno` beside it, else the
/// one `on_path` finds.
fn door_in(
    exe: std::path::PathBuf,
    on_path: impl FnOnce() -> Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    if !is_app(&exe) {
        return Some(exe);
    }
    let beside = exe.with_file_name("fno");
    if beside.is_file() {
        return Some(beside);
    }
    on_path()
}

/// The argv of `fno config plugin <args>` through the one door, for a host
/// that execs it as a pane's own command.
pub fn door_argv(args: &[&str]) -> Vec<String> {
    let mut argv = vec![fno_door().to_string_lossy().into_owned()];
    argv.extend(
        ["config", "plugin"]
            .iter()
            .chain(args)
            .map(|a| a.to_string()),
    );
    argv
}

pub fn fno_json(args: &[&str]) -> Result<Vec<u8>, ReadFailed> {
    fno_json_inner(fno_door(), args, None)
}

/// Run a read-only `fno config plugin` command with a wall-clock limit.
pub fn fno_read_json(args: &[&str]) -> Result<Vec<u8>, ReadFailed> {
    fno_json_inner(fno_door(), args, Some(15))
}

fn fno_json_inner(
    door: std::path::PathBuf,
    args: &[&str],
    timeout_secs: Option<u64>,
) -> Result<Vec<u8>, ReadFailed> {
    command_output(&door, args, None, timeout_secs)
}

pub fn command_output(
    door: &std::path::Path,
    args: &[&str],
    project: Option<&std::path::Path>,
    timeout_secs: Option<u64>,
) -> Result<Vec<u8>, ReadFailed> {
    let shown = format!(
        "{} {}",
        door.file_name().unwrap_or_default().to_string_lossy(),
        args.join(" ")
    );
    let mut cmd = crate::process_admission::std_command(door);
    cmd.args(args).stdin(std::process::Stdio::null());
    if let Some(project) = project {
        cmd.current_dir(project);
    }
    let result = match timeout_secs {
        Some(secs) => crate::process_admission::output_bounded(&mut cmd, secs),
        None => crate::process_admission::std_output(&mut cmd),
    };
    let out = result.map_err(|e| {
        if e.kind() == std::io::ErrorKind::TimedOut {
            ReadFailed(format!(
                "{shown} gave no answer in {}s",
                timeout_secs.unwrap_or(15)
            ))
        } else {
            ReadFailed(format!("{shown} did not start: {e}"))
        }
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let first = stderr.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        return Err(ReadFailed(format!(
            "{shown} exited {}: {}",
            out.status.code().unwrap_or(-1),
            first.trim()
        )));
    }
    Ok(out.stdout)
}

/// Parse `ls --json` into `(pack id, component)` rows, mods before layouts
/// per pack.
pub fn parse_installed(
    read: Result<Vec<u8>, ReadFailed>,
) -> Result<Vec<(String, Component)>, ReadFailed> {
    let bytes = read?;
    let listing: Listing = serde_json::from_slice(&bytes)
        .map_err(|e| ReadFailed(format!("fno {} printed no listing: {e}", LS.join(" "))))?;
    Ok(listing
        .packs
        .into_iter()
        .flat_map(|p| {
            let id = p.pack_id;
            let commit = p.source.map(|s| s.commit).unwrap_or_default();
            p.mods.into_iter().chain(p.layouts).map(move |mut c| {
                c.commit = commit.clone();
                (id.clone(), c)
            })
        })
        .collect())
}

/// Read and parse `gallery --json`.
pub fn read_gallery() -> Result<Vec<Published>, ReadFailed> {
    fno_read_json(&GALLERY).and_then(|bytes| parse_gallery(&bytes))
}

pub fn parse_gallery(bytes: &[u8]) -> Result<Vec<Published>, ReadFailed> {
    serde_json::from_slice::<GalleryRead>(bytes)
        .map(|g| g.repos)
        .map_err(|e| ReadFailed(format!("fno {} printed no gallery: {e}", GALLERY.join(" "))))
}

/// Turn `pack/id` on or off through `config plugin enable|disable`.
pub fn switch(target: &str, on: bool) -> Result<(), ReadFailed> {
    let command = if on { "enable" } else { "disable" };
    fno_json(&["config", "plugin", command, target]).map(|_| ())
}

/// Fill a declared view's live blocks by running each read through the
/// `fno` front door. A read outside the known reads never runs, here or in
/// `verify`: a view file edited after install cannot turn a redraw into a
/// write. A failed read keeps the declared rows and adds one line naming it.
pub fn fill_live(view: &mut fno_proto::pack::View) {
    let failed = view.fill_live(&|argv| {
        if !fno_proto::pack::feed_is_read(argv) {
            return None;
        }
        let (first, rest) = argv.split_first()?;
        if first != "fno" {
            return None;
        }
        let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
        serde_json::from_slice(&fno_read_json(&rest).ok()?).ok()
    });
    for argv in failed {
        view.blocks.push(fno_proto::pack::Block::Text {
            text: format!("Live read `{argv}` failed; the declared rows show."),
        });
    }
}

/// Uninstall `pack` through `config plugin remove`: its URL install's tree
/// and its record go. A built-in or active pack refuses with the reason.
pub fn remove(pack: &str) -> Result<(), ReadFailed> {
    fno_json(&["config", "plugin", "remove", pack]).map(|_| ())
}

/// The `mux pane run` argv that shows `fno config plugin <args>` in a pane
/// split to the right of `anchor`, through `sh`, which keeps the pane open on
/// the result until Enter. The argv rides as positional parameters, so no
/// word of it is shell-parsed. A split needs an anchor: neither host is a
/// pane, so FNO_PANE is unset and the focused pane rides as `--at`. `server`
/// names the mux server the pane opens on.
pub fn pane_argv(fno_text: &str, args: &[&str], anchor: u64, server: Option<&str>) -> Vec<String> {
    let mut command = vec![fno_text.to_string(), "config".into(), "plugin".into()];
    command.extend(args.iter().map(|s| s.to_string()));
    command_pane_argv(&command, anchor, server)
}

pub fn command_pane_argv(command: &[String], anchor: u64, server: Option<&str>) -> Vec<String> {
    let script = r#""$@"; printf '\n[exit %s] press enter to close\n' "$?"; read -r _"#;
    let mut argv: Vec<String> = ["mux", "pane", "run"].map(String::from).into();
    if let Some(server) = server {
        argv.extend(["--server".to_string(), server.to_string()]);
    }
    argv.extend(["--split", "right", "--at"].map(String::from));
    argv.push(anchor.to_string());
    argv.extend(["--", "sh", "-c"].map(String::from));
    argv.extend([script, "sh"].map(String::from));
    argv.extend(command.iter().cloned());
    argv
}

/// Run `fno config plugin <args>` in a new pane beside `anchor` and wait for
/// `pane run` to answer, so the caller reports the real result. Blocks: run it
/// off the UI loop.
pub fn run_in_pane(
    args: &[&str],
    what: &str,
    anchor: u64,
    server: Option<&str>,
) -> Result<(), ReadFailed> {
    let command = door_argv(args);
    run_command_in_pane(&command, what, anchor, server)
}

pub fn run_command_in_pane(
    command: &[String],
    what: &str,
    anchor: u64,
    server: Option<&str>,
) -> Result<(), ReadFailed> {
    if anchor == 0 {
        return Err(ReadFailed("No pane to split yet".into()));
    }
    let fno = fno_door();
    let argv = command_pane_argv(command, anchor, server);
    let mut cmd = crate::process_admission::std_command(&fno);
    cmd.args(&argv).stdin(std::process::Stdio::null());
    let out = crate::process_admission::std_output(&mut cmd)
        .map_err(|e| ReadFailed(format!("{what} did not open a pane: {e}")))?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let first = stderr.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    Err(ReadFailed(format!(
        "{what} did not open a pane: exit {}: {}",
        out.status.code().unwrap_or(-1),
        first.trim()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_json_names_the_command_and_does_not_panic() {
        let err = parse_installed(Ok(b"Traceback: boom".to_vec())).unwrap_err();
        assert!(
            err.0
                .starts_with("fno config plugin ls --json printed no listing:"),
            "{err}"
        );
    }

    #[test]
    fn empty_pack_listing_parses_as_no_installed_components() {
        assert_eq!(
            parse_installed(Ok(br#"{"packs":[]}"#.to_vec())).unwrap(),
            []
        );
    }

    #[cfg(unix)]
    #[test]
    fn bounded_read_reports_a_child_that_never_answers() {
        let dir = std::env::temp_dir().join(format!("fno-plugin-read-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let child = crate::write_exec_stub(&dir, "fno", "#!/bin/sh\nsleep 5\n");
        let error = fno_json_inner(child, &LS, Some(1)).unwrap_err();
        assert_eq!(error.0, "fno config plugin ls --json gave no answer in 1s");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_pane_argv_anchors_the_split_on_the_focused_pane() {
        let argv = pane_argv("/bin/fno", &["install", "https://x/y"], 7, Some("work"));
        let cut = argv.iter().position(|a| a == "--").unwrap();
        let (head, _) = argv.split_at(cut);
        assert_eq!(
            head,
            ["mux", "pane", "run", "--server", "work", "--split", "right", "--at", "7"]
        );
        let tail: Vec<&str> = argv
            .iter()
            .rev()
            .take(5)
            .rev()
            .map(String::as_str)
            .collect();
        assert_eq!(
            tail,
            ["/bin/fno", "config", "plugin", "install", "https://x/y"]
        );
        let none = run_in_pane(&["open", "p/m"], "p/m", 0, None).unwrap_err();
        assert_eq!(none.0, "No pane to split yet");
    }

    #[test]
    fn the_app_runs_fno_and_never_itself() {
        let dir = tempfile::tempdir().unwrap();
        let (apps, bins) = (dir.path().join("apps"), dir.path().join("bins"));
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::create_dir_all(&bins).unwrap();
        let app = apps.join("fno-app");
        // The pin arrives as `server::fno_bin` gives it: in place of `exe`.
        let door = |exe: &std::path::Path, pin: Option<&str>| {
            let pinned = pin.map_or(exe, std::path::Path::new);
            let on_path = || Some(bins.join("fno")).filter(|p| p.is_file());
            own_fno(exe.into(), || door_in(pinned.into(), on_path))
        };

        let plain = std::path::Path::new("/opt/x/fno");
        assert_eq!(door(plain, Some("/pin/fno")), Some(plain.into()));
        assert_eq!(door(&app, None), None, "no fno is installed");
        std::fs::write(bins.join("fno"), "").unwrap();
        assert_eq!(door(&app, None), Some(bins.join("fno")));
        std::fs::write(apps.join("fno"), "").unwrap();
        assert_eq!(door(&app, None), Some(apps.join("fno")));
        assert_eq!(door(&app, Some("/pin/fno")), Some("/pin/fno".into()));
    }
}
