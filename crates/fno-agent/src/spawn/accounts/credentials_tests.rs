use super::*;

#[test]
fn the_scrub_tail_is_the_model_key_list() {
    assert_eq!(
        &SCRUB_AUTH_VARS[5..],
        &crate::model_env_scrub::MODEL_ENV_KEYS[..]
    );
}
