use super::*;

fn load_plan_text_map(text: &str) -> Map<String, Value> {
    let doc = super::super::doc::load_plan_text(text).unwrap();
    let mut map = doc.validation_map().unwrap();
    map.remove("status");
    map
}

/// AC1-HP + AC1-ERR: the moved keys lift to their frontmatter values; both
/// places, a stranger key, and a malformed fence refuse.
#[test]
fn both_places_unknown_key_and_malformed_fences_refuse() {
    let both = "---\nstatus: ready\nconsolidation:\n  outcome: absorb\n---\n\n## Gate records\n\n```yaml\nconsolidation:\n  outcome: proceed_alone\n```\n";
    let doc = super::super::doc::load_plan_text(both).unwrap();
    let err = doc.validation_map().unwrap_err();
    assert!(err.to_string().contains(
            "consolidation is in both frontmatter and ## Gate records - run fno do plan migrate-keys --gate-records --apply"
        ), "{err}");
    let stranger = "---\nstatus: ready\n---\n\n## Gate records\n\n```yaml\nwaves:\n  - 1\n```\n";
    let doc = super::super::doc::load_plan_text(stranger).unwrap();
    assert!(matches!(
        doc.validation_map(),
        Err(RecordsError::UnknownKey(ref k)) if k == "waves"
    ));
    // AC1-ERR: a moved list key held twice refuses the same way.
    let twice = "---\ndone_probes: [\"true\"]\n---\n\n## Gate records\n\n```yaml\ndone_probes:\n  - \"true\"\n```\n";
    let doc = super::super::doc::load_plan_text(twice).unwrap();
    assert!(matches!(
        doc.validation_map(),
        Err(RecordsError::BothPlaces(ref k)) if k == "done_probes"
    ));
    // AC1-HP: the six moved keys lift to the values frontmatter gave.
    let keys = "kill_criteria:\n  - name: iteration_ceiling\n    predicate: iteration > 15\n    reason: r\ndone_probes:\n  - \"true\"\n  - \"test -f x\"\ncode_index:\n  main_sha: ee5e0754ad\n  providers: []\nurls:\n  - https://github.com/o/r/pull/1\nsession_ids:\n  - s-1\nsources:\n  - a.md";
    let fm_form = load_plan_text_map(&format!("---\nstatus: ready\n{keys}\n---\n\n# T\n"));
    let body_form = load_plan_text_map(&format!(
        "---\nstatus: ready\n---\n\n# T\n\n## Gate records\n\n```yaml\n{keys}\n```\n"
    ));
    assert_eq!(fm_form, body_form);
    let lifted = Value::Object(body_form.clone());
    assert_eq!(
        lifted
            .pointer("/code_index/main_sha")
            .and_then(Value::as_str),
        Some("ee5e0754ad")
    );
    // set_blocks replaces one block in place and keeps its neighbours.
    let body = format!("# T\n\n## Gate records\n\n```yaml\n{keys}\n```\n");
    let urls = list_block("urls", &["u1".into(), "u2".into()]);
    let out = set_blocks(&body, &[("urls", urls)]).unwrap();
    assert!(
        out.contains("urls:\n  - u1\n  - u2\nsession_ids:\n  - s-1\nsources:\n  - a.md\n```\n"),
        "{out}"
    );
    assert!(
        out.contains("code_index:\n  main_sha: ee5e0754ad\n  providers: []\nurls:"),
        "{out}"
    );
    let fresh = set_blocks("# T\n\nbody\n", &[("urls", list_block("urls", &[]))]).unwrap();
    assert!(
        fresh.ends_with("body\n\n## Gate records\n\n```yaml\nurls: []\n```\n"),
        "{fresh}"
    );
    assert_eq!(
        body_list(&out, "urls").unwrap(),
        Some(vec!["u1".to_string(), "u2".to_string()])
    );
    assert_eq!(body_list(&out, "absent").unwrap(), None);
    let malformed =
        "---\nstatus: ready\n---\n\n## Gate records\n\n```text\nconsolidation: x\n```\n";
    let doc = super::super::doc::load_plan_text(malformed).unwrap();
    assert!(matches!(
        doc.validation_map(),
        Err(RecordsError::Malformed(_))
    ));
    // A `## Gate records` quoted inside another fence is body, not the
    // section (this plan's own Changes block quotes the heading).
    let quoted = "---\nstatus: ready\n---\n\n## Changes\n\n````md\n## Gate records\n\n```yaml\nconsolidation: x\n```\n````\n";
    let doc = super::super::doc::load_plan_text(quoted).unwrap();
    assert!(!doc.validation_map().unwrap().contains_key("consolidation"));
    assert_eq!(body_records("---\n---\nno section\n").unwrap(), None);
}
