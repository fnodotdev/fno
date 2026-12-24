use super::*;

#[test]
fn bare_words_wake_containing_does_not() {
    for word in WAKE_WORDS {
        assert!(is_wake_word(word), "{word} must wake");
        assert!(is_wake_word(&format!("  {word}\n")), "trimmed {word}");
        assert!(is_wake_word(&word.to_uppercase()), "case-folded {word}");
    }
    let mailed = |sender: &str| {
        format!("`@{sender} \u{b7} fmail-0badc0de1234`\ncontinue\nreply: fno mail reply --to fmail-0badc0de1234")
    };
    assert!(is_wake_word(&mailed("fno/watchdog")));
    assert!(!is_wake_word(&mailed("candor")), "a peer's mail is no wake");
    assert!(!is_wake_word("go fix the flake in ci"));
    assert!(!is_wake_word("good morning"));
    assert!(!is_wake_word("going to need a review"));
    assert!(!is_wake_word(""));
}

#[test]
fn manifest_facts_parse_the_real_shape() {
    let m = manifest_facts(
        "---\nfno_id: f-id-1\nsession_id: f-id-1\ninput: \"x-1\"\n\
             harness_session_id: 3afe9590-0496-4ee7-89be-cdc23dced8a2\n\
             graph_node_id: x-aaaa\nplan_path: /plans/p.md\n---\ntail",
    )
    .expect("parses");
    assert_eq!(m.session_id, "f-id-1");
    assert_eq!(
        m.harness_session_id.as_deref(),
        Some("3afe9590-0496-4ee7-89be-cdc23dced8a2")
    );
    assert_eq!(m.graph_node_id.as_deref(), Some("x-aaaa"));
    assert!(!m.closed);

    let legacy = manifest_facts("---\nfno_id: f-id-2\nstatus: COMPLETE\n---\n").unwrap();
    assert!(legacy.closed, "a terminal status means the run is closed");
    assert!(
        manifest_facts("not a manifest").is_none(),
        "no frontmatter, no facts"
    );
    assert!(
        manifest_facts("---\ninput: x\n---\n").is_none(),
        "no session id, no facts"
    );
    // init writes the literal string null for an unresolvable harness id.
    let null_sid = manifest_facts("---\nfno_id: f\nharness_session_id: null\n---\n").unwrap();
    assert_eq!(null_sid.harness_session_id, None);
}

#[test]
fn protocol_names_node_plan_and_the_turn_rules() {
    let t = render_protocol("x-aaaa", "x-aaaa", Some("/plans/p.md"));
    assert!(t.contains("x-aaaa"));
    assert!(t.contains("/plans/p.md"));
    assert!(t.contains("MISSION COMPLETE"));
    assert!(t.contains("<watching>"));
    assert!(t.contains("Do not re-init"));
    let t = render_protocol("x-1", "x-1", None);
    assert!(t.contains("no plan bound"));
}
