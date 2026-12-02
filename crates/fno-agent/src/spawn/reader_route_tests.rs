use super::*;
use std::collections::BTreeMap;

fn table(rows: &[(&str, &str)]) -> impl Fn(&[&str]) -> Option<String> {
    let map: BTreeMap<String, String> = rows
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    move |keys: &[&str]| map.get(&keys.join(".")).cloned()
}

#[test]
fn stage_table_picks_harness_and_model_with_legacy_and_defaults_fallbacks() {
    // Nothing set: claude with the reader's own pick.
    let (r, note) = resolve_with(&table(&[]), "question-judge", None, "sonnet");
    assert_eq!(r, ReaderRoute::pinned("claude", "sonnet"));
    assert!(note.is_none());

    // An opencode-first user: the setup default carries the reader, which
    // runs that harness's own default model, never claude's pick.
    let (r, _) = resolve_with(
        &table(&[("agents.defaults.provider", "OpenCode")]),
        "question-judge",
        None,
        "sonnet",
    );
    assert_eq!((r.harness.as_str(), r.model), ("opencode", None));

    // The profile wins; a defaults model for another harness never rides.
    let (r, _) = resolve_with(
        &table(&[
            ("agents.defaults.provider", "claude"),
            ("agents.defaults.model", "opus"),
            ("agents.profiles.question-judge.provider", "codex"),
        ]),
        "question-judge",
        None,
        "sonnet",
    );
    assert_eq!((r.harness.as_str(), r.model), ("codex", None));

    // The retired key reads beneath the profile model and names the new key.
    let legacy = || {
        Some(Legacy {
            keys: &["questions", "judge", "model"],
        })
    };
    let (r, note) = resolve_with(
        &table(&[("questions.judge.model", "haiku")]),
        "question-judge",
        legacy(),
        "sonnet",
    );
    assert_eq!(r.model.as_deref(), Some("haiku"));
    assert!(note
        .unwrap()
        .contains("agents.profiles.question-judge.model"));
    let (r, _) = resolve_with(
        &table(&[
            ("questions.judge.model", "haiku"),
            ("agents.profiles.question-judge.model", "opus"),
        ]),
        "question-judge",
        legacy(),
        "sonnet",
    );
    assert_eq!(r.model.as_deref(), Some("opus"));

    // A route owns the model.
    let (r, _) = resolve_with(
        &table(&[("agents.profiles.pr-steward.route", "zai/glm-5.3")]),
        "pr-steward",
        None,
        "sonnet",
    );
    assert_eq!((r.route.as_deref(), r.model), (Some("zai/glm-5.3"), None));
}

#[test]
fn reader_argv_carries_the_routed_harness_and_its_own_reader_form() {
    let split = |argv: Vec<String>| {
        let at = argv.iter().position(|t| t == "--").unwrap();
        let head: Vec<String> = argv.iter().take(at).cloned().collect();
        let tail: Vec<String> = argv.into_iter().skip(at + 1).collect();
        (head, tail)
    };
    let (head, tail) = split(reader_argv(
        "question-judge",
        "grade this",
        Path::new("/tmp"),
        60,
        &ReaderRoute::pinned("opencode", "zai/glm-5.3"),
        &[],
    ));
    assert!(head.windows(2).any(|w| w == ["--harness", "opencode"]));
    assert_eq!(head.last().map(String::as_str), Some("grade this"));
    assert_eq!(tail, ["--model", "zai/glm-5.3"]);

    // claude keeps its tool-less form, read off its capability row.
    let (_, tail) = split(reader_argv(
        "pr-steward",
        "read",
        Path::new("/tmp"),
        60,
        &ReaderRoute::pinned("claude", "sonnet"),
        &[],
    ));
    assert!(tail.starts_with(&["--model".to_string(), "sonnet".to_string()]));
    assert!(tail.iter().any(|t| t == "--strict-mcp-config"));
}

#[test]
fn the_tools_form_carries_the_grant_and_an_unmeasured_row_refuses() {
    let split = |argv: Vec<String>| {
        let at = argv.iter().position(|t| t == "--").unwrap();
        let head: Vec<String> = argv.iter().take(at).cloned().collect();
        let tail: Vec<String> = argv.into_iter().skip(at + 1).collect();
        (head, tail)
    };
    let (head, tail) = split(
        reader_tools_argv(
            "golden-drafter",
            "draft this",
            Path::new("/tmp"),
            60,
            &ReaderRoute::pinned("claude", "sonnet"),
            &[],
        )
        .unwrap(),
    );
    assert!(head.windows(2).any(|w| w == ["--harness", "claude"]));
    assert_eq!(head.last().map(String::as_str), Some("draft this"));
    assert!(tail.starts_with(&["--model".to_string(), "sonnet".to_string()]));
    // The row's read-tools grant rides whole: the tools pair and the
    // allowlist pair, not the tool-less empty `--tools ""` form.
    let at = tail.iter().position(|t| t == "--tools").unwrap();
    assert_eq!(tail.get(at + 1), Some(&"Read,Grep,Glob".to_string()));
    assert!(tail
        .windows(2)
        .any(|w| w == ["--allowedTools", "Read,Grep,Glob"]));

    // A harness with no measured tool-bearing form refuses by name
    // instead of running a reader that cannot read.
    let err = reader_tools_argv(
        "golden-drafter",
        "draft this",
        Path::new("/tmp"),
        60,
        &ReaderRoute::pinned("codex", ""),
        &[],
    )
    .unwrap_err();
    let text = err.to_string();
    assert!(text.contains("codex"), "{text}");
    assert!(text.contains("reader_tools_args"), "{text}");
}
