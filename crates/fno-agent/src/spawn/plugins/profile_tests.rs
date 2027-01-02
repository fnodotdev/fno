//! The per-project profile: `[mods.switches]` in a project's
//! `.fno/config.toml`, the one decision rule, and the AC13/AC14 edges.
//! These tests need no packs: the rule reads a machine switch and an
//! optional project entry, so each arm is a function call, and the reader
//! is exercised against tempdir files.

use super::profile::{self, DecidedBy};

/// A project directory whose `.fno/config.toml` holds `body`.
fn project_with(body: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join(".fno")).unwrap();
    std::fs::write(tmp.path().join(".fno/config.toml"), body).unwrap();
    tmp
}

#[test]
fn mod_profile_decision_table() {
    // (machine, project entry, runs code) -> (enabled, decided by). Every
    // reachable arm of the rule: no entry, project off, project on for a
    // no-code component, and both code-mod arms (AC13 withhold and admit).
    let rows: [(bool, Option<bool>, bool, bool, DecidedBy); 7] = [
        (true, None, false, true, DecidedBy::Machine),
        (false, None, true, false, DecidedBy::Machine),
        (true, Some(false), true, false, DecidedBy::Project),
        (false, Some(true), false, true, DecidedBy::Project),
        (true, Some(true), true, true, DecidedBy::ThisMac),
        (false, Some(true), true, false, DecidedBy::ProjectRequest),
        (false, Some(true), false, true, DecidedBy::Project),
    ];
    for (machine, entry, runs_code, enabled, decided_by) in rows {
        let at = format!("machine={machine} entry={entry:?} runs_code={runs_code}");
        let decision = profile::decide(machine, entry, runs_code);
        assert_eq!(decision.enabled, enabled, "{at}");
        assert_eq!(decision.decided_by, decided_by, "{at}");
    }
}

#[test]
fn mod_profile_reader_applies_the_project_file() {
    let tmp = project_with("[mods.switches]\n\"demo/table\" = false\n\"demo/desk\" = true\n");
    let profile = profile::read_with(Some(tmp.path()), None);
    assert_eq!(profile.switch("demo/table"), Some(false));
    assert_eq!(profile.switch("demo/desk"), Some(true));
    assert!(profile.notes.is_empty(), "{:?}", profile.notes);
    // The project's off beats a machine-on feed mod; its on lifts a
    // machine-off layout (no code).
    let off = profile::decide(true, profile.switch("demo/table"), false);
    assert!(!off.enabled);
    assert_eq!(off.decided_by, DecidedBy::Project);
    let on = profile::decide(false, profile.switch("demo/desk"), false);
    assert!(on.enabled);
    assert_eq!(on.decided_by, DecidedBy::Project);
    // The consulted file is named, so a host can show where a row came from.
    let want = tmp.path().join(".fno/config.toml");
    assert_eq!(
        profile.project_file.as_deref(),
        Some(want.to_string_lossy().as_ref())
    );

    // A subfolder reads the checkout root's file, the one the writer wrote.
    std::fs::create_dir_all(tmp.path().join(".git")).unwrap();
    std::fs::create_dir_all(tmp.path().join("a/b")).unwrap();
    let below = profile::read_with(Some(&tmp.path().join("a/b")), None);
    assert_eq!(below.switch("demo/table"), Some(false));
    assert_eq!(below.project_file, profile.project_file);

    // No project asked: nothing is named and nothing switches.
    let none = profile::read(None);
    assert_eq!(none.switch("demo/table"), None);
    assert_eq!(none.project_file, None);
}

#[test]
fn mod_profile_global_table_ignored_and_named() {
    let global = tempfile::tempdir().unwrap();
    let global_path = global.path().join("config.toml");
    std::fs::write(&global_path, "[mods.switches]\n\"demo/tool\" = true\n").unwrap();
    let project = project_with("[mods.switches]\n\"demo/table\" = false\n");
    let profile = profile::read_with(Some(project.path()), Some(&global_path));
    // Only the project file switches; the global table is named, never read.
    assert_eq!(profile.switch("demo/table"), Some(false));
    assert_eq!(profile.switch("demo/tool"), None);
    assert_eq!(profile.notes.len(), 1, "{:?}", profile.notes);
    assert!(
        profile.notes.concat().contains("mods.switches")
            && profile.notes.concat().contains("ignored"),
        "{:?}",
        profile.notes
    );
}

#[test]
fn mod_profile_machine_file_is_never_a_project_file() {
    let home = project_with("[mods.switches]\n\"demo/table\" = false\n");
    let global = home.path().join(".fno/config.toml");
    let profile = profile::read_with(Some(home.path()), Some(&global));
    assert_eq!(profile.switch("demo/table"), None);
    assert_eq!(profile.project_file, None);
    assert_eq!(profile.notes.len(), 1, "{:?}", profile.notes);
}

#[test]
fn mod_profile_unparsable_project_file_falls_back_to_machine() {
    // A file that does not parse switches nothing and is named (AC14).
    let tmp = project_with("[mods.switches\n");
    let profile = profile::read_with(Some(tmp.path()), None);
    assert_eq!(profile.switches.len(), 0);
    assert_eq!(profile.notes.len(), 1, "{:?}", profile.notes);
    assert!(
        profile.notes.concat().contains("config.toml"),
        "{:?}",
        profile.notes
    );
    assert_eq!(profile.switch("demo/table"), None);

    // One entry that is not a boolean is ignored and named; its valid
    // siblings still apply.
    let tmp = project_with("[mods.switches]\n\"demo/table\" = false\n\"demo/tool\" = \"yes\"\n");
    let profile = profile::read_with(Some(tmp.path()), None);
    assert_eq!(profile.switch("demo/table"), Some(false));
    assert_eq!(profile.switch("demo/tool"), None);
    assert_eq!(profile.notes.len(), 1, "{:?}", profile.notes);
    assert!(
        profile.notes.concat().contains("demo/tool"),
        "{:?}",
        profile.notes
    );

    // A table that is not a table is the same story at the file level.
    let tmp = project_with("[mods]\nswitches = \"off\"\n");
    let profile = profile::read_with(Some(tmp.path()), None);
    assert_eq!(profile.switches.len(), 0);
    assert_eq!(profile.notes.len(), 1, "{:?}", profile.notes);

    // A missing file is an empty profile with no note: the everyday case.
    let empty = tempfile::tempdir().unwrap();
    let profile = profile::read_with(Some(empty.path()), None);
    assert_eq!(profile.switches.len(), 0);
    assert!(profile.notes.is_empty(), "{:?}", profile.notes);
}
