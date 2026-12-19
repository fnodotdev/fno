use super::key;

/// Every top-level key a derivation reads is one the model consumes or
/// one it carries verbatim by name. A misspelled constant fails here.
#[test]
fn row_keys_stay_inside_the_model_vocabulary() {
    let carried_verbatim = [key::CLAIMED_AT, key::PARENTED_AT, key::WAVES_DECLARED];
    for name in [
        key::ID,
        key::SLUG,
        key::TITLE,
        key::STATUS,
        key::PARENT,
        key::BLOCKED_BY,
        key::COMPLETED_AT,
        key::SUPERSEDED_BY,
        key::SUPERSESSION,
        key::DEFERRED_AT,
        key::DEFERRED_KIND,
        key::REOPENED_AT,
        key::LOCKED_BY,
        key::LOCKED_AT,
        key::SESSION_ID,
        key::PR_NUMBER,
        key::ADDITIONAL_PRS,
        key::PLAN_PATH,
        key::CREATED_AT,
        key::SESSIONS,
        key::DETAILS,
        key::TYPE,
        key::CWD,
        key::VISION_PATH,
        key::PR_URL,
        key::MERGE_STATUS,
    ] {
        assert!(
            crate::backlog::model::is_known_key(name),
            "{name} is not a key Node::from_json consumes"
        );
    }
    for name in carried_verbatim {
        assert!(!crate::backlog::model::is_known_key(name), "{name}");
    }
}
