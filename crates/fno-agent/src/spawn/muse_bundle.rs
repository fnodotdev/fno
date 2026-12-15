//! The muse leg of `fno config plugin install`: the slim native bundle muse
//! installs from, its Stop hook, and the approval of that one hook.

use super::plugin_install::{
    muse_pack_status, muse_plugins_ledger, run_checked, stage_parent, MUSE_PLUGIN_ID,
};
use std::path::{Path, PathBuf};

/// The ways the muse leg fails, before the single boundary into the
/// install door's string errors.
#[derive(Debug, thiserror::Error)]
pub(super) enum MuseInstallError {
    /// The slim bundle cannot be staged, or the stage does not carry the
    /// skills and manifest it bundles from. The path is named so the fix is
    /// mechanical.
    #[error("cannot stage the muse bundle at {path}: {reason}")]
    Stage { path: PathBuf, reason: String },
    /// `muse plugins install` refused, or the ledger does not read back ok.
    #[error("muse install failed: {0}")]
    Muse(String),
}

/// The muse Stop hook's id in the bundle manifest.
const MUSE_STOP_HOOK_ID: &str = "stop";

/// The stage files the bundle copies for the Stop hook, at the same relative
/// paths so the shim's `../scripts/lib` and `lib/` sources resolve inside
/// the bundle. The first entry is the hook command.
pub(super) const MUSE_HOOK_FILES: [&str; 3] = [
    "hooks/muse-session-state-stop.sh",
    "hooks/lib/agents-bin.sh",
    "scripts/lib/with-timeout.sh",
];

/// The bundle source a muse install (or a later `muse plugins update`)
/// refreshes from. Muse copies its installs into a private cache and refuses
/// symlink entries, so a link-in-place install is unavailable; the slim
/// bundle at this stable path is what keeps the cache refreshable.
fn muse_bundle_dir() -> PathBuf {
    stage_parent().join("fno-muse")
}

/// The muse leg. `muse plugins install` validates only its own native
/// manifest at `.muse-plugin/plugin.json` (measured 1.4.14: a Claude-format
/// stage fails closed on its Agent Definition inventory), so the arm stages
/// a slim bundle - native manifest plus real copies of the stage's skill
/// dirs - and installs from it. The full stage is ~763 MB and Muse copies
/// byte-wise; the skills it needs are ~3 MB. A second run is an upsert: the
/// cache entry refreshes from the bundle path.
pub(super) fn install_muse(stage: &Path, _force: bool) -> Result<String, MuseInstallError> {
    // Refuse before staging: a host without the binary owes no bundle.
    let bin = crate::muse::resolve_muse_bin().map_err(MuseInstallError::Muse)?;
    let bundle = muse_bundle_dir();
    stage_muse_bundle(&bundle, stage)?;
    let had = muse_pack_status(&muse_plugins_ledger()).as_deref() == Some("ok");
    let out = run_checked(
        &[
            bin.display().to_string(),
            "plugins".into(),
            "install".into(),
            bundle.display().to_string(),
            "--json".into(),
        ],
        None,
    )
    .map_err(MuseInstallError::Muse)?;
    // Read back: the receipt prints only when the ledger now names fno.
    match muse_pack_status(&muse_plugins_ledger()) {
        Some(status) if status == "ok" => {}
        other => {
            return Err(MuseInstallError::Muse(format!(
                "post-install the ledger reads {other:?}, want ok; muse said: {}",
                out.lines().next().unwrap_or("")
            )))
        }
    }
    // Muse parks a third-party hook until it is approved ("hooks require
    // review before activation"). Running this install is the review of
    // fno's own hook, and only that one capability is approved.
    run_checked(
        &[
            bin.display().to_string(),
            "plugins".into(),
            "approve".into(),
            format!("plugin:{MUSE_PLUGIN_ID}:hook:{MUSE_STOP_HOOK_ID}"),
            "--json".into(),
        ],
        None,
    )
    .map_err(MuseInstallError::Muse)?;
    Ok(if had {
        format!(
            "muse plugin {MUSE_PLUGIN_ID} already in place; refreshed from {}",
            bundle.display()
        )
    } else {
        format!(
            "muse plugin {MUSE_PLUGIN_ID} installed from {}",
            bundle.display()
        )
    })
}

/// Stage the slim muse bundle: `.muse-plugin/plugin.json` listing every
/// stage skill, plus real copies of the skill dirs (symlinks are refused by
/// `muse plugins validate`). Written through `<dir>.new-<pid>` and renamed,
/// the stage build's swap, so a concurrent reader never sees a half-made
/// bundle.
fn stage_muse_bundle(bundle: &Path, stage: &Path) -> Result<(), MuseInstallError> {
    let refuse = |reason: String| MuseInstallError::Stage {
        path: bundle.to_path_buf(),
        reason,
    };
    if bundle.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
        return Err(refuse(
            "the path is a real file, not a directory; move it aside, then rerun \
             fno config plugin install muse"
                .to_string(),
        ));
    }
    for rel in MUSE_HOOK_FILES {
        if !stage.join(rel).is_file() {
            return Err(MuseInstallError::Stage {
                path: stage.join(rel),
                reason: "the stage lacks a file the muse Stop hook needs; rebuild the stage, then rerun fno config plugin install muse".to_string(),
            });
        }
    }
    let names = stage_skill_names(stage)?;
    if names.is_empty() {
        return Err(MuseInstallError::Stage {
            path: stage.to_path_buf(),
            reason: format!(
                "{} carries no skill dir with a SKILL.md",
                stage.join("skills").display()
            ),
        });
    }
    let manifest = muse_manifest_bytes(stage, &names)?;

    let pid = std::process::id();
    let new_dir = bundle.with_extension(format!("new-{pid}"));
    let old_dir = bundle.with_extension(format!("old-{pid}"));
    let _ = std::fs::remove_dir_all(&new_dir);
    let _ = std::fs::remove_dir_all(&old_dir);
    let stage_all = || -> Result<(), std::io::Error> {
        std::fs::create_dir_all(new_dir.join(".muse-plugin"))?;
        std::fs::write(new_dir.join(".muse-plugin").join("plugin.json"), &manifest)?;
        for name in &names {
            copy_dir_all(
                &stage.join("skills").join(name),
                &new_dir.join("skills").join(name),
            )?;
        }
        for rel in MUSE_HOOK_FILES {
            let dest = new_dir.join(rel);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(stage.join(rel), dest)?;
        }
        Ok(())
    };
    if let Err(e) = stage_all() {
        let _ = std::fs::remove_dir_all(&new_dir);
        return Err(refuse(format!("cannot write the bundle: {e}")));
    }
    // rename onto a non-empty dir fails, so set the live bundle aside first.
    if bundle.is_dir() {
        if let Err(e) = std::fs::rename(bundle, &old_dir) {
            let _ = std::fs::remove_dir_all(&new_dir);
            return Err(refuse(format!("cannot set aside the live bundle: {e}")));
        }
    }
    if let Err(e) = std::fs::rename(&new_dir, bundle) {
        let _ = std::fs::remove_dir_all(&new_dir);
        let _ = std::fs::rename(&old_dir, bundle);
        return Err(refuse(format!("cannot activate the new bundle: {e}")));
    }
    let _ = std::fs::remove_dir_all(&old_dir);
    Ok(())
}

/// The stage's skill dir names that carry a SKILL.md, sorted.
fn stage_skill_names(stage: &Path) -> Result<Vec<String>, MuseInstallError> {
    let skills = stage.join("skills");
    let entries = std::fs::read_dir(&skills).map_err(|e| MuseInstallError::Stage {
        path: skills.clone(),
        reason: e.to_string(),
    })?;
    let mut names = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if entry.path().join("SKILL.md").is_file() {
            names.push(name.into_owned());
        }
    }
    names.sort();
    Ok(names)
}

/// The native manifest bytes: the stage's own name and version
/// (`.claude-plugin/plugin.json`), one skills entry per name. Capability
/// paths name the SKILL.md file, not the dir - Muse requires a file there.
fn muse_manifest_bytes(stage: &Path, names: &[String]) -> Result<String, MuseInstallError> {
    let manifest_path = stage.join(".claude-plugin").join("plugin.json");
    let text = std::fs::read_to_string(&manifest_path).map_err(|e| MuseInstallError::Stage {
        path: manifest_path.clone(),
        reason: e.to_string(),
    })?;
    #[derive(serde::Deserialize)]
    struct StageManifest {
        name: String,
        version: String,
        #[serde(default)]
        description: String,
    }
    let parsed: StageManifest =
        serde_json::from_str(&text).map_err(|e| MuseInstallError::Stage {
            path: manifest_path.clone(),
            reason: format!("does not parse as a plugin manifest ({e}); fix or remove and retry"),
        })?;
    let skills: Vec<serde_json::Value> = names
        .iter()
        .map(|name| {
            serde_json::json!({
                "id": name,
                "path": format!("skills/{name}/SKILL.md"),
            })
        })
        .collect();
    let description = if parsed.description.is_empty() {
        parsed.name.clone()
    } else {
        parsed.description
    };
    let manifest = serde_json::json!({
        "schemaVersion": 1,
        "name": parsed.name,
        "displayName": parsed.name,
        "version": parsed.version,
        "description": description,
        "compat": {"source": "native", "manifestDir": ".muse-plugin"},
        "capabilities": {
            "skills": skills,
            "commands": [],
            "hooks": [{
                "id": MUSE_STOP_HOOK_ID,
                "event": "Stop",
                "command": [MUSE_HOOK_FILES[0]],
            }],
            "mcpServers": [],
            "reminders": [],
        },
    });
    Ok(manifest.to_string())
}

/// `std::fs::copy_dir_all` is unstable; a skill dir is small, so a plain
/// recursive copy is the whole story.
fn copy_dir_all(src: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "muse_bundle_tests.rs"]
mod tests;
