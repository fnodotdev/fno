//! The `--` picker's runtime flag capture: the installed harness's own
//! `--help`, parsed into flag rows with their one-line descriptions, cached
//! per binary version so the spawns pay once per binary change. A failed or
//! empty capture is `Some(vec![])` and the caller keeps the static toml
//! capture as the offline fallback.

use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::time::Duration;

use fno_agent::launch_flags::{self, SectionKind};

/// Part of the cache file's name: bump it when [`parse_help`] changes what a
/// row holds, so rows an older parser wrote are never read back.
const PARSER_VERSION: u32 = 2;

/// One picker row: the entry spelling (`--flag <value>`) and the `--help`
/// description beside it.
pub(crate) type FlagRow = (String, String);

/// The capture channel: the launcher's kick hands the sender to the pump in
/// `attach_and_run`, whose select arm lands rows through [`land`].
pub(super) fn channel() -> (
    tokio::sync::mpsc::Sender<(String, Option<Vec<FlagRow>>)>,
    tokio::sync::mpsc::Receiver<(String, Option<Vec<FlagRow>>)>,
) {
    tokio::sync::mpsc::channel(4)
}

/// Flags the composer, the door or help itself owns: never suggestions.
const OWNED: &[&str] = &[
    "--harness",
    "--cwd",
    "--substrate",
    "--model",
    "-m",
    "--provider",
    "-P",
    "--route",
    "--effort",
    "--permission-mode",
    "--tab",
    "--portal",
    "--split",
    "--node",
    "--mux-session",
    "--no-wait",
    "--prompt-file",
    "--force",
    "--help",
    "--version",
];

/// The binary is the harness's own name on `$PATH`; an absent binary fails
/// the spawn and the toml capture stays.
pub(crate) async fn capture(harness: &str) -> Option<Vec<FlagRow>> {
    let version = run_capture(harness, &["--version"]).await?;
    let cache = cache_path(harness, &version);
    if let Some(rows) = read_cache(&cache) {
        return Some(rows);
    }
    let text = run_capture(harness, &["--help"]).await?;
    let rows = parse_help(&text);
    // An empty parse is a transient misread, not a fact about the binary:
    // never cache it, so the next open retries the capture.
    if rows.is_empty() {
        return Some(rows);
    }
    let _ = std::fs::create_dir_all(cache.parent()?);
    let _ = std::fs::write(
        &cache,
        serde_json::to_string(&serde_json::json!({ "rows": rows })).ok()?,
    );
    Some(rows)
}

/// The harness whose `--help` rows are missing, when a probe may run: one
/// in flight, and the selected harness differs from the captured one.
pub(super) fn probe_due(view: &super::View) -> Option<String> {
    view.launcher
        .as_ref()
        .filter(|l| !l.flags_inflight && l.runtime_flags_harness != l.draft.harness())
        .map(|l| l.draft.harness())
}

/// Kick the capture off the UI loop for the harness [`probe_due`] named.
pub(super) fn kick(
    view: &mut super::View,
    tx: tokio::sync::mpsc::Sender<(String, Option<Vec<FlagRow>>)>,
) {
    let Some(harness) = probe_due(view) else {
        return;
    };
    if let Some(l) = view.launcher.as_mut() {
        l.flags_inflight = true;
    }
    tokio::spawn(async move {
        let rows = capture(&harness).await;
        let _ = tx.send((harness, rows)).await;
    });
}

/// Land a finished capture: rows only ever join the launcher whose
/// harness still matches; a failed read lands as an empty row set (the
/// toml capture shows) so a missing binary never loops the probe. A capture
/// racing a closed launcher lands nowhere - the flag died with the
/// instance, and the next open probes fresh.
pub(super) fn land(view: &mut super::View, harness: &str, rows: Option<Vec<FlagRow>>) {
    if let Some(l) = view.launcher.as_mut() {
        l.flags_inflight = false;
        if l.draft.harness() == harness {
            l.runtime_flags = rows.unwrap_or_default();
            l.runtime_flags_harness = harness.to_string();
        }
    }
}

async fn run_capture(bin: &str, args: &[&str]) -> Option<String> {
    let mut cmd = crate::process_admission::tokio_command(bin);
    cmd.args(args);
    let fut = crate::process_admission::tokio_output(&mut cmd);
    let out = tokio::time::timeout(Duration::from_secs(5), fut)
        .await
        .ok()?
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    (!text.is_empty()).then_some(text)
}

/// The cache file: one per harness per binary version, the `--version`
/// output standing in for the version.
fn cache_path(harness: &str, version: &str) -> PathBuf {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    PARSER_VERSION.hash(&mut hasher);
    harness.hash(&mut hasher);
    version.hash(&mut hasher);
    base_dir().join(format!("{harness}-{:016x}.json", hasher.finish()))
}

fn base_dir() -> PathBuf {
    let default = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".fno");
    if let Some(agents) = std::env::var_os("FNO_AGENT_HOME").map(PathBuf::from) {
        // The daemon pins the default agents home; only another one isolates.
        if agents != default.join("agents") {
            return agents.join("cache").join("harness-flags");
        }
    }
    crate::state_layout::home_of(&default, "cache/harness-flags")
}

fn read_cache(path: &PathBuf) -> Option<Vec<FlagRow>> {
    let raw = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let rows = value.get("rows")?.as_array()?;
    Some(
        rows.iter()
            .filter_map(|r| {
                let pair = r.as_array()?;
                Some((
                    pair.first()?.as_str()?.to_string(),
                    pair.get(1)?.as_str()?.to_string(),
                ))
            })
            .collect(),
    )
}

/// A description longer than this is clipped, so one wrapped paragraph does
/// not widen the picker.
const DESC_MAX_CHARS: usize = 80;

/// One flag row per long option the help's flag sections declare. The shared
/// launch-page parser reads the sections, so wrapped description lines that
/// start with a dash stay descriptions.
pub(super) fn parse_help(text: &str) -> Vec<FlagRow> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    launch_flags::parse_help(text)
        .into_iter()
        .filter(|s| s.kind == SectionKind::Flags)
        .flat_map(|s| s.entries)
        .filter_map(|(spec, desc)| {
            let (name, entry) = flag_entry(&spec)?;
            let owned = OWNED.contains(&name.as_str());
            (!owned && seen.insert(name)).then(|| (entry, clip(&desc)))
        })
        .take(64)
        .collect()
}

/// `-c, --continue`, `--print, -p` or `--worktree, -w [=name]` as the long
/// name and the row's `--flag <value>` spelling. A short-only flag has no row.
fn flag_entry(spec: &str) -> Option<(String, String)> {
    let mut name = None;
    let mut value = "";
    for part in spec.split(',').map(str::trim) {
        let end = part.find([' ', '[', '=']).unwrap_or(part.len());
        let (flag, rest) = part.split_at(end);
        if name.is_none() && flag.len() > 2 && flag.starts_with("--") {
            name = Some(flag.to_string());
        }
        if value.is_empty() {
            value = rest.trim_start_matches('=').trim();
        }
    }
    let name = name?;
    let entry = if value.is_empty() {
        name.clone()
    } else if value.starts_with(['<', '[']) {
        format!("{name} {value}")
    } else {
        // opencode names a value by a bare word: `--session, -s string`.
        format!("{name} <{value}>")
    };
    Some((name, entry))
}

fn clip(desc: &str) -> String {
    match desc.char_indices().nth(DESC_MAX_CHARS) {
        Some((end, _)) => format!("{}\u{2026}", desc.split_at(end).0.trim_end()),
        None => desc.to_string(),
    }
}
