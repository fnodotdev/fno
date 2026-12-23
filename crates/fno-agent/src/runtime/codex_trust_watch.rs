//! One mail to the head lead when Codex starts to refuse the fno hooks.
//!
//! Codex fingerprints the whole installed bundle at each hook run, so one new
//! file in it leaves every Codex worker with no fno guard and no stop hook.
//! Each pass compares a print of the bundle and its trust rows with the last
//! one, which costs a few milliseconds. Only a changed print asks Codex, and
//! only a running one. Nothing is repaired here: a refresh would trust a
//! changed bundle that nobody read.

use super::codex_converge::{cache_dir, owned_dir, walk_files, write_atomic};
use super::codex_converge::{MARKETPLACE, PLUGIN_DIR, PLUGIN_ID};
use crate::codex_hook_trust::HookTrustReport;
use crate::first_check::PassResult;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub(crate) const INTERVAL: Duration = Duration::from_secs(300);
const SENDER: &str = "fno/codex-trust";
const SENDER_LINE: &str = "Automatic notice from the fno daemon codex-trust job, not a person.";

/// What the last answered pass saw, in `$CODEX_HOME/footnote/hook-trust.json`.
#[derive(Default, Serialize, Deserialize)]
struct Seen {
    print: String,
    /// The notice of a refusal that is still open.
    refusal: Option<String>,
    told: bool,
}

/// The `config.toml` rows Codex trusts each hook by.
#[derive(Default, Deserialize)]
struct Config {
    #[serde(default)]
    hooks: Hooks,
}

#[derive(Default, Deserialize)]
struct Hooks {
    #[serde(default)]
    state: BTreeMap<String, toml::Value>,
}

struct Print {
    digest: String,
    newest: PathBuf,
}

pub(crate) fn run_pass(
    _home: &crate::paths::AgentsHome,
    _now: i64,
    _runner: crate::burn_watch::Runner<'_>,
) -> PassResult {
    pass(
        &super::codex_converge::codex_home(),
        crate::codex_hook_trust::check_running,
        |text| crate::release_watch::mail_head_lead(SENDER, text),
    )
}

fn pass(
    codex_home: &Path,
    ask: impl FnOnce(&Path) -> HookTrustReport,
    tell: impl FnOnce(&str) -> bool,
) -> PassResult {
    let Some(print) = print(codex_home) else {
        return Ok(());
    };
    let path = owned_dir(codex_home).join("hook-trust.json");
    let mut seen: Seen = std::fs::read(&path)
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default();
    if seen.print != print.digest {
        let report = ask(codex_home);
        let refusal = match report.status {
            "ok" => None,
            "untrusted" => Some(notice(&report, &print.newest)),
            // No answer is no verdict: keep the old print, so the next pass asks again.
            _ => return Ok(()),
        };
        seen = Seen {
            print: print.digest,
            told: seen.told && refusal.is_some(),
            refusal,
        };
        // An install refreshes the trust seconds after it swaps the bundle, so
        // a refusal is mailed by the next pass, if nothing changed by then.
        return save(&path, &seen);
    }
    if let Some(text) = seen.refusal.as_deref().filter(|_| !seen.told) {
        if tell(text) {
            seen.told = true;
            save(&path, &seen)?;
        }
    }
    Ok(())
}

fn save(path: &Path, seen: &Seen) -> PassResult {
    let raw = serde_json::to_vec(seen).map_err(|e| e.to_string())?;
    write_atomic(path, &raw).map_err(|e| format!("{}: {e}", path.display()))
}

fn notice(report: &HookTrustReport, newest: &Path) -> String {
    format!(
        "{SENDER_LINE} Codex refuses {} of {} fno hooks, so Codex workers run with no fno guard or stop hook. The newest file in the bundle is `{}`. Read what changed, then run `fno doctor --codex-hooks --fix`.",
        report.not_trusted,
        report.checked,
        newest.display()
    )
}

/// Names, sizes and times of the bundle's files, plus the fno trust rows.
/// None when no bundle is installed or the config does not read.
fn print(codex_home: &Path) -> Option<Print> {
    let root = cache_dir(codex_home, MARKETPLACE).join(PLUGIN_DIR);
    let mut files = Vec::new();
    walk_files(&root, &mut files);
    files.sort();
    let mut digest = Sha256::new();
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for file in files {
        let Ok(meta) = std::fs::metadata(&file) else {
            continue;
        };
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        digest.update(format!(
            "{}\0{}\0{modified:?}\n",
            file.display(),
            meta.len()
        ));
        if newest.as_ref().is_none_or(|(at, _)| modified >= *at) {
            newest = Some((modified, file));
        }
    }
    let config = match std::fs::read_to_string(codex_home.join("config.toml")) {
        Ok(text) => toml::from_str::<Config>(&text).ok()?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
        Err(_) => return None,
    };
    for (key, row) in &config.hooks.state {
        if key.starts_with(PLUGIN_ID) {
            digest.update(format!("{key}\0{row}\n"));
        }
    }
    Some(Print {
        digest: format!("{:x}", digest.finalize()),
        newest: newest?.1,
    })
}

#[cfg(test)]
#[path = "codex_trust_watch_tests.rs"]
mod tests;
