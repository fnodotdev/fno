use super::*;
use serde_json::json;

#[test]
fn the_vocabulary_refuses_an_unknown_value_and_names_the_allowed_ones() {
    for ok in [
        "audience:user",
        "area:mail",
        "harness:codex",
        "release:0.4.8",
        "release:0.5.0rc1",
        "topic:rust-idiom",
        "main-repair",
    ] {
        assert_eq!(check(ok), Ok(()), "{ok}");
    }
    let err = check("audience:everyone").unwrap_err().0;
    assert!(
        err.contains("allowed: user, contributor, internal"),
        "{err}"
    );
    assert!(check("area:nowhere").unwrap_err().0.contains("mux"));
    assert!(check("colour:red")
        .unwrap_err()
        .0
        .contains("unknown tag facet"));
    assert!(check("release:next").is_err());
    assert!(check("topic:two.words").is_err());
}

#[test]
fn the_classifier_stamps_high_only_on_a_clear_lead_and_never_over_a_human_tag() {
    let mux = json!({"title": "mux pane keeper loses the portal on restart", "project": "fno"});
    let shape = |e: &Value| -> Vec<(String, Confidence)> {
        classify(e)
            .into_iter()
            .map(|g| (g.tag, g.confidence))
            .collect()
    };
    let high = |tag: &str| (tag.to_string(), Confidence::High);
    assert_eq!(shape(&mux), [high("area:mux"), high("audience:user")]);

    let flaky = json!({"title": "flaky shard rerun in ci", "project": "fno"});
    assert_eq!(
        shape(&flaky),
        [high("area:ci"), high("audience:contributor")]
    );

    let vague = json!({"title": "make the thing better", "project": "etl"});
    assert!(classify(&vague)
        .iter()
        .all(|g| g.confidence == Confidence::Low));

    let tagged = json!({"title": "mux pane", "tags": ["area:mail", "audience:internal"]});
    assert!(classify(&tagged).is_empty());
}
