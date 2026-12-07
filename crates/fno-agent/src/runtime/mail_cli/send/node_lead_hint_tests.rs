use super::resolve::node_lead_hint_line;

#[test]
fn hint_names_the_lead_and_the_retry() {
    let line = node_lead_hint_line("8e0f05fb", "fb-4908", "sess-lead", "fno-books");
    assert!(line.contains("fb-4908"), "{line}");
    assert!(line.contains("'8e0f05fb'"), "{line}");
    assert!(line.contains("lead of fno-books is sess-lead"), "{line}");
    assert!(line.ends_with("fno agent mail send sess-lead"), "{line}");
}
