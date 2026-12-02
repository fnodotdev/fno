use super::*;
use crate::claims::EnvVarGuard;

/// A spent control window refuses naming the cap, the body word count,
/// and the way out. Withdrawing the charged message frees the window
/// for its retry.
#[test]
fn a_withdrawn_control_send_frees_its_words_and_the_refusal_names_the_way_out() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let scratch = tempfile::tempdir().unwrap();
    let _bus = EnvVarGuard::set("FNO_BUS_DIR", scratch.path().to_str().unwrap());
    let body = format!("control: {}", style_clean_body(45));
    assert!(matches!(
        reserve_send_budget("a", "b", &body, "msg-A"),
        Ok(Some(_))
    ));
    let Err((refusal, 1)) = reserve_send_budget("a", "b", &body, "msg-R") else {
        panic!("a second 46-word control send must overrun the 60-word window");
    };
    assert!(refusal.contains("running 46 + 46 over cap 60"), "{refusal}");
    assert!(refusal.contains("drop the control: prefix"), "{refusal}");
    assert_eq!(release_budget_by_id("msg-A"), 1);
    assert_eq!(release_budget_by_id("msg-A"), 0);
    assert!(matches!(
        reserve_send_budget("a", "b", &body, "msg-R"),
        Ok(Some(_))
    ));
}

fn style_clean_body(n_words: usize) -> String {
    let words: Vec<String> = (0..n_words).map(|i| format!("w{i}")).collect();
    words
        .chunks(5)
        .map(|chunk| format!("{}.", chunk.join(" ")))
        .collect::<Vec<_>>()
        .join(" ")
}
