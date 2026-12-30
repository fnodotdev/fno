use super::*;

#[test]
fn message_cap_refusal_names_the_enforced_number() {
    // 81 masked words in one sentence: rule 1 (25-word sentence cap) and
    // rule 7 (80-word message cap) both fire.
    let body = "word ".repeat(81);
    let violations = check(&body, "mail", None);
    assert_eq!(violations.len(), 2);
    let cap = violations.iter().find(|v| v.rule == 7).expect("rule 7");
    assert!(
        cap.detail.contains("The cap is 80 words."),
        "{}",
        cap.detail
    );
    let none = check(&"word ".repeat(80), "mail", None);
    assert!(none.iter().all(|v| v.rule != 7));
}

#[test]
fn glue_rule_fires_on_specimens_and_spares_controls() {
    let glue = |body: &str| {
        check(body, "mail", None)
            .iter()
            .filter(|v| v.rule == 9)
            .count()
    };
    for token in [
        "Staticprogress",
        "underhold",
        "readyplan",
        "requiredgate",
        "Oldbuild",
        "PIDs76751",
        "same9dflogicalID",
        "twentyone",
    ] {
        assert!(
            glue(&format!("{token} proves the gate here.\n")) > 0,
            "{token} must fire"
        );
    }
    for body in [
        "understand the workaround before you judge it.\n",
        "the workflow ships on github today.\n",
        "base64 and sha256 and utf8 and k8s all pass.\n",
        "backfilled and conflicting and withheld work.\n",
        "merged at deadbeef123 without drama.\n",
        "well-formed ids and PR 3430 both moved.\n",
        "the `Staticprogress` token is quoted, so it passes.\n",
        "ownership of the footnote moved meanwhile.\n",
        "handle this beforehand and report alongside.\n",
        "the bottleneck bookkeeping aftermath is concurrent.\n",
        "rebasing broke the basename matchers again.\n",
        "the appended note drifted from the source.\n",
    ] {
        assert_eq!(glue(body), 0, "must stay clean: {body:?}");
    }
    // A junk run of one repeated character cannot split: the list holds
    // no tiling entries.
    let runs = "x".repeat(600);
    assert_eq!(
        check(&runs, "mail", None)
            .iter()
            .filter(|v| v.rule == 9)
            .count(),
        0
    );
    // The rule rides the capped surfaces with the word cap.
    let pr = check("Staticprogress proves the gate here.\n", "pr-body", None);
    assert!(pr.iter().all(|v| v.rule != 9));
    assert!(check("Staticprogress proves it here.\n", "encounter", None)
        .iter()
        .any(|v| v.rule == 9));
}

#[test]
fn wording_rule_fires_bare_and_spares_a_quoted_mention() {
    let wording = |body: &str| {
        check(body, "mail", None)
            .iter()
            .filter(|v| v.rule == 13)
            .count()
    };
    // A bare use fires, and the plural rides the same set.
    assert!(wording("run the verb from the menu.\n") > 0); // verb-wording: allow (test input)
    assert!(wording("the verbs list is retired.\n") > 0); // verb-wording: allow (test input)
                                                          // A quoted mention is a mention, not a use: the mask blanks the span
                                                          // before any rule reads it.
    assert_eq!(
        wording("the \"verb\" wording names the word, so it passes.\n"), // verb-wording: allow (test input)
        0
    );
    // A single-quoted key is spared, as the CI gate spares it.
    assert_eq!(
        wording("the 'verb' key names the word, so it passes.\n"), // verb-wording: allow (test input)
        0
    );
    // The rule rides every surface, not just mail.
    assert!(
        check("run the verb from the menu.\n", "pr-body", None) // verb-wording: allow (test input)
            .iter()
            .any(|v| v.rule == 13)
    );
}

#[test]
fn rule_10_flags_a_numbered_hash_written_bare_and_passes_the_pair_form() {
    let held: std::collections::HashMap<String, String> =
        [("x-aaaa".to_string(), "x-5555".to_string())]
            .into_iter()
            .collect();
    let v = check_with_numbers("It ships in Fixes x-aaaa.\n", "pr-body", None, &held);
    assert!(v.iter().any(|x| x.rule == 10), "bare numbered hash: {v:?}");
    let v = check_with_numbers("It ships as x-5555 (x-aaaa).\n", "pr-body", None, &held);
    assert!(
        v.is_empty(),
        "pair form and unnumbered tokens stay clean: {v:?}"
    );
    // A Retarget closure line holds three bare tokens, so the hash form
    // stays clean there. A ruling id in the approval slot reads the same.
    let held: std::collections::HashMap<String, String> = [
        ("x-aaaa".to_string(), "x-5555".to_string()),
        ("d-1a2b3c4d".to_string(), "D142".to_string()),
    ]
    .into_iter()
    .collect();
    let v = check_with_numbers(
        "Fixes x-5555 (x-aaaa)\n\nRetarget x-aaaa x-bbbb d-1a2b3c4d\n",
        "pr-body",
        None,
        &held,
    );
    assert!(v.is_empty(), "a Retarget line stays clean: {v:?}");
    // Prose that only starts with the word keeps the rule, and so does a
    // line of more than three tokens.
    for prose in [
        "Retargeted to x-aaaa by the lead.\n",
        "Retarget x-aaaa over to x-bbbb by request.\n",
    ] {
        let v = check_with_numbers(prose, "pr-body", None, &held);
        assert!(v.iter().any(|x| x.rule == 10), "prose keeps rule 10: {v:?}");
    }
}

#[test]
fn rule_12_fires_on_a_cannot_claim_that_names_no_route() {
    let fired = |body: &str| {
        check(body, "mail", None)
            .iter()
            .find(|v| v.rule == 12)
            .map(|v| v.detail.to_string())
    };
    for body in [
        "I cannot merge the PR today.\n",
        "Not possible to touch the store from here.\n",
        "Upgrading the lockfile is unable to complete.\n",
    ] {
        let detail = fired(body).unwrap_or_else(|| panic!("no rule 12 for {body:?}"));
        assert!(detail.contains("route"), "{detail}");
    }
    // A body with no cannot claim never trips the rule.
    assert!(fired("The merge landed green at noon.\n").is_none());
}

#[test]
fn rule_12_clears_when_the_claim_names_its_routes() {
    let rule12 = |body: &str| {
        check(body, "mail", None)
            .iter()
            .filter(|v| v.rule == 12)
            .count()
    };
    // Route language anywhere in the body clears every sentence.
    assert_eq!(
        rule12("Cannot merge. Tried the gate, then the REST read.\n"),
        0
    );
    // The tool fact that refused is route language too.
    assert_eq!(
        rule12("Cannot read the PR because that API is rate-limited right now.\n"),
        0
    );
    // The honest tool-fact phrasing clears the rule in any inflection.
    assert_eq!(
        rule12("Cannot spawn: the gate refuses new workers now.\n"),
        0
    );
    // A negated marker is not a claim.
    assert_eq!(rule12("It is not impossible to finish this today.\n"), 0);
    // The negation guard reads bytes that can sit inside a multibyte
    // char; the guard must slice on char boundaries only.
    assert_eq!(rule12("文語 cannot merge this today.\n"), 1);
    // Quoted tool output is masked before the rule reads.
    assert_eq!(
        rule12("The log says \"error: cannot read file\" at line 3.\n"),
        0
    );
    // Encounter evidence quotes refusals as data; the rule never runs there.
    assert_eq!(
        check("I cannot merge the PR today.\n", "encounter", None)
            .iter()
            .filter(|v| v.rule == 12)
            .count(),
        0
    );
}

#[test]
fn the_stop_gate_detector_reads_the_same_rule_through_the_mask() {
    assert!(has_unrouted_cannot_claim(
        "Blocked. Cannot reach the graph store.\n"
    ));
    assert!(!has_unrouted_cannot_claim(
        "Cannot reach the store: tried the socket, then the reader.\n"
    ));
    // A fenced log quoting a cannot-shaped line is not a claim.
    assert!(!has_unrouted_cannot_claim(
        "```\nerror: cannot read file\n```\nThe build finished green.\n"
    ));
    // A worker name that ends in the marker is a name, not a claim.
    assert!(!has_unrouted_cannot_claim(
        "Worker t-spawn-promote-cannot finished the node.\n"
    ));
    assert!(has_unrouted_cannot_claim(
        "Worker t-spawn-promote-cannot is idle. Cannot reach it.\n"
    ));
}

#[test]
fn markdown_scope_matches_the_docs_gate_definition() {
    // The diff arm read bare `.md` only, so a committed `.mdx` change read
    // as zero changed files and the gate passed silently.
    // The predicate is the docs gate's definition, so `.mdx` counts and
    // everything else stays out.
    for rel in [
        "README.md",
        "docs/guide.mdx",
        "fno-sh-docs/reference/cost.mdx",
    ] {
        assert!(is_markdown_rel(rel), "{rel} is markdown");
    }
    for rel in ["src/main.rs", "notes.mdx.bak", "image.md.png", "md", "a.MD"] {
        assert!(!is_markdown_rel(rel), "{rel} is not markdown");
    }
}

#[test]
fn dirty_markdown_parser_keeps_modified_untracked_and_renamed_paths() {
    // Porcelain v1 is `XY <path>`; a rename carries `old -> new` and the
    // NEW path is what the worktree holds. Untracked (`??`) counts: a
    // mid-draft file is exactly the input the zero receipt must refuse to
    // skip. Non-markdown paths drop.
    let raw = " M docs/guide.md\n?? notes.mdx\nR  old-name.mdx -> new-name.mdx\nA  added.md\n M src/lib.rs\n?? assets/shot.png\n";
    assert_eq!(
        dirty_markdown_from_porcelain(raw),
        vec!["docs/guide.md", "notes.mdx", "new-name.mdx", "added.md"]
    );
    assert!(dirty_markdown_from_porcelain("").is_empty());
    // A path with an embedded arrow splits at the last one, so the new path
    // survives.
    let arrowed = "R  weird ->old.md -> real.mdx\n";
    assert_eq!(dirty_markdown_from_porcelain(arrowed), vec!["real.mdx"]);
    // git C-quotes a name holding a double quote or a control byte even with
    // core.quotePath=false; the decode lands the path in the dirty list, so
    // the guard cannot pass 0/0 on exactly the names it most needs to name.
    let quoted = " M \"quoted \\\"name\\\".md\"\n?? \"odd\\177name.md\"\n";
    assert_eq!(
        dirty_markdown_from_porcelain(quoted),
        vec!["quoted \"name\".md", "odd\u{7f}name.md"]
    );
    // The guard pins --untracked-files=all because the default collapses a
    // fully untracked directory to `?? dir/`: a path with no markdown
    // suffix, which the parser drops, hiding a draft behind a false clean.
    // With the flag the same draft lists per file and is refused.
    let collapsed = "?? newdir/\n";
    assert!(dirty_markdown_from_porcelain(collapsed).is_empty());
    let per_file = "?? newdir/draft.mdx\n";
    assert_eq!(
        dirty_markdown_from_porcelain(per_file),
        vec!["newdir/draft.mdx"]
    );
}

/// The package ships only the protected words that can change an answer.
/// A `style_words.txt` edit can make another word split, or stop one.
#[test]
fn the_shipped_protection_tier_answers_as_the_whole_one() {
    let whole = include_str!("../../tests/fixtures/style_protect.txt");
    let dict = dictionary();
    let needed: BTreeSet<&str> = whole
        .split_whitespace()
        .filter(|word| glued_parts(word, dict).is_some())
        .collect();
    let add: Vec<_> = needed.difference(protection()).collect();
    let drop: Vec<_> = protection().difference(&needed).collect();
    assert!(
        add.is_empty() && drop.is_empty(),
        "edit src/backlog/style_protect_split.txt. Add {add:?}. Drop {drop:?}."
    );
    let flagged = check_glue(whole);
    assert!(flagged.is_empty(), "{:?}", flagged.first());
}
