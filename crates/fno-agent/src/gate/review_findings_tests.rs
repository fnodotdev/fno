use super::*;
use serde_json::json;

/// The pure table: the blocking rule in evaluation order, the category
/// resolver's extend-and-degrade semantics, and the Python-`str` line
/// printer. Everything else about this module is pinned by the goldens.
#[test]
fn blocking_rule_resolver_and_line_printer() {
    let allow = default_categories();
    // Fail closed: unmappable, missing required fields, CONFIRMED, and
    // unknown categories all block.
    let v = |payload: Value| FindingRecord::from_item(&payload);
    assert!(v(json!(7)).blocking(&allow));
    assert!(v(json!({"autofix_class": "manual"})).blocking(&allow));
    assert!(v(json!({"category": "typo", "file": "a.py", "line": 1})).blocking(&allow));
    assert!(
        v(json!({"category": "typo", "summary": "s", "failure_scenario": "f"})).blocking(&allow)
    );
    assert!(v(json!({"category": "typo", "verdict": "CONFIRMED", "file": "a.py", "line": 1, "summary": "s", "failure_scenario": "f"})).blocking(&allow));
    assert!(v(json!({"category": "vibes", "file": "a.py", "line": 1, "summary": "s", "failure_scenario": "f"})).blocking(&allow));
    // The harmless paths: an allowlisted category without CONFIRMED.
    assert!(!v(json!({"category": "Typo", "file": "a.py", "line": 1, "summary": "s", "failure_scenario": "f"})).blocking(&allow));
    assert!(!v(json!({"category": "typo", "verdict": "PLAUSIBLE", "file": "a.py", "line": 1, "summary": "s", "failure_scenario": "f"})).blocking(&allow));
    // A CONFIRMED verdict blocks whatever the category says; a padded
    // verdict is the same verdict.
    assert!(v(json!({"category": "typo", "verdict": " confirmed ", "file": "a.py", "line": 1, "summary": "s", "failure_scenario": "f"})).blocking(&allow));
    // The lane's cleanup angles ride the allowlist: a PLAUSIBLE
    // efficiency note is advisory, and a CONFIRMED one still blocks.
    assert!(!v(json!({"category": "efficiency", "verdict": "PLAUSIBLE", "file": "a.py", "line": 1, "summary": "s", "failure_scenario": "f"})).blocking(&allow));
    assert!(v(json!({"category": "efficiency", "verdict": "CONFIRMED", "file": "a.py", "line": 1, "summary": "s", "failure_scenario": "f"})).blocking(&allow));

    // Blame provenance sits ahead of the verdict rule: a positively-
    // proven pre-existing finding is nonblocking even at CONFIRMED (its
    // node is filed; it costs the author no round). Absent, false, or a
    // non-bool field leaves the blocking path unchanged, and an
    // unmappable finding stays blocking whatever the tag says.
    assert!(!v(json!({"category": "correctness", "verdict": "CONFIRMED", "pre_existing": true, "file": "a.py", "line": 1, "summary": "s", "failure_scenario": "f"})).blocking(&allow));
    assert!(v(json!({"category": "correctness", "verdict": "CONFIRMED", "pre_existing": false, "file": "a.py", "line": 1, "summary": "s", "failure_scenario": "f"})).blocking(&allow));
    assert!(v(json!({"category": "correctness", "verdict": "CONFIRMED", "pre_existing": "yes", "file": "a.py", "line": 1, "summary": "s", "failure_scenario": "f"})).blocking(&allow));
    assert!(v(json!({"pre_existing": true})).blocking(&allow));

    // `repeat` sits beside `pre_existing`, same tier: nonblocking even at
    // CONFIRMED, outside the allowlist. The item itself can never set it -
    // only `build_record`'s own `repeat_keys` lookup does, so a caller
    // handing in "repeat": true on the finding has no effect.
    assert!(v(json!({"category": "correctness", "verdict": "CONFIRMED", "repeat": true, "file": "a.py", "line": 1, "summary": "s", "failure_scenario": "f"})).blocking(&allow));
    let mut repeated = v(
        json!({"category": "correctness", "verdict": "CONFIRMED", "file": "a.py", "line": 1, "summary": "s", "failure_scenario": "f"}),
    );
    assert!(repeated.blocking(&allow));
    repeated.repeat = true;
    assert!(!repeated.blocking(&allow));

    // build_record marks a finding whose key is in repeat_keys, and only
    // that one: it counts once in findings_blocking, the other stays fresh.
    let mut keys = HashSet::new();
    keys.insert("a.py:1:correctness".to_string());
    let payload = json!({"findings": [
        {"category": "correctness", "verdict": "CONFIRMED", "file": "a.py", "line": 1, "summary": "s", "failure_scenario": "f"},
        {"category": "correctness", "verdict": "CONFIRMED", "file": "b.py", "line": 2, "summary": "s", "failure_scenario": "f"},
    ]});
    let repeat_record = build_record(&payload, &allow, &keys).unwrap();
    assert_eq!(repeat_record.blocking, 1);
    assert_eq!(repeat_record.nonblocking, 1);
    assert!(repeat_record.findings.first().unwrap().repeat);
    assert!(!repeat_record.findings.get(1).unwrap().repeat);
    assert!(repeat_record.record_json().contains("\"repeat\": true"));
    // The same payload with no prior keys counts both: no silent exemption.
    let fresh_record = build_record(&payload, &allow, &HashSet::new()).unwrap();
    assert_eq!(fresh_record.blocking, 2);
    assert!(!fresh_record.record_json().contains("\"repeat\""));

    // The resolver: extend, never replace; trim and lower; a malformed
    // shape degrades to the shipped list.
    let cfg = |rows: Value| toml::Value::try_from(rows).ok();
    assert_eq!(extend_categories(default_categories(), None), allow);
    let extended = extend_categories(
        default_categories(),
        cfg(json!([" Perf ", "vibes", "", "perf"])).as_ref(),
    );
    assert!(extended.contains(&"perf".to_string()));
    assert!(extended.contains(&"vibes".to_string()));
    // Two survivors: " Perf " cleans to perf, "" drops, the repeat dedupes.
    assert_eq!(extended.len(), allow.len() + 2);
    assert_eq!(
        extend_categories(default_categories(), cfg(json!("perf")).as_ref()),
        allow
    );
    assert_eq!(
        extend_categories(default_categories(), cfg(json!(["perf", 5])).as_ref()),
        allow
    );

    // The line printer: Python str() shapes the finding_key's middle.
    let key = |line: Value| {
        v(json!({"category": "perf", "file": "c.py", "line": line, "summary": "s", "failure_scenario": "f"}))
                .key()
    };
    assert_eq!(key(json!(4)), "c.py:4:perf");
    assert_eq!(key(json!("7")), "c.py:7:perf");
    assert_eq!(key(json!(4.0)), "c.py:4.0:perf");
    assert_eq!(key(json!(true)), "c.py:True:perf");
    assert_eq!(key(json!(Value::Null)), "c.py::perf");
    assert_eq!(key(json!([1, 2])), "c.py:[1, 2]:perf");
    assert_eq!(key(json!({"a": 1})), "c.py:{'a': 1}:perf");

    // The comment shows the LAST disposition for a duplicated key: the
    // gate's insert overwrites and Python's dict renderer overwrote, so
    // a corrected entry appended later is the one the human reads.
    let dup = Record {
        blocking: 1,
        nonblocking: 0,
        histogram: vec![("correctness".to_string(), 1)],
        findings: vec![Primitive {
            category: Some("correctness".to_string()),
            verdict: None,
            blocking: true,
            has_required_fields: true,
            finding_key: "f.py:1:correctness".to_string(),
            summary: None,
            autofix_class: None,
            owner: None,
            pre_existing: Some(false),
            repeat: false,
        }],
        truncated: false,
        dispositions: Some(vec![
            Disposition {
                finding_key: "f.py:1:correctness".to_string(),
                disposition: "declined".to_string(),
                reason: "first".to_string(),
            },
            Disposition {
                finding_key: "f.py:1:correctness".to_string(),
                disposition: "fixed".to_string(),
                reason: "second".to_string(),
            },
        ]),
        review_round: None,
    };
    let rendered = render_round_comment(&dup, "abc1234def", 2, "code-review", false);
    assert!(rendered.contains("- f.py:1:correctness: fixed (second)"));

    // Python str.strip()'s set, not Rust trim's: the unit separator
    // strips, like the golden case pins.
    assert_eq!(py_trim("\x1ftypo\x1f"), "typo");
    assert_eq!(py_trim(" typo "), "typo");

    // shrink_summary sheds characters and marks the cut.
    assert_eq!(
        shrink_summary(Some("s".repeat(240)), 240).unwrap().len(),
        240
    );
    let shrunk = shrink_summary(Some("s".repeat(241)), 240).unwrap();
    assert_eq!(shrunk.chars().count(), 240);
    assert!(shrunk.ends_with("..."));
    assert_eq!(shrink_summary(Some("abc".to_string()), 0), None);
}
