use super::*;

fn paths(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

#[test]
fn docs_pr_ref_names_the_url_repo_the_hash_ref_and_the_bare_pr() {
    // AC2-HP: the slug canonicalizes against the rename aliases, so a
    // token written under the repo's old name returns the canonical
    // repo. The hash ref, the full url, the comma annotation and
    // PR <n> all name a PR. AC2-EDGE: the reasoned none, the bare none,
    // a file path and no line name none.
    let dir = tempfile::tempdir().unwrap();
    let fno = dir.path().join(".fno");
    std::fs::create_dir_all(&fno).unwrap();
    std::fs::write(
        fno.join("config.toml"),
        "[repo_aliases]\n\"fnodotdev/fno-web\" = \"footnote-sh/fno-web\"\n",
    )
    .unwrap();
    let cwd = Some(dir.path());
    assert_eq!(
        docs_pr_ref("Docs: fnodotdev/fno-web#244", cwd),
        Some((Some("footnote-sh/fno-web".to_string()), 244))
    );
    assert_eq!(
        docs_pr_ref("Docs: https://github.com/fnodotdev/fno-web/pull/9", cwd),
        Some((Some("footnote-sh/fno-web".to_string()), 9))
    );
    // A token under the canonical name passes through, and a slug with
    // no alias row keeps its verbatim lowercased form.
    assert_eq!(
        docs_pr_ref("Docs: fno-web#45", cwd),
        Some((Some("fno-web".to_string()), 45))
    );
    assert_eq!(
        docs_pr_ref(
            "Docs: fnodotdev/fno-web#244 docs/guides/manage-backlog.next.mdx",
            cwd
        ),
        Some((Some("footnote-sh/fno-web".to_string()), 244))
    );
    assert_eq!(
        docs_pr_ref("Docs: fno-web#244, merged", cwd),
        Some((Some("fno-web".to_string()), 244))
    );
    assert_eq!(docs_pr_ref("Docs: PR 45", cwd), Some((None, 45)));
    assert_eq!(
        docs_pr_ref("Docs: `fno-web#45`", cwd),
        Some((Some("fno-web".to_string()), 45))
    );
    assert_eq!(docs_pr_ref("Docs: none, no user surface", cwd), None);
    assert_eq!(docs_pr_ref("Docs: none\n", cwd), None);
    assert_eq!(docs_pr_ref("Docs: docs/x.next.mdx", cwd), None);
    assert_eq!(docs_pr_ref("no Docs line", cwd), None);
}

#[test]
fn a_docs_line_passes_only_with_a_doc_or_a_reasoned_none() {
    // A doc reference passes; none without a reason does not.
    assert!(body_names_doc("## Summary\n\nfixes x\nDocs: fno-web#45\n"));
    assert!(body_names_doc("Docs: docs/reference/pr.mdx\n"));
    assert!(!body_names_doc("Docs: none\n"));
    // A promise of a doc is no doc.
    assert!(!body_names_doc("Docs: owed\n"));
    assert!(!body_names_doc("Docs: todo, after merge\n"));
    assert!(!body_names_doc("Docs: n/a\n"));
    assert!(body_names_doc(
        "Docs: https://github.com/o/fno-web/pull/9\n"
    ));
    // Punctuation around the doc token never hides it; `PR <n>` names a PR.
    assert!(body_names_doc("Docs: docs/next.mdx,\n"));
    assert!(body_names_doc("Docs: (docs/next.mdx)\n"));
    assert!(body_names_doc("Docs: fno-web#244, merged\n"));
    assert!(body_names_doc("Docs: PR 244\n"));
    assert!(body_names_doc("Docs: see pr 244.\n"));
    assert!(!body_names_doc("Docs: PR owed\n"));
    // Backticks around a path or a PR ref never hide the doc either.
    assert!(body_names_doc("Docs: `docs/next.mdx`\n"));
    assert!(body_names_doc(
        "Docs: `docs/a.md` and `docs/b.md`, both updated in this PR\n"
    ));
    assert!(!body_names_doc("Docs: `owed`\n"));
    // The lowercase spelling carries the same meaning.
    assert!(body_names_doc("docs: docs/reference/pr.mdx\n"));
    assert!(body_names_doc(
        "Docs: none, internal gate, no user surface copy\n"
    ));
    // The first Docs: line with content decides; empty ones never count.
    assert!(!body_names_doc("Docs:\nDocs: none\n"));
    assert!(body_names_doc("Docs:\nDocs: docs/x.mdx\n"));
    // No Docs line at all is the common refusal case.
    assert!(!body_names_doc("## Summary\n\nfixes x\n"));
}

#[test]
fn surface_files_match_paint_and_builtin_but_stay_disarmed_elsewhere() {
    let bare = tempfile::tempdir().unwrap();
    // A bare directory carries no mux client tree: no patterns arm.
    assert!(surface_files(&paths(&["skills/x/SKILL.md"]), bare.path()).is_empty());
    // A footnote-shaped tree arms the built-ins; the paint list joins
    // them through the same config resolver.
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(repo.path().join("crates/fno/src/ui/client")).unwrap();
    let touched = surface_files(
        &paths(&[
            "crates/fno-agent/src/cli_args.rs",
            "crates/fno-agent/src/gate/pr_create.rs",
            "crates/fno/src/setup/wizard.rs",
            "crates/fno/config_schema.json",
            "crates/fno-agent/src/spawn/accounts/use_switch.rs",
            "skills/ship/SKILL.md",
            "commands/ship.md",
            "cli/src/fno/ship.py",
            "notes.txt",
        ]),
        repo.path(),
    );
    assert_eq!(
        touched,
        paths(&[
            "crates/fno-agent/src/cli_args.rs",
            "crates/fno/src/setup/wizard.rs",
            "crates/fno/config_schema.json",
            "crates/fno-agent/src/spawn/accounts/use_switch.rs",
            "skills/ship/SKILL.md",
            "commands/ship.md",
            "cli/src/fno/ship.py",
        ])
    );
}

#[test]
fn the_blocker_holds_an_undocumented_surface_and_names_both_skills() {
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(repo.path().join("crates/fno/src/ui/client")).unwrap();
    let files = paths(&[
        "crates/fno-agent/src/cli_args.rs",
        "crates/fno-agent/src/lib.rs",
    ]);
    let held = docs_blocker(Some(&files), "## Summary\n", repo.path(), 42)
        .expect("an undocumented surface holds");
    assert_eq!(held.code, "docs_line_missing");
    assert!(matches!(held.class, BlockerClass::Held));
    assert!(
        held.detail.contains("Docs: none, <reason>"),
        "{}",
        held.detail
    );
    assert!(held.detail.contains("fno-doc-writing"), "{}", held.detail);
    assert!(held.detail.contains("asd-ste100"), "{}", held.detail);
    // A satisfied Docs line clears the same diff.
    assert!(docs_blocker(Some(&files), "Docs: fno-web#9\n", repo.path(), 42).is_none());
    // An unreadable file list is unknown, never a pass, until a Docs
    // line proves the obligation met.
    let unknown = docs_blocker(None, "## Summary\n", repo.path(), 42).unwrap();
    assert_eq!(unknown.code, "docs_surface_unknown");
    assert!(matches!(unknown.class, BlockerClass::Unknown));
    assert!(docs_blocker(None, "Docs: docs/x.mdx\n", repo.path(), 42).is_none());
    // An internal-only diff never fires.
    let internal = paths(&["crates/fno-agent/src/lib.rs"]);
    assert!(docs_blocker(Some(&internal), "## Summary\n", repo.path(), 42).is_none());
    // The refusal text carries the same contract for the create leg.
    let text = missing_doc_text(&files);
    assert!(
        text.contains("`Docs:` line naming the doc PR or file"),
        "{text}"
    );
    assert!(
        text.contains("fno-doc-writing") && text.contains("asd-ste100"),
        "{text}"
    );
}

#[test]
fn changed_doc_file_satisfies_gate() {
    // AC1-HP: a PR whose changed surface file IS the doc (an .mdx under
    // fno-sh-docs, the filed docs-only specimen) owes no body token; demanding a
    // Docs line naming the changed doc itself is circular. AC1-ERR: the
    // escape is the doc files only, so a non-doc surface file holds
    // alone, and the docs-tree paint list is what arms the surface here
    // (a checkout with no mux client tree and an fno-sh-docs/ dir).
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join("fno-sh-docs/guides")).unwrap();
    let _pins = [crate::claims::EnvVarGuard::set(
        "FNO_CONFIG",
        temp.path().join("missing-config.toml").to_str().unwrap(),
    )];
    let doc_only = paths(&["fno-sh-docs/guides/choose-your-reviewer.mdx"]);
    assert!(docs_blocker(Some(&doc_only), "## Summary\n", &repo, 332).is_none());
    // A doc beside a non-doc surface file satisfies the same line: the
    // obligation is the PR's Docs line, and the diff contains the doc.
    let mixed = paths(&[
        "fno-sh-docs/guides/choose-your-reviewer.mdx",
        "fno-sh-docs/assets/shot.png",
    ]);
    assert!(docs_blocker(Some(&mixed), "## Summary\n", &repo, 332).is_none());
    // No doc file in the diff: the hold stands with the same contract.
    let code_only = paths(&["fno-sh-docs/assets/shot.png"]);
    let held = docs_blocker(Some(&code_only), "## Summary\n", &repo, 332)
        .expect("a non-doc surface file holds");
    assert_eq!(held.code, "docs_line_missing");
    assert!(matches!(held.class, BlockerClass::Held));
}

#[test]
fn a_patch_that_adds_a_flag_or_printed_line_holds_and_an_internal_edit_does_not() {
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(repo.path().join("crates/fno/src/ui/client")).unwrap();
    let flag = "diff --git a/crates/fno/src/main.rs b/crates/fno/src/main.rs\n\
        +++ b/crates/fno/src/main.rs\n\
        +            \"--mux-dir\" => \"FNO_MUX_DIR\",\n";
    let printed = "+++ b/crates/fno-agent/src/spawn/claude_cloud.rs\n\
        +        print!(\"{}\", model.stamp_line(&outcome.stdout));\n";
    let internal = "+++ b/crates/fno-agent/src/spawn/receipt_model.rs\n\
        +    let basis = resolve_basis(route);\n\
        +        // prints \"--x\" nowhere\n\
        +++ b/crates/fno-agent/src/spawn/receipt_model_tests.rs\n\
        +        println!(\"--flag\");\n";
    assert_eq!(
        diff_declares_cli_surface(flag),
        paths(&["crates/fno/src/main.rs"])
    );
    assert_eq!(
        diff_declares_cli_surface(printed),
        paths(&["crates/fno-agent/src/spawn/claude_cloud.rs"])
    );
    assert!(diff_declares_cli_surface(internal).is_empty());

    let files = paths(&["crates/fno/src/main.rs"]);
    let hits = paths(&["crates/fno/src/main.rs"]);
    let held = docs_blocker_with(Some(&files), &hits, "## Summary\n", repo.path(), 1394)
        .expect("a flag in an unlisted file holds");
    assert_eq!(held.code, "docs_line_missing");
    assert!(docs_blocker_with(Some(&files), &[], "## Summary\n", repo.path(), 7).is_none());
    assert!(docs_blocker_with(
        Some(&files),
        &hits,
        "Docs: none, internal\n",
        repo.path(),
        7
    )
    .is_none());
}
