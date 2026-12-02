use super::*;

fn rule(toml_row: &str) -> Rule {
    parse_file(&format!("[[rule]]\n{toml_row}"))
        .unwrap()
        .rule
        .remove(0)
}

#[test]
fn a_rule_in_its_last_day_says_when_it_ends_and_how_to_renew() {
    let day = |d| chrono::NaiveDate::from_ymd_opt(2026, 11, d).unwrap();
    let r = rule("id = \"law-x\"\nlaw = \"d-1\"\ntext = \"tiers\"\naction = \"inform\"\nexpires = \"2026-11-04\"\n[rule.when]\nevents = [\"prompt\"]\n");
    let ev = Event {
        kind: "prompt".into(),
        ..Default::default()
    };
    let near = decide(std::slice::from_ref(&r), &ev, day(3));
    assert!(
        near.fires[0]
            .text
            .contains("ends 2026-11-04; renew: fno inbox decisions renew d-1 --until <date>"),
        "{}",
        near.fires[0].text
    );
    let far = decide(std::slice::from_ref(&r), &ev, day(1));
    assert_eq!(far.fires[0].text, "tiers");
}

#[test]
fn a_denying_rule_needs_a_tier0_trigger_and_a_block_class() {
    let r = rule("id = \"r1\"\naction = \"block\"\n[rule.when]\nretrieval = \"python edits\"\n");
    let problems = r.problems();
    assert!(
        problems
            .iter()
            .any(|p| p.starts_with("r1: ") && p.contains("tier-0 trigger")),
        "{problems:?}"
    );
    let r = rule(
        "id = \"r2\"\naction = \"block\"\nclass = \"next-turn\"\n[rule.when]\ntools = [\"Edit\"]\n",
    );
    assert!(r
        .problems()
        .iter()
        .any(|p| p.contains("does not fit class")));
    // A tier-2 rule may deny at a door, where the call is off the hot path.
    let r = rule("id = \"r3\"\naction = \"block\"\n[rule.when]\nevents = [\"door:merge\"]\nclassifier = \"does the PR break a freeze?\"\n");
    assert!(r.problems().is_empty(), "{:?}", r.problems());
    let r = rule("id = \"r4\"\naction = \"warn\"\nexpires = \"until x closes\"\nscope = \"project:fno\"\n[rule.when]\npaths = [\"a\"]\n");
    assert!(r.problems().is_empty(), "{:?}", r.problems());
    let r = rule("id = \"r5\"\naction = \"warn\"\nexpires = \"soon\"\n");
    assert_eq!(
        r.problems().len(),
        2,
        "bad expires and no trigger: {:?}",
        r.problems()
    );
}

#[test]
fn tier0_match_reads_every_set_field_as_a_glob() {
    let r = rule("id = \"py\"\naction = \"block\"\n[rule.when]\nevents = [\"pre-tool\"]\ntools = [\"Edit\", \"Write\"]\npaths = [\"cli/src/fno/*.py\"]\n");
    let mut ev = Event {
        kind: "pre-tool".into(),
        tool: Some("Edit".into()),
        paths: vec!["cli/src/fno/backlog/law.py".into()],
        ..Event::default()
    };
    assert!(matches(&r, &ev));
    ev.paths = vec!["crates/fno-agent/src/backlog/rules.rs".into()];
    assert!(!matches(&r, &ev), "a Rust path is outside the glob");
    ev.paths = vec!["cli/src/fno/law.py".into()];
    ev.tool = Some("Read".into());
    assert!(!matches(&r, &ev), "a Read is not an Edit");
    ev.tool = None;
    assert!(!matches(&r, &ev), "a set field needs a value");
}

fn day() -> chrono::NaiveDate {
    chrono::NaiveDate::from_ymd_opt(2026, 10, 28).unwrap()
}

#[test]
fn decide_answers_the_strongest_fire_and_names_it() {
    let rules = vec![
            rule("id = \"tag-freeze\"\naction = \"block\"\nwhy = \"release is frozen\"\n[rule.when]\nevents = [\"pre-tool\"]\ncommands = [\"git tag v*\"]\n"),
            rule("id = \"bp\"\naction = \"inform\"\n[rule.when]\nskills = [\"fno:blueprint\"]\n"),
            rule("id = \"old\"\naction = \"block\"\nexpires = \"2026-01-01\"\n[rule.when]\ncommands = [\"git tag*\"]\n"),
        ];
    let mut ev = Event {
        kind: "pre-tool".into(),
        tool: Some("Bash".into()),
        command: Some("git tag v0.5.0".into()),
        ..Event::default()
    };
    let scoped = rule("id = \"fnh-only\"\naction = \"warn\"\nscope = \"project:fnh\"\n[rule.when]\ncommands = [\"git tag*\"]\n");
    assert_eq!(
        decide(std::slice::from_ref(&scoped), &ev, day()).verdict,
        "warn",
        "an unresolved project fails open"
    );
    ev.project = Some("fno".into());
    assert_eq!(decide(&[scoped], &ev, day()).verdict, "allow");
    let d = decide(&rules, &ev, day());
    assert_eq!(d.verdict, "block");
    let ids: Vec<&str> = d.fires.iter().map(|f| f.rule.as_str()).collect();
    assert_eq!(ids, ["tag-freeze"], "an expired rule never fires");
    assert_eq!(d.reasons, ["tag-freeze: release is frozen"]);
    let skill = Event {
        kind: "skill".into(),
        skill: Some("fno:blueprint".into()),
        ..Event::default()
    };
    assert_eq!(decide(&rules, &skill, day()).verdict, "inject");
    let ack =
        rule("id = \"ack\"\naction = \"require-ack\"\n[rule.when]\nevents = [\"plan-start\"]\n");
    let mut ev = Event {
        kind: "plan-start".into(),
        ..Event::default()
    };
    assert_eq!(
        decide(std::slice::from_ref(&ack), &ev, day()).verdict,
        "block"
    );
    ev.acks = vec!["ack".into()];
    assert_eq!(decide(&[ack], &ev, day()).verdict, "inject");
}

#[test]
fn explain_agrees_with_decide_and_names_the_failed_filter() {
    let rules = vec![
            rule("id = \"hit\"\naction = \"warn\"\n[rule.when]\ntools = [\"Edit\"]\npaths = [\"cli/src/*.py\"]\n"),
            rule("id = \"miss\"\naction = \"warn\"\n[rule.when]\ntools = [\"Bash\"]\n"),
            rule("id = \"old\"\naction = \"warn\"\nexpires = \"2026-01-01\"\n[rule.when]\ntools = [\"Edit\"]\n"),
            rule("id = \"elsewhere\"\naction = \"warn\"\nscope = \"node:x-1\"\n[rule.when]\ntools = [\"Edit\"]\n"),
        ];
    let ev = Event {
        kind: "pre-tool".into(),
        tool: Some("Edit".into()),
        paths: vec!["cli/src/law.py".into()],
        ..Event::default()
    };
    let why = explain(&rules, &ev, day());
    let got: Vec<(&str, &str)> = why.iter().map(|e| (e.rule.as_str(), e.status)).collect();
    assert_eq!(
        got,
        [
            ("hit", "applies"),
            ("miss", "unmatched"),
            ("old", "expired"),
            ("elsewhere", "out-of-scope")
        ]
    );
    let fired: Vec<String> = decide(&rules, &ev, day())
        .fires
        .into_iter()
        .map(|f| f.rule)
        .collect();
    assert_eq!(fired, ["hit"], "applies is exactly what decide fires");
    let failed = why[1].clauses.iter().find(|c| !c.held).unwrap();
    assert_eq!(
        (failed.field, failed.saw.as_deref()),
        ("tools", Some("Edit"))
    );
    let paths = why[0].clauses.iter().find(|c| c.field == "paths").unwrap();
    assert_eq!(paths.saw.as_deref(), Some("cli/src/law.py"));
}

#[test]
fn a_ranked_match_never_refuses_a_tool() {
    // problems() refuses this row; decide() must still hold if one slips by.
    let mut r = rule("id = \"t1\"\naction = \"inform\"\n[rule.when]\nevents = [\"prompt\"]\nretrieval = \"release tag freeze version bump\"\n");
    r.action = "block".into();
    let ev = Event {
        kind: "prompt".into(),
        text: Some("cut the release tag for the version bump".into()),
        ..Event::default()
    };
    let mut rules = vec![r];
    for (i, text) in [
        "graph store writes",
        "mail send raw",
        "spawn model tier",
        "worktree prune",
    ]
    .iter()
    .enumerate()
    {
        rules.push(rule(&format!("id = \"other{i}\"\naction = \"inform\"\n[rule.when]\nevents = [\"prompt\"]\nretrieval = \"{text}\"\n")));
    }
    let d = decide(&rules, &ev, day());
    assert_eq!(d.verdict, "warn", "{d:?}");
    assert_eq!(d.fires.len(), 1, "unrelated rules stay under the floor");
    assert_eq!(d.fires[0].action, "warn");
    assert_eq!(d.fires[0].tier, 1);
}

#[test]
fn bm25_ranks_the_rare_term_first() {
    let docs = vec![
        (
            "a".to_owned(),
            "merge the pull request when review passes".to_owned(),
        ),
        (
            "b".to_owned(),
            "merge freeze holds every release merge".to_owned(),
        ),
        (
            "c".to_owned(),
            "review the pull request before merge".to_owned(),
        ),
    ];
    let ranked = bm25_rank(&docs, "may I merge during the freeze", 3);
    assert_eq!(ranked[0].0, "b", "{ranked:?}");
    assert!(bm25_rank(&docs, "unrelated words", 3).is_empty());
}
