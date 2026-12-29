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
    /// What the machine switch alone says; `None` from an older fno
    /// without per-project profiles.
    #[serde(default)]
    pub enabled_machine: Option<bool>,
    /// `machine`, `project`, `this_mac` or `project_request`; `None` as
    /// above.
    #[serde(default)]
    pub decided_by: Option<String>,
    /// The project file consulted for this row; `None` when no project
    /// was asked.
    #[serde(default)]
    pub project_file: Option<String>,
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
    /// What the profile named as ignored, unparsable or overridden (AC14);
    /// hosts show these beside the rows.
    #[serde(default)]
    notes: Vec<String>,
}

/// What one `ls --json` parse yields: the rows and the profile's notes.
/// One parser carries both, so a host never re-reads to name a note.
#[derive(Debug, Clone, Default)]
pub struct Installed {
    /// `(pack id, component)` pairs, mods before layouts per pack.
    pub rows: Vec<(String, Component)>,
    pub notes: Vec<String>,
}

/// One layout row of `ls --json`, typed for a graft: whether it is on, and
/// the tree and slots a pack declared for it.
#[derive(Debug, Clone, Deserialize)]
pub struct LayoutRow {
    pub id: String,
    pub enabled: bool,
    /// What the machine switch alone says; `None` from an older fno
    /// without per-project profiles.
    #[serde(default)]
    pub enabled_machine: Option<bool>,
    /// `machine`, `project`, `this_mac` or `project_request`; `None` from
    /// an older fno without per-project profiles.
    #[serde(default)]
    pub decided_by: Option<String>,
    /// The project file consulted for this row; `None` when no project
    /// was asked.
    #[serde(default)]
    pub project_file: Option<String>,
    pub tree: fno_proto::pack::Tree,
    #[serde(default)]
    pub slots: Vec<fno_proto::pack::Slot>,
}

#[derive(Debug, Deserialize)]
struct LayoutPackRow {
    pack_id: String,
    #[serde(default)]
    layouts: Vec<LayoutRow>,
}

#[derive(Debug, Deserialize)]
struct LayoutListing {
    packs: Vec<LayoutPackRow>,
}

/// Read `ls --json` fresh and find `pack/id`'s layout row.
pub fn find_layout(target: &str) -> Result<LayoutRow, ReadFailed> {
    layout_in_listing(&fno_read_json(&LS)?, target)
}

/// Find `pack/id`'s layout row in an already-read `ls --json` body. Pure:
/// no subprocess, so a test fixes the bytes and checks the row.
fn layout_in_listing(bytes: &[u8], target: &str) -> Result<LayoutRow, ReadFailed> {
    let (pack, id) = target
        .split_once('/')
        .ok_or_else(|| ReadFailed(format!("--layout wants <pack>/<id>, got {target:?}")))?;
    let listing: LayoutListing = serde_json::from_slice(bytes)
        .map_err(|e| ReadFailed(format!("fno {} printed no listing: {e}", LS.join(" "))))?;
    listing
        .packs
        .into_iter()
        .find(|p| p.pack_id == pack)
        .and_then(|p| p.layouts.into_iter().find(|l| l.id == id))
        .ok_or_else(|| ReadFailed(format!("no layout {target}")))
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
    door_for(crate::server::fno_bin())
}

/// The desktop app is its own executable, which does not speak `config
/// plugins`: take the `fno` beside it, else the one on PATH.
fn door_for(exe: std::path::PathBuf) -> std::path::PathBuf {
    if exe.file_stem().is_some_and(|s| s == "fno-app") {
        let sibling = exe.with_file_name("fno");
        return if sibling.exists() {
            sibling
        } else {
            "fno".into()
        };
    }
    exe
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

/// The same read with the child's cwd set to `project`, so the CLI asks
/// that project's profile: the command defaults the project to its working
/// folder when `--project` is absent.
pub fn fno_read_json_in(args: &[&str], project: &std::path::Path) -> Result<Vec<u8>, ReadFailed> {
    fno_json_inner_in(fno_door(), args, Some(project), Some(15))
}

/// Run any `fno` command with the child's cwd set to `project`: the
/// project-scoped writes (`config set --local` / `unset --local`) land in
/// that project's `.fno/config.toml`. Bounded, since the write door waits
/// on a lease.
pub fn fno_json_in(args: &[&str], project: &std::path::Path) -> Result<Vec<u8>, ReadFailed> {
    fno_json_inner_in(fno_door(), args, Some(project), Some(30))
}

fn fno_json_inner(
    door: std::path::PathBuf,
    args: &[&str],
    timeout_secs: Option<u64>,
) -> Result<Vec<u8>, ReadFailed> {
    command_output(&door, args, None, timeout_secs)
}

fn fno_json_inner_in(
    door: std::path::PathBuf,
    args: &[&str],
    project: Option<&std::path::Path>,
    timeout_secs: Option<u64>,
) -> Result<Vec<u8>, ReadFailed> {
    command_output(&door, args, project, timeout_secs)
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
/// per pack, with the profile's notes beside them.
pub fn parse_installed(read: Result<Vec<u8>, ReadFailed>) -> Result<Installed, ReadFailed> {
    let bytes = read?;
    let listing: Listing = serde_json::from_slice(&bytes)
        .map_err(|e| ReadFailed(format!("fno {} printed no listing: {e}", LS.join(" "))))?;
    Ok(Installed {
        notes: listing.notes,
        rows: listing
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
            .collect(),
    })
}

/// A pack offered under Available because this Mac has not installed it:
/// its own mods and layouts, read straight from the shipped plugin tree
/// (AC11-HP). `dir` is what `config plugin activate` takes.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Shipped {
    pub pack_id: String,
    pub dir: String,
    #[serde(default)]
    pub mods: Vec<Component>,
    #[serde(default)]
    pub layouts: Vec<Component>,
}

#[derive(Debug, Deserialize)]
struct ShippedListing {
    #[serde(default)]
    shipped: Vec<Shipped>,
}

/// Parse the `shipped` array a fresh `ls --json` carries alongside `packs`.
pub fn parse_shipped(read: Result<Vec<u8>, ReadFailed>) -> Result<Vec<Shipped>, ReadFailed> {
    let bytes = read?;
    let listing: ShippedListing = serde_json::from_slice(&bytes)
        .map_err(|e| ReadFailed(format!("fno {} printed no listing: {e}", LS.join(" "))))?;
    Ok(listing.shipped)
}

/// Turn a shipped pack on through `config plugin activate <dir>`.
pub fn activate(dir: &str) -> Result<(), ReadFailed> {
    fno_json(&["config", "plugin", "activate", dir]).map(|_| ())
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

/// Graft `target`'s (`pack/id`) layout at `anchor`, through `fno mux layout
/// graft --layout`, the command task 2.1 built. Not the pane-run door: a
/// graft moves the mux's own panes, so it runs straight and its result is a
/// notice, never a terminal. The returned strings name every slot that fell
/// back to a shell and why, empty on a graft with no fallback. `project` is
/// the folder the child runs in: the command's switch check reads its
/// working folder's profile, so the focused project's answer governs, not
/// the app's own folder.
pub fn graft_layout(
    target: &str,
    anchor: u64,
    server: Option<&str>,
    focus: bool,
    project: Option<&std::path::Path>,
) -> Result<Vec<String>, ReadFailed> {
    let anchor = anchor.to_string();
    let mut args: Vec<&str> = vec![
        "mux", "layout", "graft", "--at", &anchor, "--layout", target, "--json",
    ];
    if let Some(server) = server {
        args.push("--server");
        args.push(server);
    }
    if focus {
        args.push("--focus");
    }
    let read = match project {
        Some(dir) => fno_json_in(&args, dir),
        None => fno_json(&args),
    };
    graft_fallbacks(&read?)
}

#[derive(Debug, Deserialize)]
struct GraftedSlot {
    slot: String,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Grafted {
    #[serde(default)]
    results: Vec<GraftedSlot>,
}

/// Pull the shell-fallback reasons out of a `layout graft --json` receipt.
/// Pure: no subprocess, so a test fixes the bytes and checks the list.
fn graft_fallbacks(bytes: &[u8]) -> Result<Vec<String>, ReadFailed> {
    let grafted: Grafted = serde_json::from_slice(bytes).map_err(|e| {
        ReadFailed(format!(
            "fno mux layout graft --json printed no receipt: {e}"
        ))
    })?;
    Ok(grafted
        .results
        .into_iter()
        .filter_map(|s| s.reason.map(|r| format!("{}: {r}", s.slot)))
        .collect())
}

/// Make a fresh tab (`fno mux tab create --json`) and return its one pane's
/// id and the tab's own id, so a refused graft can close the tab again.
pub fn open_tab(server: Option<&str>) -> Result<(u64, u64), ReadFailed> {
    let mut args: Vec<&str> = vec!["mux", "tab", "create", "--json"];
    if let Some(server) = server {
        args.push("--server");
        args.push(server);
    }
    let bytes = fno_json(&args)?;
    #[derive(Deserialize)]
    struct Placement {
        tab: u64,
    }
    #[derive(Deserialize)]
    struct Created {
        pane_id: u64,
        placement: Option<Placement>,
    }
    let created: Created = serde_json::from_slice(&bytes)
        .map_err(|e| ReadFailed(format!("fno mux tab create --json printed no pane: {e}")))?;
    let tab = created
        .placement
        .map(|p| p.tab)
        .ok_or_else(|| ReadFailed("fno mux tab create --json printed no tab id".into()))?;
    Ok((created.pane_id, tab))
}

/// Close tab `id` through `fno mux tab close --tab id:<id>`.
pub fn close_tab(id: u64, server: Option<&str>) -> Result<(), ReadFailed> {
    let tab_arg = format!("id:{id}");
    let mut args: Vec<&str> = vec!["mux", "tab", "close", "--tab", &tab_arg];
    if let Some(server) = server {
        args.push("--server");
        args.push(server);
    }
    fno_json(&args).map(|_| ())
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
        let listed = parse_installed(Ok(br#"{"packs":[]}"#.to_vec())).unwrap();
        assert!(listed.rows.is_empty() && listed.notes.is_empty());
    }

    #[test]
    fn pack_layout_tree_and_slots_round_trip_through_ls_json() {
        const LISTING: &[u8] = br#"{"packs": [
            {"pack_id": "fno-panels", "layouts": [
                {"id": "review-desk", "enabled": true,
                 "tree": {"split": {"axis": "Horizontal", "children": [
                     {"weight": 2.0, "tree": {"slot": "caller"}},
                     {"weight": 1.0, "tree": {"slot": "ledger"}}
                 ]}},
                 "slots": [
                     {"name": "caller", "binding": "anchor"},
                     {"name": "ledger", "binding": {"mod": "review-ledger"}}
                 ]}
            ]}
        ]}"#;
        let row = layout_in_listing(LISTING, "fno-panels/review-desk").unwrap();
        assert!(row.enabled);
        assert_eq!(
            row.slots,
            [
                fno_proto::pack::Slot {
                    name: "caller".into(),
                    binding: fno_proto::pack::Binding::Anchor,
                },
                fno_proto::pack::Slot {
                    name: "ledger".into(),
                    binding: fno_proto::pack::Binding::Mod("review-ledger".into()),
                },
            ]
        );
    }

    #[test]
    fn pack_layout_unknown_target_names_the_pack_and_id() {
        let err = layout_in_listing(br#"{"packs":[]}"#, "fno-panels/missing").unwrap_err();
        assert_eq!(err.0, "no layout fno-panels/missing");
    }

    #[test]
    fn pack_layout_shipped_array_parses_beside_the_empty_packs_list() {
        const LISTING: &[u8] = br#"{"packs": [], "shipped": [
            {"pack_id": "fno-panels", "dir": "/stage/plugins/fno-panels",
             "mods": [{"id": "backlog-board", "title": "Backlog board", "enabled": false}],
             "layouts": [{"id": "review-desk", "title": "Review desk", "enabled": false}]}
        ]}"#;
        let shipped = parse_shipped(Ok(LISTING.to_vec())).unwrap();
        let [row] = shipped.as_slice() else {
            panic!("expected exactly one shipped pack, got {shipped:?}");
        };
        assert_eq!(row.pack_id, "fno-panels");
        assert_eq!(row.dir, "/stage/plugins/fno-panels");
        assert_eq!(row.mods.len(), 1);
        let [layout] = row.layouts.as_slice() else {
            panic!("expected exactly one shipped layout, got {:?}", row.layouts);
        };
        assert_eq!(layout.id, "review-desk");
    }

    #[test]
    fn pack_layout_no_shipped_key_parses_as_no_shipped_packs() {
        assert_eq!(parse_shipped(Ok(br#"{"packs":[]}"#.to_vec())).unwrap(), []);
    }

    #[test]
    fn pack_layout_graft_names_the_slot_that_fell_back_to_a_shell() {
        const RECEIPT: &[u8] = br#"{"anchor": 1, "squad": "main", "tab": 2, "results": [
            {"slot": "caller", "pane_id": 1, "outcome": "anchor"},
            {"slot": "ledger", "pane_id": 3, "outcome": "shell", "reason": "mod off"}
        ]}"#;
        assert_eq!(
            graft_fallbacks(RECEIPT).unwrap(),
            ["ledger: mod off".to_string()]
        );
    }

    #[test]
    fn pack_layout_graft_with_no_fallback_names_no_slot() {
        const RECEIPT: &[u8] = br#"{"anchor": 1, "squad": "main", "tab": 2, "results": [
            {"slot": "caller", "pane_id": 1, "outcome": "anchor"},
            {"slot": "ledger", "pane_id": 3, "outcome": "mod"}
        ]}"#;
        assert_eq!(graft_fallbacks(RECEIPT).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn pack_layout_target_without_a_slash_is_a_usage_error_before_any_parse() {
        // The malformed body is never parsed: the slash check runs first.
        let err = layout_in_listing(b"not json", "fno-panels").unwrap_err();
        assert!(err.0.contains("--layout wants <pack>/<id>"), "{err}");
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
        assert_eq!(
            door_for("/opt/x/fno".into()),
            std::path::PathBuf::from("/opt/x/fno")
        );
        assert_eq!(
            door_for("/nonexistent/fno-app".into()),
            std::path::PathBuf::from("fno"),
            "the app's own executable is never the door"
        );
        let none = run_in_pane(&["open", "p/m"], "p/m", 0, None).unwrap_err();
        assert_eq!(none.0, "No pane to split yet");
    }
}
