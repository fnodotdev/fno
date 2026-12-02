use super::*;

#[test]
fn seed_phase_reads_both_sigils_and_the_table() {
    assert_eq!(seed_phase("$fno:review high --comment"), Some("review"));
    assert_eq!(seed_phase("/fno:review x"), Some("review"));
    assert_eq!(seed_phase("/code-review this diff"), Some("review"));
    assert_eq!(seed_phase("/review x-1"), Some("review"));
    assert_eq!(seed_phase("/fno:target x-1"), Some("execute"));
    assert_eq!(seed_phase("  /fno:think why"), Some("think"));
}

#[test]
fn prose_paths_and_unmapped_commands_name_no_phase() {
    assert_eq!(seed_phase("review the diff"), None);
    assert_eq!(seed_phase("/Users/x/review"), None);
    assert_eq!(seed_phase("/fno:triage deep"), None);
    assert_eq!(seed_phase(""), None);
    assert_eq!(
        params_seed(&serde_json::json!({"message": "/fno:review high"})),
        Some("/fno:review high".to_string())
    );
    assert_eq!(params_seed(&serde_json::json!({})), None);
}
