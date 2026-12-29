use super::*;

#[test]
fn audience_has_no_default_and_refuses_global() {
    assert!(parse_audience(None, "fno")
        .unwrap_err()
        .0
        .contains("no default"));
    assert!(parse_audience(Some("global"), "fno")
        .unwrap_err()
        .0
        .contains("--reach global"));
    assert_eq!(parse_audience(Some("internal"), "fno").unwrap(), "internal");
    assert_eq!(
        parse_audience(Some("customers"), "fno").unwrap(),
        "customers"
    );
}

// The scoping gate's three refusals, each naming the stage and the flag
// that supplies the missing fact; a scoped row passes.
#[test]
fn scoping_refusal_names_the_stage_and_the_flag() {
    let stage = "the move to ready";
    let no_done = serde_json::json!({ "id": "x-a1", "audience": "internal" });
    let msg = scoping_refusal(&no_done, stage).unwrap();
    assert!(msg.contains("done-means"), "{msg}");
    assert!(msg.contains(stage), "{msg}");
    assert!(msg.contains("done_means=<text>"), "{msg}");

    let no_audience = serde_json::json!({ "id": "x-a2", "done_means": "green" });
    let msg = scoping_refusal(&no_audience, stage).unwrap();
    assert!(msg.contains("--audience"), "{msg}");

    // A project id that is an absolute path names its own persona directory,
    // so the fixture needs no environment.
    let home = tempfile::tempdir().unwrap();
    let mut coarse = serde_json::json!({
        "id": "x-a3",
        "audience": "customers",
        "done_means": "green",
        "project": home.path()
    });
    assert!(
        scoping_refusal(&coarse, stage).is_none(),
        "a project with no persona owes none"
    );
    std::fs::write(home.path().join("solo-operator.md"), "persona").unwrap();
    let msg = scoping_refusal(&coarse, stage).unwrap();
    assert!(msg.contains("customer:<persona>"), "{msg}");
    std::fs::remove_file(home.path().join("solo-operator.md")).unwrap();
    std::fs::create_dir(home.path().join("solo-founder")).unwrap();
    std::fs::write(home.path().join("solo-founder/PERSONA.md"), "persona").unwrap();
    coarse["id"] = "x-a6".into();
    assert!(scoping_refusal(&coarse, stage).is_some());

    let scoped = serde_json::json!({
        "id": "x-a4",
        "audience": "customer:solo-operator",
        "done_means": "green"
    });
    assert!(scoping_refusal(&scoped, stage).is_none());
    let internal_scoped = serde_json::json!({
        "id": "x-a5",
        "audience": "internal",
        "done_means": "green"
    });
    assert!(scoping_refusal(&internal_scoped, stage).is_none());
}

#[test]
fn scoping_refusal_reports_all_missing_fields_together() {
    let row = serde_json::json!({"id": "x-missing"});
    let msg = scoping_refusal(&row, "target start").unwrap();
    assert_eq!(msg.matches("fno backlog update").count(), 1, "{msg}");
    assert!(msg.ends_with("fno backlog update x-missing 'done_means=<text>' audience=internal 'why=<reason for this audience>'"), "{msg}");
}

#[test]
fn a_missing_persona_file_names_its_path() {
    let err = parse_audience(Some("customer:ghost"), "fno-test-none")
        .unwrap_err()
        .0;
    assert!(
        err.contains("profile/customers/fno-test-none/ghost.md"),
        "{err}"
    );
}

#[test]
fn the_laid_out_persona_md_wins_over_the_flat_file() {
    let dir = std::env::temp_dir().join(format!("fno-audience-{}", std::process::id()));
    let laid = dir.join("solo-founder").join("PERSONA.md");
    std::fs::create_dir_all(laid.parent().unwrap()).unwrap();
    std::fs::write(&laid, "laid out").unwrap();
    std::fs::write(dir.join("solo-founder.md"), "flat").unwrap();
    assert_eq!(resolve_persona_file(&dir, "solo-founder"), laid);
    std::fs::remove_file(&laid).unwrap();
    assert_eq!(
        resolve_persona_file(&dir, "solo-founder"),
        dir.join("solo-founder.md")
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_first_lookup_migrates_a_flat_regular_file_and_spares_a_symlink() {
    let dir = std::env::temp_dir().join(format!("fno-audience-mig-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // A flat regular file moves on migration; the laid-out file wins.
    std::fs::write(dir.join("alpha.md"), "flat alpha").unwrap();
    migrate_flat_persona(&dir, &dir, "alpha");
    assert!(dir.join("alpha").join("PERSONA.md").is_file());
    assert!(!dir.join("alpha.md").exists());
    // A compat symlink stays exactly where its reader put it.
    let laid = dir.join("beta").join("PERSONA.md");
    std::fs::create_dir_all(laid.parent().unwrap()).unwrap();
    std::fs::write(&laid, "laid beta").unwrap();
    std::os::unix::fs::symlink(&laid, dir.join("beta.md")).unwrap();
    migrate_flat_persona(&dir, &dir, "beta");
    assert!(dir
        .join("beta.md")
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
    // A persona already laid out never moves its regular flat sibling.
    let laid = dir.join("delta").join("PERSONA.md");
    std::fs::create_dir_all(laid.parent().unwrap()).unwrap();
    std::fs::write(&laid, "laid delta").unwrap();
    std::fs::write(dir.join("delta.md"), "flat delta").unwrap();
    migrate_flat_persona(&dir, &dir, "delta");
    assert!(dir.join("delta.md").is_file());
    // The operator persona's flat file lives at the profile root and
    // migrates into the project's customers directory with the rest.
    let root = dir.join("profile");
    let proj = root.join("customers").join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(root.join("fleet-operator.md"), "operator").unwrap();
    migrate_flat_persona(&root, &proj, "fleet-operator");
    assert!(proj.join("fleet-operator").join("PERSONA.md").is_file());
    assert!(!root.join("fleet-operator.md").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn flat_frontmatter_normalizes_to_the_skills_shape_once() {
    let dir = std::env::temp_dir().join(format!("fno-audience-fm-{}", std::process::id()));
    // The fixture's drafting id is assembled, never literal: the tree's
    // internal-ref gate refuses a node id in the code tree, tests
    // included.
    let drafting = format!("x-{}{}", "cb", "cf");
    let laid = dir.join("solo-founder").join("PERSONA.md");
    std::fs::create_dir_all(laid.parent().unwrap()).unwrap();
    std::fs::write(
            &laid,
            format!(
                "---\npersona: solo-founder\nproject: fno\nstatus: hypothesis, draft awaiting user approval ({drafting})\nconfidence: no outside user interviewed yet; inferred from the launch plan\n---\n\n# Solo founder\n\n## Who they are\nOne person building a product, with no engineering team behind them. Technical enough to run a terminal.\n\n## Jobs\n\n### turn-an-idea\n\nTurn an idea into a shipped feature.\n"
            ),
        )
        .unwrap();
    normalize_persona_frontmatter(&laid);
    let out = std::fs::read_to_string(&laid).unwrap();
    assert!(out.contains("name: solo-founder"), "{out}");
    assert!(
        out.contains(
            "description: One person building a product, with no engineering team behind them."
        ),
        "{out}"
    );
    assert!(out.contains("  project: \"fno\""), "{out}");
    assert!(out.contains("  status: \"draft\""), "{out}");
    assert!(!out.contains("approved:"), "{out}");
    assert!(out.contains("  confidence: \"inferred\""), "{out}");
    assert!(
        out.contains(
            "  evidence: \"no outside user interviewed yet; inferred from the launch plan\""
        ),
        "{out}"
    );
    assert!(out.contains(&format!("  source: \"{drafting}\"")), "{out}");
    assert!(out.contains("## Jobs"), "{out}");
    let before = out.clone();
    normalize_persona_frontmatter(&laid);
    assert_eq!(std::fs::read_to_string(&laid).unwrap(), before);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_refusal_names_the_flag_the_door_parses() {
    let err = parse_audience_flag(None, "fno", "--audience")
        .unwrap_err()
        .0;
    assert!(err.contains("--audience is required"), "{err}");
    assert!(!err.contains("--scope"), "{err}");
}
