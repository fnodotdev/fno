use super::*;

fn roundtrip_fields(fields: &Fields) -> Fields {
    let text = serialize_frontmatter(fields);
    let doc = format!("---\n{text}\n---\nbody\n");
    parse_frontmatter(&doc).unwrap().fields
}

fn get_list<'a>(f: &'a Fields, key: &str) -> &'a [String] {
    match f.get(key) {
        Some(Value::List(items)) | Some(Value::BlockList(items)) => items,
        other => panic!("expected list for {key}, got {other:?}"),
    }
}

fn get_str<'a>(f: &'a Fields, key: &str) -> &'a str {
    match f.get(key) {
        Some(Value::Scalar(s)) => s,
        other => panic!("expected scalar for {key}, got {other:?}"),
    }
}

const COMMA_ITEM: &str = "docs/report 1,000 items.md";

#[test]
fn comma_item_survives_three_roundtrips() {
    let doc = format!("---\nsources:\n  - {COMMA_ITEM}\n  - docs/b.md\n---\nbody\n");
    let parsed = parse_frontmatter(&doc).unwrap();
    assert_eq!(
        get_list(&parsed.fields, "sources"),
        [COMMA_ITEM, "docs/b.md"]
    );
    let mut fields = parsed.fields;
    for _ in 0..3 {
        fields = roundtrip_fields(&fields);
        assert_eq!(get_list(&fields, "sources"), [COMMA_ITEM, "docs/b.md"]);
    }
}

#[test]
fn kill_criteria_rawblock_passes_through_byte_identical() {
    let block = "---\nkill_criteria:\n  - name: iteration_ceiling\n    predicate: iteration > 15\n    reason: Too many iterations, planning likely wrong\n---\nbody\n";
    let parsed = parse_frontmatter(block).unwrap();
    assert!(matches!(
        parsed.fields.get("kill_criteria"),
        Some(Value::Raw(_))
    ));
    assert_eq!(
        serialize_frontmatter(&parsed.fields),
        block[4..block.len() - 10].trim_end_matches('\n')
    );

    // The same list at column zero is the shape real plans write; it
    // must parse to Raw too, not error and not swallow the next key.
    let block = "---\nkill_criteria:\n- name: stuck_test\n  predicate: same_test_failing_for >= 3\n  reason: Same test failing 3+ iterations\npriority: p1\nexpected_url_count: 9\n---\nbody\n";
    let parsed = parse_frontmatter(block).unwrap();
    assert!(matches!(
        parsed.fields.get("kill_criteria"),
        Some(Value::Raw(raw)) if raw.contains("predicate: same_test_failing_for >= 3")
    ));
    assert_eq!(get_str(&parsed.fields, "priority"), "p1");
    assert_eq!(get_str(&parsed.fields, "expected_url_count"), "9");
}

#[test]
fn corrupt_quoted_scalar_is_a_named_parse_error() {
    // Regression: an interior quote inside a quoted scalar (the corrupt-specimen shape).
    let err = parse_frontmatter("---\nstatus: \"in_\"in_review\"\n---\nbody\n").unwrap_err();
    assert!(err.contains("status"), "names the key: {err}");
    assert!(err.contains("unescaped quote"), "names the defect: {err}");
    // Unterminated: opens a quote it never closes.
    let err = parse_frontmatter("---\nstatus: \"in_in_review\n---\nbody\n").unwrap_err();
    assert!(err.contains("never closes"), "names the defect: {err}");
    // Valid quoted and lenient bare scalars still parse.
    let parsed =
        parse_frontmatter("---\nstatus: \"in_review\"\ntitle: he said \"hi\"\n---\nbody\n")
            .unwrap();
    assert_eq!(get_str(&parsed.fields, "status"), "in_review");
    assert_eq!(get_str(&parsed.fields, "title"), "he said \"hi\"");
}

fn write_tmp(tag: &str, name: &str, content: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fno-plan-doc-codec-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, content).unwrap();
    p
}

#[test]
fn atomic_write_keeps_mode_and_replaces_content() {
    use std::os::unix::fs::PermissionsExt;
    let doc = write_tmp("mode", "plan.md", "---\nstatus: draft\n---\n# body\n");
    std::fs::set_permissions(&doc, std::fs::Permissions::from_mode(0o644)).unwrap();
    let mut fields = Fields::new();
    fields.insert("status", Value::Scalar("done".to_string()));
    write_plan_file(&doc, &fields, "# body\n").unwrap();
    let text = std::fs::read_to_string(&doc).unwrap();
    assert!(text.starts_with("---\nstatus: done\n---\n# body\n"));
    let mode = std::fs::metadata(&doc).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o644);
}
