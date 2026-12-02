use super::*;

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn old_prefix_fills_only_an_absent_new_name() {
    let got = renames(&pairs(&[
        ("FNO_AGENTS_HOME", "/old"),
        ("FNO_AGENTS_BIN", "/old/bin"),
        ("FNO_AGENT_BIN", "/new/bin"),
        ("FNO_AGENT_SELF", "w"),
    ]));
    assert_eq!(got, pairs(&[("FNO_AGENT_HOME", "/old")]));
}
