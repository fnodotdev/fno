//! Mods and layouts on the plugin host: the manifest, the switches, the URL
//! install's consent boundary, the gallery read and the feed renderer.

use super::install::{self, InstallError};
use super::manifest::PackManifest;
use super::registry::{Registry, Store};
use super::verify::{load_manifest, verify_pack};
use std::path::Path;

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
    out.extend_from_slice(b"IHDR");
    out.extend_from_slice(&w.to_be_bytes());
    out.extend_from_slice(&h.to_be_bytes());
    out.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
    out
}

/// A mods-only pack: one feed mod, one command mod, one layout.
fn write_pack(dir: &Path, extra: &str, preview: &str) {
    std::fs::create_dir_all(dir.join("m")).unwrap();
    std::fs::write(dir.join("m/p.png"), png(320, 180)).unwrap();
    std::fs::write(dir.join("m/R.md"), "# recipe\n").unwrap();
    std::fs::write(
        dir.join("plugin.yaml"),
        format!(
            r#"id: demo
version: 0.1.0
footnote_compat: {{minimum: "0.0.16"}}
{extra}
mods:
  - id: table
    title: Table
    summary: a feed
    preview: {preview}
    recipe: m/R.md
    feed: {{argv: [fno, backlog, board, --json], columns: [{{key: /id, title: id}}]}}
  - id: tool
    title: Tool
    summary: runs code
    preview: m/p.png
    recipe: m/R.md
    run: [./tool.sh]
layouts:
  - id: desk
    title: Desk
    summary: two panes
    preview: m/p.png
    recipe: m/R.md
    tree: {{split: {{axis: Horizontal, children: [{{weight: 1, tree: {{slot: a}}}}, {{weight: 1, tree: {{slot: b}}}}]}}}}
    slots: [{{name: a, binding: anchor}}, {{name: b, binding: {{mod: table}}}}]
"#
        ),
    )
    .unwrap();
}

#[test]
fn the_first_party_pack_verifies_with_every_preview_passing() {
    let pack = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/fno-panels");
    let report = verify_pack(&pack, &Default::default());
    let failing: Vec<_> = report.conditions.iter().filter(|c| !c.ok()).collect();
    assert!(report.ok(), "{failing:?}");
    let previews = report
        .conditions
        .iter()
        .filter(|c| c.name.starts_with("preview:mod:"))
        .count();
    assert!(previews >= 3, "every shipped mod's preview is checked");
}

#[test]
fn card_lines_wrap_at_spaces_and_never_split_a_word() {
    let line = "this pack runs code on your machine. Its command mods stay off until you switch each one on.";
    let rows = install::wrap_words(line, 40);
    assert!(rows.len() > 1);
    assert!(rows.iter().all(|r| r.chars().count() <= 40), "{rows:?}");
    assert_eq!(rows.join(" "), line);
    assert_eq!(install::wrap_words(line, 0), [line]);
    let long = install::wrap_words("url      https://example.com/averyveryverylongpath", 20);
    assert_eq!(
        long.last().map(String::as_str),
        Some("https://example.com/averyveryverylongpath")
    );
}

#[test]
fn a_mods_pack_verifies_and_an_escaping_preview_fails() {
    let tmp = tempfile::tempdir().unwrap();
    write_pack(tmp.path(), "", "m/p.png");
    let report = verify_pack(tmp.path(), &Default::default());
    let failing: Vec<_> = report.conditions.iter().filter(|c| !c.ok()).collect();
    assert!(report.ok(), "{failing:?}");
    let ids: Vec<_> = report.mods.iter().map(|m| m["id"].clone()).collect();
    assert_eq!(ids, ["table", "tool"]);
    assert_eq!(report.mods.get(1).expect("two mods")["runs_code"], true);

    let bad = tempfile::tempdir().unwrap();
    write_pack(bad.path(), "", "../outside.png");
    let report = verify_pack(bad.path(), &Default::default());
    let preview = report
        .conditions
        .iter()
        .find(|c| c.name == "preview:mod:table")
        .expect("preview condition");
    assert!(preview.checked && preview.result == "failed");
    assert!(preview
        .detail
        .as_deref()
        .unwrap()
        .contains("../outside.png"));
    assert!(!report.ok());

    // A feed starts on, so only a listed read with no writing flag passes.
    let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(super::ui::feed_is_read(&argv(&[
        "fno", "backlog", "board", "--json"
    ])));
    assert!(!super::ui::feed_is_read(&argv(&[
        "fno", "backlog", "done", "x-1"
    ])));
    assert!(!super::ui::feed_is_read(&argv(&[
        "fno",
        "backlog",
        "board",
        "--output=/x"
    ])));

    // A pack with no UI components hashes exactly as it did before them.
    let manifest = load_manifest(tmp.path()).unwrap();
    let plain = PackManifest {
        mods: Vec::new(),
        layouts: Vec::new(),
        ..manifest
    };
    assert_eq!(
        plain.digest(),
        crate::roles::models::canonical_digest("pack-manifest", &plain.to_json())
    );
}

/// The exact fixture the pre-move digest was captured from: one mod of
/// each render path plus a layout, so every declaration type is serialized.
const PINNED_YAML: &str = r#"id: pin
version: 0.1.0
footnote_compat: {minimum: "0.1.0"}
mods:
  - id: table
    title: Table
    summary: a feed
    preview: m/p.png
    recipe: m/R.md
    place: popup
    feed: {argv: [fno, backlog, board, --json], rows: /items, columns: [{key: /id, title: id}, {key: /title, title: title}]}
  - id: tool
    title: Tool
    summary: runs code
    preview: m/p.png
    recipe: m/R.md
    run: [./tool.sh, --fast]
  - id: board
    title: Board
    summary: built in
    preview: m/p.png
    recipe: m/R.md
    native: backlog-board
layouts:
  - id: desk
    title: Desk
    summary: two panes
    preview: m/p.png
    recipe: m/R.md
    tree: {split: {axis: Horizontal, children: [{weight: 1.0, tree: {slot: a}}, {weight: 2.0, tree: {split: {axis: Vertical, children: [{weight: 1.0, tree: {slot: b}}, {weight: 1.0, tree: {slot: c}}]}}}]}}
    slots: [{name: a, binding: anchor}, {name: b, binding: shell}, {name: c, binding: {mod: table}}]
"#;

#[test]
fn a_mods_pack_digest_is_pinned_across_the_type_move() {
    // Captured before the declaration types moved to fno-proto. The serde
    // shape of those types is pack digest input, so the move must not move
    // any installed pack's digest.
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("plugin.yaml"), PINNED_YAML).unwrap();
    let manifest = load_manifest(tmp.path()).unwrap();
    assert_eq!(
        manifest.digest(),
        "dee90fe4893f426217fb5b03a09aeabf930472e1044afd122a2534e7208ffdc0"
    );
}

/// A pack with one view mod: declared content the desktop app draws.
fn write_view_pack(dir: &Path, view_body: &str) {
    std::fs::create_dir_all(dir.join("m")).unwrap();
    std::fs::write(dir.join("m/p.png"), png(320, 180)).unwrap();
    std::fs::write(dir.join("m/R.md"), "# recipe\n").unwrap();
    std::fs::write(dir.join("m/board-view.json"), view_body).unwrap();
    std::fs::write(
        dir.join("plugin.yaml"),
        r#"id: viewer
version: 0.1.0
footnote_compat: {minimum: "0.0.16"}
mods:
  - id: notes
    title: Notes
    summary: declared content
    preview: m/p.png
    recipe: m/R.md
    view: m/board-view.json
"#,
    )
    .unwrap();
}

#[test]
fn a_view_mod_verifies_and_a_missing_view_file_fails_the_report() {
    let tmp = tempfile::tempdir().unwrap();
    write_view_pack(
        tmp.path(),
        r#"{"title": "T", "blocks": [{"kind": "text", "text": "hi"}]}"#,
    );
    let report = verify_pack(tmp.path(), &Default::default());
    let failing: Vec<_> = report.conditions.iter().filter(|c| !c.ok()).collect();
    assert!(report.ok(), "{failing:?}");
    let view = report
        .conditions
        .iter()
        .find(|c| c.name == "view:mod:notes")
        .expect("view condition");
    assert!(view.checked && view.result == "passed");

    let broken = tempfile::tempdir().unwrap();
    write_view_pack(broken.path(), "");
    std::fs::remove_file(broken.path().join("m/board-view.json")).unwrap();
    let report = verify_pack(broken.path(), &Default::default());
    let view = report
        .conditions
        .iter()
        .find(|c| c.name == "view:mod:notes")
        .expect("view condition");
    assert!(view.checked && view.result == "failed");
    assert!(!report.ok());

    // A live read outside the known reads, or a nested key on a declared
    // table, fails the view's blocks.
    for body in [
        r#"{"blocks": [{"kind": "table", "columns": [{"key": "/id", "title": "id"}], "live": {"argv": ["fno", "backlog", "update"]}}]}"#,
        r#"{"blocks": [{"kind": "table", "columns": [{"key": "/a/b", "title": "x"}], "rows": []}]}"#,
    ] {
        let bad = tempfile::tempdir().unwrap();
        write_view_pack(bad.path(), body);
        let report = verify_pack(bad.path(), &Default::default());
        assert!(
            report
                .conditions
                .iter()
                .any(|c| c.name == "view-blocks:notes" && c.result == "failed"),
            "{body}"
        );
    }

    // A mod with no render path names all four paths.
    let none = tempfile::tempdir().unwrap();
    write_view_pack(none.path(), "{}");
    let yaml = std::fs::read_to_string(none.path().join("plugin.yaml")).unwrap();
    std::fs::write(
        none.path().join("plugin.yaml"),
        yaml.replace("    view: m/board-view.json\n", ""),
    )
    .unwrap();
    let report = verify_pack(none.path(), &Default::default());
    let render = report
        .conditions
        .iter()
        .find(|c| c.name == "render:notes")
        .expect("render condition");
    assert!(render
        .detail
        .as_deref()
        .is_some_and(|d| d.contains("run, feed, native or view")));
}

#[test]
fn an_ls_row_carries_the_view_kind_and_the_resolved_view_path() {
    let tmp = tempfile::tempdir().unwrap();
    let pack_dir = tmp.path().join("pack");
    write_view_pack(&pack_dir, r#"{"title": "T", "blocks": []}"#);
    let root = tmp.path().join("roles");
    let mut registry: Registry = Store::at_root(&root).load().unwrap();
    registry.install(
        &load_manifest(&pack_dir).unwrap(),
        &pack_dir.join("plugin.yaml"),
    );
    let installed = registry.packs.first().expect("one installed pack");
    let rows = super::cli::ui_rows(installed, &super::profile::Profile::default());
    let mods = rows
        .get("mods")
        .and_then(|v| v.as_array())
        .expect("one mods row");
    assert_eq!(mods.len(), 1);
    let row = mods.first().expect("the view mod row");
    assert_eq!(row["kind"], "view");
    let want = super::resolve_path(&pack_dir.join("m/board-view.json"));
    assert_eq!(row["view"], want.to_string_lossy().into_owned());

    // `open` prints every block kind, so the mux's pane shows the view.
    let view: fno_proto::pack::View = serde_json::from_str(
        r#"{"title": "Board", "blocks": [
            {"kind": "heading", "text": "Today"},
            {"kind": "text", "text": "Two open."},
            {"kind": "list", "items": ["one"]},
            {"kind": "table", "columns": [{"key": "/id", "title": "id"}], "rows": [{"id": "x-1"}]},
            {"kind": "key_value", "entries": [{"key": "owner", "value": "lead"}]}
        ]}"#,
    )
    .unwrap();
    let lines = super::open::view_lines(&view).join("\n");
    for want in [
        "Board",
        "== Today",
        "Two open.",
        "• one",
        "x-1",
        "owner: lead",
    ] {
        assert!(lines.contains(want), "{want} missing from:\n{lines}");
    }
}

#[test]
fn switches_default_by_kind_persist_and_an_unknown_pack_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let pack = tmp.path().join("pack");
    write_pack(&pack, "", "m/p.png");
    let root = tmp.path().join("roles");
    // A registry written before switches existed still loads.
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join(".pack-registry.json"),
        r#"{"packs": [], "receipts": []}"#,
    )
    .unwrap();
    let store = Store::at_root(&root);
    let mut registry: Registry = store.load().unwrap();
    registry.install(&load_manifest(&pack).unwrap(), &pack.join("plugin.yaml"));
    store.save(&registry).unwrap();
    let loaded = store.load().unwrap();
    let installed = loaded.packs.first().expect("one pack");
    assert!(super::profile::decide(installed.machine_switch("table", false), None, false).enabled);
    assert!(
        !super::profile::decide(installed.machine_switch("tool", true), None, true).enabled,
        "code starts off"
    );
    assert!(!registry
        .to_json()
        .pointer("/packs/0")
        .and_then(serde_json::Value::as_object)
        .expect("one pack")
        .contains_key("toggles"));

    let args = |a: &[&str]| -> Vec<String> {
        ["--root", root.to_str().unwrap()]
            .iter()
            .chain(a)
            .map(|s| s.to_string())
            .collect()
    };
    assert_eq!(super::cli::run(&args(&["disable", "demo/table"])), 0);
    let reloaded = store.load().unwrap();
    assert!(!reloaded
        .packs
        .first()
        .expect("one pack")
        .machine_switch("table", false));
    assert_eq!(super::cli::run(&args(&["enable", "nope/x"])), 2);
    assert_eq!(super::cli::run(&args(&["enable", "demo/missing"])), 2);
}

fn git(dir: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-C"])
        .arg(dir)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn repo(dir: &Path, extra: &str) -> String {
    write_pack(dir, extra, "m/p.png");
    std::fs::write(dir.join("tool.sh"), "#!/bin/sh\necho tool\n").unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "pack"]);
    dir.to_string_lossy().into_owned()
}

#[test]
fn a_url_install_waits_for_consent_records_it_and_refuses_an_edited_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let url = repo(&tmp.path().join("src"), "");
    let root = tmp.path().join("roles");

    let waiting = install::install_with(&url, &root, |_| {
        Err(InstallError::AwaitingConsent {
            request_digest: "d".into(),
        })
    });
    assert!(matches!(waiting, Err(InstallError::AwaitingConsent { .. })));
    let left: Vec<_> = std::fs::read_dir(install::packs_dir(&root))
        .unwrap()
        .collect();
    assert!(left.is_empty(), "staging is cleared and nothing moved");
    assert!(Store::at_root(&root).load().unwrap().packs.is_empty());

    let (card, dest) = install::install_with(&url, &root, |card| {
        assert!(card
            .lines()
            .iter()
            .any(|l| l.contains("RUNS CODE: ./tool.sh")));
        Ok(Some("test".into()))
    })
    .unwrap();
    let pack = Store::at_root(&root)
        .load()
        .unwrap()
        .packs
        .first()
        .expect("one pack")
        .clone();
    let source = pack.source.clone().expect("source recorded");
    assert_eq!(source.content_digest, card.content_digest);
    assert_eq!(source.commit.len(), 40);
    assert_eq!(source.consented_by, "test");
    assert!(!pack.machine_switch("tool", true));
    install::launch_check(&root, "demo").unwrap();
    std::fs::write(dest.join("tool.sh"), "#!/bin/sh\necho changed\n").unwrap();
    assert!(matches!(
        install::launch_check(&root, "demo"),
        Err(InstallError::Refused(_))
    ));

    // Another URL never takes over an installed id; its staging is cleared.
    let other = repo(&tmp.path().join("other"), "");
    let taken = install::install_with(&other, &root, |_| Ok(Some("test".into())));
    assert!(matches!(taken, Err(InstallError::Refused(m)) if m.contains("already installed from")));
    let staged = std::fs::read_dir(install::packs_dir(&root))
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".staging")
        })
        .count();
    assert_eq!(staged, 0);

    // Uninstall removes the tree and the record; a built-in pack refuses.
    let cli = |a: &[&str]| -> i32 {
        let mut argv = vec!["--root".to_string(), root.display().to_string()];
        argv.extend(a.iter().map(|s| s.to_string()));
        super::cli::run(&argv)
    };
    assert_eq!(cli(&["remove", "demo"]), 0);
    assert!(!dest.exists(), "the pack directory is gone");
    assert!(Store::at_root(&root).load().unwrap().packs.is_empty());
    let first_party = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/fno-panels");
    let store = Store::at_root(&root);
    let mut registry = store.load().unwrap();
    let manifest = load_manifest(&first_party).unwrap();
    let built_in = manifest.id.clone();
    registry.install(&manifest, &first_party.join("plugin.yaml"));
    store.save(&registry).unwrap();
    assert_eq!(cli(&["remove", &built_in]), 1);
    assert_eq!(
        store.load().unwrap().packs.len(),
        1,
        "a built-in pack stays"
    );
    let mut registry = store.load().unwrap();
    registry.packs.clear();
    store.save(&registry).unwrap();

    let agent = tmp.path().join("agent");
    std::fs::create_dir_all(agent.join("s")).unwrap();
    std::fs::write(agent.join("s/SKILL.md"), "x\n").unwrap();
    let url = repo(&agent, "skills: [{id: s, source: s/SKILL.md}]");
    let refused = install::install_with(&url, &root, |_| panic!("no consent card"));
    assert!(matches!(refused, Err(InstallError::Refused(m)) if m.contains("skills")));
}

#[test]
fn the_gallery_merges_topics_and_a_failed_gh_read_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let stub = |name: &str, body: &str| {
        let path = tmp.path().join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path.to_string_lossy().into_owned()
    };
    let ok = stub(
        "gh-ok",
        r#"echo '{"items": [{"full_name": "a/one", "owner": {"login": "a"}, "stargazers_count": 3, "clone_url": "https://github.com/a/one.git"}, {"full_name": "b/two", "owner": {"login": "b"}, "clone_url": "https://github.com/b/two.git"}]}'"#,
    );
    let rows = super::gallery::read(&ok).unwrap();
    assert_eq!(rows.len(), 2, "one row per repo across the three topics");
    let first = rows.first().expect("a row");
    assert_eq!(first.name, "a/one");
    assert_eq!(
        first.install,
        "fno config plugin install https://github.com/a/one.git"
    );
    let bad = stub("gh-bad", "echo 'HTTP 403: rate limited' >&2; exit 1");
    let err = super::gallery::read(&bad).unwrap_err().to_string();
    assert!(err.contains("HTTP 403: rate limited"), "{err}");
}

#[test]
fn the_review_ledger_feed_draws_newest_first_as_a_table() {
    let events = [
        r#"{"ts": "2026-11-01T00:00:00Z", "type": "review_attestation", "data": {"branch": "feature/a", "head_sha": "aaaaaaaaaaaaaaaa", "verdict": "fail", "review_round": 1, "findings_blocking": 2}}"#,
        r#"{"ts": "2026-11-03T00:00:00Z", "type": "review_attestation", "data": {"branch": "feature/b", "head_sha": "bbbbbbbbbbbbbbbb", "verdict": "pass", "review_round": 2}}"#,
        r#"{"ts": "2026-11-02T00:00:00Z", "type": "review_attestation", "data": {"branch": "feature/a", "head_sha": "cccccccccccccccc", "verdict": "pass", "review_round": 2}}"#,
    ]
    .join("\n");
    let rows = crate::gate::review_summary::ledger(&events, 40);
    let manifest = load_manifest(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins/fno-panels")
            .as_path(),
    )
    .expect("first-party pack loads");
    let ledger = manifest
        .mods
        .iter()
        .find(|m| m.id == "review-ledger")
        .and_then(|m| m.feed.as_ref())
        .expect("review-ledger is a feed mod");
    let lines = super::open::table(ledger, &rows);
    let line = |i: usize| lines.get(i).map(String::as_str).unwrap_or("");
    assert!(line(0).starts_with("when"), "{lines:?}");
    assert!(
        line(1).contains("feature/b") && line(1).contains("pass"),
        "{lines:?}"
    );
    assert!(
        line(2).contains("feature/a") && line(2).contains("cccccccccccc"),
        "{lines:?}"
    );
    assert_eq!(lines.len(), 3, "the newest row per branch only");
}

#[test]
fn mod_profile_ls_rows_carry_the_project_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let pack = tmp.path().join("pack");
    write_pack(&pack, "", "m/p.png");
    let root = tmp.path().join("roles");
    let project = tmp.path().join("proj");
    std::fs::create_dir_all(project.join(".fno")).unwrap();
    std::fs::write(
        project.join(".fno/config.toml"),
        "[mods.switches]\n\"demo/table\" = true\n\"demo/tool\" = true\n\"demo/ghost\" = false\n\"demo/board\" = false\n\"absent/mod\" = true\nbare = true\n",
    )
    .unwrap();
    let manifest = std::fs::read_to_string(pack.join("plugin.yaml")).unwrap();
    let native = "  - {id: board, title: Board, summary: built in, preview: m/p.png, recipe: m/R.md, native: backlog-board}\nlayouts:";
    std::fs::write(
        pack.join("plugin.yaml"),
        manifest.replace("layouts:", native),
    )
    .unwrap();
    let store = Store::at_root(&root);
    let mut registry: Registry = store.load().unwrap();
    registry.install(&load_manifest(&pack).unwrap(), &pack.join("plugin.yaml"));
    store.save(&registry).unwrap();

    // The profile the ls command reads: this test injects no global file,
    // so the project table is the whole story.
    let profile = super::profile::read_with(Some(&project), None);
    let reloaded = store.load().unwrap();
    let installed = reloaded.packs.first().expect("one pack");
    let rows = super::cli::ui_rows(installed, &profile);
    let mods = rows.get("mods").and_then(|v| v.as_array()).expect("mods");
    let table = mods.iter().find(|m| m["id"] == "table").expect("feed mod");
    // The project's on lifts the no-code feed mod, and names the decider.
    assert_eq!(table["enabled"], true);
    assert_eq!(table["enabled_machine"], true);
    assert_eq!(table["decided_by"], "project");
    let tool = mods.iter().find(|m| m["id"] == "tool").expect("code mod");
    // AC13: the project asks a code mod on that this Mac keeps off.
    assert_eq!(tool["enabled"], false);
    assert_eq!(tool["decided_by"], "project_request");
    let desk = rows
        .get("layouts")
        .and_then(|v| v.as_array())
        .expect("layouts")
        .first()
        .expect("one layout");
    // An unnamed layout keeps the machine default, on, and says so.
    assert_eq!(desk["enabled"], true);
    assert_eq!(desk["decided_by"], "machine");

    // A built-in mod stays on whatever the project says.
    let board = mods
        .iter()
        .find(|m| m["id"] == "board")
        .expect("built-in mod");
    assert_eq!(board["enabled"], true);
    assert_eq!(board["decided_by"], "machine");

    // AC14: each entry that changes nothing is named once, with the file it
    // lives in: unknown mod, built-in mod, uninstalled pack, key with no slash.
    let notes = super::cli::unknown_switch_notes(&profile, &reloaded);
    assert_eq!(notes.len(), 4, "{notes:?}");
    for (note, key) in notes
        .iter()
        .zip(["absent/mod", "bare", "demo/board", "demo/ghost"])
    {
        assert!(note.starts_with(key), "{notes:?}");
        assert!(note.contains("config.toml"), "{notes:?}");
    }
}

#[test]
fn mod_profile_open_refuses_the_project_ask_for_a_code_mod() {
    let tmp = tempfile::tempdir().unwrap();
    let pack = tmp.path().join("pack");
    write_pack(&pack, "", "m/p.png");
    let root = tmp.path().join("roles");
    let project = tmp.path().join("proj");
    std::fs::create_dir_all(project.join(".fno")).unwrap();
    std::fs::write(
        project.join(".fno/config.toml"),
        "[mods.switches]\n\"demo/tool\" = true\n",
    )
    .unwrap();
    let store = Store::at_root(&root);
    let mut registry: Registry = store.load().unwrap();
    registry.install(&load_manifest(&pack).unwrap(), &pack.join("plugin.yaml"));
    store.save(&registry).unwrap();

    // AC13: the project cannot turn the code mod on, so open refuses and
    // the way back in is this Mac's own switch.
    assert_eq!(super::open::run(&root, "demo/tool", Some(&project)), 2);
    let reason =
        super::open::off_reason("demo/tool", super::profile::DecidedBy::ProjectRequest, None);
    assert!(reason.contains("the project asks for it"), "{reason}");
    assert!(
        reason.contains("fno config plugin enable demo/tool"),
        "{reason}"
    );
    // A project's off is undone by removing its entry, not by this Mac.
    let reason = super::open::off_reason("demo/tool", super::profile::DecidedBy::Project, None);
    assert!(
        reason.contains("fno config unset --local 'mods.switches.demo/tool'"),
        "{reason}"
    );
}
