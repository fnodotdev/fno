use super::*;

#[test]
fn render_matches_the_python_report() {
    let one = Finding::new("a", "tainted-slot", "x \"q\" \u{e9}".to_string());
    assert_eq!(render(&[], false), "providers doctor: no problems found.");
    assert_eq!(render(&[], true), "[]");
    assert_eq!(
        render(&[one.clone()], false),
        "a: tainted-slot: x \"q\" \u{e9}\n\n1 problem found."
    );
    assert_eq!(
        render(&[one.clone(), one.clone()], false).lines().last(),
        Some("2 problems found.")
    );
    assert_eq!(
        render(&[one], true),
        format!(
            r#"[{{"record": "a", "problem": "tainted-slot", "detail": "x \"q\" {}u00e9"}}]"#,
            '\\'
        )
    );
}
