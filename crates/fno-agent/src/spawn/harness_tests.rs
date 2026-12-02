use super::Harness;

#[test]
fn every_word_round_trips_and_unknown_words_keep_their_spelling() {
    for word in ["claude", "codex", "opencode", "agy", "gemini", "", "Claude"] {
        let harness = Harness::parse(word);
        assert_eq!(harness.as_str(), word);
        let wire = serde_json::to_string(&harness).unwrap();
        assert_eq!(wire, serde_json::to_string(word).unwrap());
        assert_eq!(serde_json::from_str::<Harness>(&wire).unwrap(), harness);
    }
    assert_eq!(Harness::parse("claude"), Harness::Claude);
    assert_ne!(Harness::parse("Claude"), Harness::Claude);
    assert_eq!(Harness::Other("claude".into()), Harness::Claude);
}
