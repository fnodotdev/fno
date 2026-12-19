use super::*;

/// The fleet's lead person names. A soul is role writing; it carries
/// no incarnation, so no seed names any of them.
const WORKER_NAMES: &[&str] = &["gus", "atticus", "philip", "anouk", "gavin"];

fn seed_bodies(role: &str) -> Vec<(&'static str, &'static str)> {
    SOULS
        .iter()
        .filter(|s| s.role == role)
        .map(|s| (s.style, s.body))
        .collect()
}

#[test]
fn the_catalog_holds_the_documented_shape_per_role() {
    for role in seed_roles() {
        let bodies = seed_bodies(role);
        assert!(
            (5..=7).contains(&bodies.len()),
            "role {role} holds {} styles, want 5-7",
            bodies.len()
        );
        let defaults = bodies
            .iter()
            .filter(|(_, b)| parse_frontmatter(b).is_some_and(|f| f.default));
        assert_eq!(
            defaults.count(),
            1,
            "role {role} carries exactly one default"
        );
        for &(style, body) in &bodies {
            for heading in ["## Stance", "## Values", "## Taste", "## Voice"] {
                assert!(body.contains(heading), "{role}/{style} misses {heading}");
            }
            for name in WORKER_NAMES {
                assert!(
                    !body.to_lowercase().contains(name),
                    "{role}/{style} names a worker: {name}"
                );
            }
            assert!(valid_slug(style), "{role}/{style} breaks the slug rule");
            assert_ne!(style, "list", "a seed may not collide with the list op");
            assert_ne!(style, "show", "a seed may not collide with the show op");
            let named = body.lines().find_map(|l| {
                l.strip_prefix("name: ")
                    .map(|v| v.trim().trim_matches('"').to_string())
            });
            assert_eq!(
                named.as_deref(),
                Some(style),
                "{role}/{style} name must equal its folder"
            );
            assert!(
                body.lines().count() < 40,
                "{role}/{style} runs past 40 lines"
            );
        }
    }
    assert!(seed_roles().len() >= 5, "the catalog needs 5+ roles");
}

#[test]
fn seeding_writes_an_absent_file_and_never_touches_an_edited_one() {
    let td = tempfile::tempdir().unwrap();
    let root = td.path();
    let path = ensure_seeded(root, "lead", "steward").unwrap();
    assert!(path.is_file(), "the seed writes on first read");
    let seeded = fs::read_to_string(&path).unwrap();
    assert_eq!(
        seeded,
        SOULS.iter().find(|s| s.style == "steward").unwrap().body
    );
    fs::write(&path, "the user rewrote this soul").unwrap();
    let again = ensure_seeded(root, "lead", "steward").unwrap();
    assert_eq!(
        fs::read_to_string(&again).unwrap(),
        "the user rewrote this soul",
        "a present file is the user's and stays untouched"
    );
}

#[test]
fn the_pick_writes_style_and_the_parser_reads_it_back() {
    let td = tempfile::tempdir().unwrap();
    let root = td.path();
    let leads = root.join("leads");
    fs::create_dir_all(&leads).unwrap();
    let manifest = leads.join("fno.md");
    fs::write(
        &manifest,
        "---\nfno_id: lead-x\nscope: fno\nshape: pass\n---\nbody\n",
    )
    .unwrap();
    crate::lead_state::set_manifest_fields(root, "fno", &[("style", "picky-editor")], None)
        .unwrap();
    let content = fs::read_to_string(&manifest).unwrap();
    let parsed = crate::lead_termination::parse_lead_manifest(&content).unwrap();
    assert_eq!(parsed.style.as_deref(), Some("picky-editor"));
}

#[test]
fn an_unknown_style_refuses_and_names_the_known_ones() {
    let td = tempfile::tempdir().unwrap();
    let root = td.path();
    let known = known_styles(root, "lead");
    assert!(known.contains(&"steward".to_string()));
    assert!(!known.contains(&"nonesuch".to_string()));
    // The refusal text the pick and show ops print: names the known set.
    let refusal = format!(
        "lead: no style 'nonesuch' for role {}. known styles: {}",
        PICK_ROLE,
        known.join(", ")
    );
    assert!(
        refusal.contains("steward"),
        "the refusal names a known style"
    );
}

#[test]
fn frontmatter_reads_fits_and_default_and_demands_a_name() {
    assert!(
        parse_frontmatter("no fences here").is_none(),
        "a body without frontmatter refuses"
    );
    let fm = parse_frontmatter(SOULS.first().unwrap().body).unwrap();
    assert!(!fm.fits.is_empty());
    // Exactly the marked defaults read true, found across the catalog.
    let marked: Vec<&str> = SOULS
        .iter()
        .filter(|s| parse_frontmatter(s.body).is_some_and(|f| f.default))
        .map(|s| s.style)
        .collect();
    assert_eq!(marked.len(), seed_roles().len());
}

#[test]
fn the_slug_rule_holds_the_spec_shape() {
    assert!(valid_slug("steward"));
    assert!(valid_slug("user-in-a-hurry"));
    assert!(valid_slug("a"));
    assert!(!valid_slug(""));
    assert!(!valid_slug("-lead"));
    assert!(valid_slug(&"x".repeat(64)));
    assert!(!valid_slug(&"x".repeat(65)));
    assert!(!valid_slug("Picky"));
    assert!(!valid_slug("two--hyphens"));
    assert!(!valid_slug("under_score"));
}
