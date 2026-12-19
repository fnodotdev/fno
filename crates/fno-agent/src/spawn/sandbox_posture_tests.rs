use super::sandbox_flag;

#[test]
fn bounded_without_provider_falls_back_never_prompting() {
    let fb = sandbox_flag(false, Some(false));
    assert_eq!(fb, vec!["--approval-mode".to_string(), "yolo".to_string()]);
    // the fallback NEVER emits a prompting mode
    assert!(!fb.iter().any(|t| t == "default" || t == "auto_edit"));
    assert!(!fb.contains(&"--sandbox".to_string()));
}
