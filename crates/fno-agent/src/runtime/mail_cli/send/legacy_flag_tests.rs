use super::parse_args;

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

#[test]
fn the_retired_king_spellings_read_as_their_lead_names() {
    let old = parse_args(&argv(&["--to-king", "fno", "hello"])).unwrap();
    let new = parse_args(&argv(&["--to-lead", "fno", "hello"])).unwrap();
    assert_eq!(old.to_lead.as_deref(), Some("fno"));
    assert_eq!(old.to_lead, new.to_lead);

    assert_eq!(crate::loopcheck::canonical_driver("king"), "lead");
    assert_eq!(crate::loopcheck::canonical_driver("target"), "target");
}
