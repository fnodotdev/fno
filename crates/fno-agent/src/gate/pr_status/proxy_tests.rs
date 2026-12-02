use super::*;

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|s| s.to_string()).collect()
}

/// The door is asked only for a draft intent: `pr create --draft` and
/// both `pr ready --draft` forms. Everything else - including other
/// --draft bearers like `pr edit` - delegates with no door call and no
/// stderr line, so ordinary gh reads never pay the graph read.
#[test]
fn the_draft_door_is_asked_only_for_a_draft_intent() {
    let draft = |words: &[&str]| is_draft_intent(&argv(words));
    assert!(draft(&["pr", "create", "--draft"]));
    assert!(draft(&["pr", "ready", "--draft"]));
    assert!(draft(&["pr", "ready", "5", "--draft"]));
    assert!(draft(&["-R", "o/r", "pr", "create", "--draft"]));
    assert!(!draft(&["pr", "create", "t"]));
    assert!(!draft(&["pr", "ready", "5"]));
    assert!(!draft(&["pr", "edit", "5", "--draft"]));
    assert!(!draft(&["api", "repos/o/r"]));
    assert!(!draft(&["pr", "view", "5"]));
}
