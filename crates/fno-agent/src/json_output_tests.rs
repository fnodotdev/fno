use super::*;

fn v(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn requested_stops_at_payload_boundary() {
    assert!(!requested(&v(&["--argv", "-J"])));
    assert!(!requested(&v(&["--", "-J"])));
    assert!(!requested(&v(&["--scope", "s"])));
}

#[test]
fn is_flag_accepts_only_exact_spellings() {
    assert!(is_flag("--json"));
    assert!(is_flag("-J"));
    assert!(!is_flag("--JSON"));
    assert!(!is_flag("-j"));
    assert!(!is_flag("--json=1"));
}
