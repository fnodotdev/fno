use super::*;
use crate::authorized_merge::facts_from_pulls;
use serde_json::json;

fn facts(n: u64) -> PrFacts {
    PrFacts {
        number: n,
        head_sha: "a".repeat(40),
        head_ref: format!("feature/x-{n}"),
        base_ref: "main".into(),
        url: format!("https://github.com/o/r/pull/{n}"),
        body: Some(String::new()),
        state: "OPEN".into(),
        armed: false,
        comments: Some(0),
    }
}

#[test]
fn facts_parse_from_the_status_projection() {
    let payload = serde_json::json!({
        "number": 9,
        "headRefOid": "h",
        "headRefName": "feature/x",
        "baseRefName": "main",
        "state": "OPEN",
        "html_url": "https://github.com/o/r/pull/9",
        "body": "b",
        "auto_merge": Value::Null,
        "comments": 3,
    });
    let f = facts_from_pulls(&payload, None).unwrap();
    assert_eq!(f.number, 9);
    assert_eq!(f.head_sha, "h");
    assert_eq!(f.head_ref, "feature/x");
    assert_eq!(f.base_ref, "main");
    assert_eq!(f.state, "OPEN");
    assert!(!f.armed);
    assert_eq!(f.comments, Some(3));
    // A projection older than the url/body fields refuses instead of
    // guessing.
    let old = serde_json::json!({"number": 9, "headRefOid": "h"});
    assert!(facts_from_pulls(&old, None).is_err());
    let rest = |body: Value| {
        let raw = json!({"number": 9, "state": "open", "html_url": "https://github.com/o/r/pull/9",
            "body": body, "auto_merge": {"merge_method": "squash"}, "comments": 2,
            "head": {"sha": "abc", "ref": "feature/x"}, "base": {"ref": "main"}});
        crate::authorized_merge::facts_from_rest(&raw).unwrap()
    };
    let raw = rest(json!("Fixes"));
    assert_eq!(
        (raw.number, raw.head_sha.as_str(), raw.head_ref.as_str()),
        (9, "abc", "feature/x")
    );
    assert_eq!((raw.state.as_str(), raw.armed), ("OPEN", true));
    assert_eq!(raw.comments, Some(2));
    assert_eq!(rest(Value::Null).body.as_deref(), Some(""));
    assert!(crate::authorized_merge::facts_from_rest(&old).is_none());
}

fn facts_with_base(f: &PrFacts, base: &str) -> PrFacts {
    let mut f = f.clone();
    f.base_ref = base.into();
    f
}

#[test]
fn lineage_contained_vs_uncontained() {
    let f = facts_with_base(&facts(9), "release");
    let (verdict, reason) = lineage_decision(
        &f,
        "main",
        0,
        "",
        false,
        true,
        false,
        "deadbeef",
        Some(true),
    );
    assert_eq!(verdict, "stale");
    assert!(reason.contains("already fully contained"));
    let (verdict, _) = lineage_decision(
        &f,
        "main",
        0,
        "",
        false,
        true,
        false,
        "deadbeef",
        Some(false),
    );
    assert_eq!(verdict, "ok");
}

#[test]
fn hold_via_url_backref_refuses_with_fields() {
    for (hold, guard) in [
        (
            json!({
                "held": true, "reason": "awaiting ops",
                "set_by": "lead", "release_when": "ops done", "review_on": "2026-10-06",
            }),
            "dispatch-hold:x-h1",
        ),
        (json!("malformed declaration"), "dispatch-hold-invalid:x-h1"),
    ] {
        let entries = vec![json!({
            "id": "x-h1",
            "project": "fno",
            "cwd": "/repo",
            "pr_number": 9,
            "pr_url": "https://github.com/o/r/pull/9",
            "dispatch_hold": hold,
        })];
        let root = Path::new("/repo");
        let out = dispatch_hold_rows(root, &facts(9), &entries);
        match out {
            ProbeOutcome::Refused(text) => {
                assert!(text.contains(guard), "{text}");
                if guard == "dispatch-hold:x-h1" {
                    assert!(text.contains("set_by=lead"));
                }
            }
            other => panic!("expected Refused, got {other:?}"),
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.md");
    let hold = json!({"reason":"awaiting ops", "set_by":"lead", "release_when":"ops done", "review_on":"2026-10-06"});
    for shape in [
        "unavailable",
        "own",
        "ancestor",
        "other binding",
        "own malformed",
    ] {
        let mut child = json!({"id":"x-h1", "project":"fno", "cwd":"/repo", "status":"ready", "pr_number":9,
                "pr_url":"https://github.com/o/r/pull/9", "plan_path":missing.to_string_lossy()});
        let mut entries = Vec::new();
        match shape {
            "own" => {
                child
                    .as_object_mut()
                    .unwrap()
                    .insert("dispatch_hold".into(), hold.clone());
            }
            "own malformed" => {
                child
                    .as_object_mut()
                    .unwrap()
                    .insert("dispatch_hold".into(), json!("bad block"));
            }
            "ancestor" => {
                child
                    .as_object_mut()
                    .unwrap()
                    .insert("parent".into(), json!("x-parent"));
            }
            _ => {}
        }
        entries.push(child);
        if shape == "ancestor" {
            entries.push(json!({"id":"x-parent", "dispatch_hold":hold.clone()}));
        }
        if shape == "other binding" {
            entries.push(
                json!({"id":"x-h2", "project":"fno", "cwd":"/repo", "pr_number":9,
                "pr_url":"https://github.com/o/r/pull/9", "dispatch_hold":hold.clone()}),
            );
        }
        let result = dispatch_hold_rows(Path::new("/repo"), &facts(9), &entries);
        if shape == "unavailable" {
            assert!(
                matches!(result, ProbeOutcome::Inconclusive(_)),
                "{shape}: {result:?}"
            );
        } else {
            assert!(
                matches!(result, ProbeOutcome::Refused(_)),
                "{shape}: {result:?}"
            );
        }
    }
    for selector in [
        "branch",
        "trailer",
        "bare",
        "different URL",
        "foreign project",
    ] {
        let mut entry =
            json!({"id":"x-aaaa", "project":"fno", "cwd":"/repo", "dispatch_hold":hold.clone()});
        let mut facts = facts(9);
        match selector {
            "branch" => facts.head_ref = "feature/x-aaaa-work".into(),
            "trailer" => facts.body = Some("Fixes x-aaaa".into()),
            "bare" => {
                entry
                    .as_object_mut()
                    .unwrap()
                    .insert("pr_number".into(), json!(9));
            }
            "different URL" => {
                entry
                    .as_object_mut()
                    .unwrap()
                    .insert("pr_number".into(), json!(9));
                entry
                    .as_object_mut()
                    .unwrap()
                    .insert("pr_url".into(), json!("https://github.com/o/r/pull/8"));
            }
            "foreign project" => {
                facts.head_ref = "feature/x-aaaa-work".into();
                entry
                    .as_object_mut()
                    .unwrap()
                    .insert("project".into(), json!("other"));
                entry
                    .as_object_mut()
                    .unwrap()
                    .insert("cwd".into(), json!("/other"));
            }
            _ => unreachable!(),
        }
        let entries = [json!({"id":"x-own", "project":"fno", "cwd":"/repo"}), entry];
        let result = dispatch_hold_rows(Path::new("/repo"), &facts, &entries);
        // A branch names its node exactly, whatever the project.
        let should_refuse = matches!(selector, "branch" | "trailer" | "bare" | "foreign project");
        assert_eq!(
            matches!(result, ProbeOutcome::Refused(_)),
            should_refuse,
            "{selector}: {result:?}"
        );
        if !should_refuse {
            assert_eq!(result, ProbeOutcome::Clear);
        }
    }
    let mut ordered = facts(9);
    ordered.head_ref = "feature/x-aaaa-work".into();
    ordered.body = Some("Fixes x-bbbb".into());
    let mut branch = hold.clone();
    branch
        .as_object_mut()
        .unwrap()
        .insert("reason".into(), json!("branch first"));
    let entries = [
        json!({"id":"x-cccc", "cwd":"/repo", "project":"fno", "pr_number":9, "pr_url":"https://github.com/o/r/pull/9", "dispatch_hold":hold.clone()}),
        json!({"id":"x-bbbb", "cwd":"/repo", "project":"fno", "dispatch_hold":hold}),
        json!({"id":"x-aaaa", "cwd":"/repo", "project":"fno", "dispatch_hold":branch}),
    ];
    // The unambiguous back-pointer owns the PR: the refusal carries the
    // backref-owned node's hold with its fields, never the branch-named
    // node's, the same precedence pr_binding_keys applies everywhere.
    assert!(
        matches!(dispatch_hold_rows(Path::new("/repo"), &ordered, &entries), ProbeOutcome::Refused(reason) if reason.contains("awaiting ops") && !reason.contains("branch first"))
    );
}

/// The merge flow runs from the PR's worktree, and no row's cwd names a
/// worktree. The project lookup then finds nothing, and that must never
/// read as "no hold".
#[test]
fn hold_refuses_a_merge_run_from_a_worktree_no_row_names() {
    let entries = vec![json!({
        "id": "x-h7",
        "project": "books",
        "cwd": "/code/books",
        "pr_number": 9,
        "pr_url": "https://github.com/o/r/pull/9",
        "dispatch_hold": {
            "held": true, "reason": "awaiting ops",
            "set_by": "lead", "release_when": "ops done", "review_on": "2026-10-06",
        },
    })];
    let worktree = "/home/.fno/worktrees/books/x-h7";
    let entry_refs: Vec<&Value> = entries.iter().collect();
    assert_eq!(
        crate::backlog_ready::detect_project(&entry_refs, worktree),
        None
    );
    match dispatch_hold_rows(Path::new(worktree), &facts(9), &entries) {
        ProbeOutcome::Refused(text) => assert!(text.contains("dispatch-hold:x-h7")),
        other => panic!("expected Refused, got {other:?}"),
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("canonical");
    let linked = dir.path().join("linked");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        assert!(Command::new("git")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null"
            ])
            .args(args)
            .current_dir(&repo)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .status()
            .unwrap()
            .success());
    };
    git(&["init", "--quiet"]);
    git(&["commit", "--allow-empty", "-m", "fixture"]);
    git(&[
        "worktree",
        "add",
        "--detach",
        linked.to_str().unwrap(),
        "HEAD",
    ]);
    let canonical = repo.canonicalize().unwrap();
    let entries = [
        json!({"id":"x-home", "project":"fno", "cwd":canonical}),
        json!({"id":"x-foreign", "project":"books", "cwd":"/foreign", "pr_number":9,
                "dispatch_hold":{"reason":"foreign hold", "set_by":"lead", "release_when":"user ruling", "review_on":"2026-10-06"}}),
        json!({"id":"x-furl", "project":"books", "cwd":"/foreign", "pr_number":9,
                "pr_url":"https://github.com/o/other/pull/9",
                "dispatch_hold":{"reason":"foreign hold", "set_by":"lead", "release_when":"user ruling", "review_on":"2026-10-06"}}),
    ];
    assert_eq!(
        dispatch_hold_rows(&linked, &facts(9), &entries),
        ProbeOutcome::Clear
    );
}

#[test]
fn hold_refuses_when_bare_number_binding_is_ambiguous() {
    let hold = json!({
        "reason": "awaiting ops", "set_by": "lead",
        "release_when": "ops done", "review_on": "2026-10-06",
    });
    let mut entries = vec![
        json!({
            "id": "x-h5", "project": "fno", "cwd": "/repo",
            "pr_number": 9, "dispatch_hold": hold.clone(),
        }),
        json!({
            "id": "x-h6", "project": "fno", "cwd": "/repo",
            "pr_number": 9, "dispatch_hold": hold,
        }),
    ];
    let out = dispatch_hold_rows(Path::new("/repo"), &facts(9), &entries);
    assert!(
        matches!(out, ProbeOutcome::Refused(ref text) if text.contains("dispatch-hold:x-h5")),
        "{out:?}"
    );
    let mut foreign = vec![entries.first().unwrap().clone()];
    foreign
        .first_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("project".into(), json!("foreign"));
    foreign
        .first_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("cwd".into(), json!("/foreign"));
    assert!(matches!(
        dispatch_hold_rows(Path::new("/repo"), &facts(9), &foreign),
        ProbeOutcome::Inconclusive(ref text) if text.contains("bare-number binding")
    ));
    foreign
        .first_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("pr_url".into(), json!(facts(9).url));
    assert!(matches!(
        dispatch_hold_rows(Path::new("/repo"), &facts(9), &foreign),
        ProbeOutcome::Refused(_)
    ));
    foreign
        .first_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("pr_url");
    foreign
        .first_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("project");
    foreign.push(json!({"id":"x-local", "project":"fno", "cwd":"/repo"}));
    assert_eq!(
        dispatch_hold_rows(Path::new("/repo"), &facts(9), &foreign),
        ProbeOutcome::Clear
    );
    for entry in &mut entries {
        entry.as_object_mut().unwrap().remove("dispatch_hold");
    }
    match dispatch_hold_rows(Path::new("/repo"), &facts(9), &entries) {
        ProbeOutcome::Inconclusive(text) => {
            assert!(text.contains("dispatch-hold-ambiguous"));
            assert!(text.contains("refusing to assume unheld"));
        }
        other => panic!("expected Inconclusive, got {other:?}"),
    }
}

/// The fake probe the merge-result verdict tests share: `git fetch` and
/// `git merge-base` succeed, everything else cannot run.
fn fetch_only_run(args: &[&str], _dir: &Path) -> Option<Run> {
    let ok =
        args.first() == Some(&"git") && matches!(args.get(1), Some(&"fetch") | Some(&"merge-base"));
    ok.then(|| Run {
        ok: true,
        code: Some(0),
        stdout: String::new(),
        stderr: String::new(),
    })
}

#[test]
fn merge_result_verdict_unknown_when_facts_blank() {
    let run = |args: &[&str], dir: &Path| fetch_only_run(args, dir);
    let facts = PrFacts::default();
    let (verdict, reason) = merge_result_verdict(Path::new("/repo"), &facts, RefReads::Live, &run);
    assert_eq!(verdict, "unknown");
    assert_eq!(reason, "merge-result probe could not read the PR base/head");
}

#[test]
fn binding_slice_reads_candidate_ancestors_without_the_whole_graph() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("graph.db");
    crate::graph_store::seed_rows(
        &path,
        &[
            json!({"id": "x-child", "status": "ready", "parent": "x-epic",
                   "cwd": "/repo", "project": "fno",
                   "slug": "x-child", "title": "child", "type": "feature", "priority": "p2"}),
            json!({"id": "x-epic", "status": "ready", "cwd": "/repo", "project": "fno",
                   "slug": "x-epic", "title": "epic", "type": "feature", "priority": "p2"}),
            json!({"id": "x-other", "status": "ready", "cwd": "/repo", "project": "fno",
                   "slug": "x-other", "title": "other", "type": "feature", "priority": "p2"}),
        ],
    )
    .unwrap();
    let candidates = vec![json!({"id": "x-child"})];
    let rows = read_binding_slice(&path, &candidates).unwrap();
    let ids: Vec<&str> = rows.iter().filter_map(RowFacts::id_of).collect();
    assert!(ids.contains(&"x-child"), "{ids:?}");
    assert!(ids.contains(&"x-epic"), "{ids:?}");
    assert!(!ids.contains(&"x-other"), "{ids:?}");
}

#[test]
fn an_unarmed_pr_gets_no_disarm_write_on_a_hold_read() {
    let mut f = facts(9);
    assert_eq!(disarm_note(Path::new("/repo"), &f, true), None);
    f.armed = true;
    assert!(disarm_note(Path::new("/repo"), &f, true).is_some());
    assert_eq!(disarm_note(Path::new("/repo"), &f, false), None);
}

/// The store read is narrowed to a light projection plus the ladder's own
/// rows. The light row of an ancestor must not win over its full one.
#[test]
fn a_hold_declared_on_an_ancestor_survives_the_narrowed_read() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let node = |id: &str, extra: Value| {
        let mut row = json!({"id": id, "slug": id, "title": id, "type": "feature",
                             "status": "in_review", "priority": "p2", "project": "fno",
                             "cwd": "/repo"});
        row.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        row
    };
    crate::graph_store::seed_rows(
        &graph,
        &[
            node(
                "x-00aa",
                json!({"type": "epic", "dispatch_hold": {
                    "held": true, "reason": "awaiting ops", "set_by": "lead",
                    "release_when": "ops done", "review_on": "2026-10-06"}}),
            ),
            node(
                "x-00bb",
                json!({"parent": "x-00aa", "pr_number": 9,
                       "pr_url": "https://github.com/o/r/pull/9"}),
            ),
            node(
                "x-00cc",
                json!({"status": "done", "tags": ["main-repair"],
                       "completed_at": "2026-10-01T00:00:00+00:00"}),
            ),
            // No title: the typed table cannot hold it, so it is kept raw.
            json!({"id": "x-00dd", "cwd": "/repo", "project": "fno", "status": "done"}),
        ],
    )
    .unwrap();
    let links = |id: &str| crate::backlog::node_pr_links(&graph, id).unwrap();
    let url = "https://github.com/o/r/pull/9".to_string();
    assert_eq!(links("x-00bb"), Some(vec![(9, Some(url))]));
    assert_eq!(links("x-00cc"), Some(Vec::new()));
    assert_eq!(links("x-00ee"), None);
    let whole = crate::gc_sweep::graph_snapshot::whole_reads();
    let light = crate::authorized_merge::node_projection(&graph).unwrap();
    assert_eq!(
        crate::gc_sweep::graph_snapshot::whole_reads(),
        whole,
        "the binding fields never load node bodies"
    );
    let fields = ["id", "cwd", "project", "tags", "status"].map(str::to_string);
    let mut full = crate::graph_store::read_rows(&graph).unwrap();
    for row in &mut full {
        crate::backlog::keep_fields(row, &fields);
    }
    assert_eq!(*light, full, "the light read answers what the full rows do");
    let out = dispatch_hold_narrowed(Path::new("/repo"), &facts(9), &graph, &light, false);
    assert!(
        matches!(&out, ProbeOutcome::Refused(why) if why.contains("dispatch-hold:x-00aa")),
        "{out:?}"
    );

    let broken = dir.path().join("broken/graph.json");
    let db = crate::backlog::database_path(&broken);
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    std::fs::write(&db, "not a database, and long enough to say so").unwrap();
    assert!(crate::authorized_merge::node_projection(&broken).is_err());
}

#[test]
fn only_a_preview_reuses_a_fetched_base_and_no_read_refetches_a_head() {
    let dir = tempfile::tempdir().unwrap();
    let head_code = std::cell::Cell::new(1);
    let fetches = std::cell::RefCell::new(Vec::new());
    let remote_main = std::cell::Cell::new("");
    let run = |args: &[&str], _: &Path| {
        let code = match args.get(1) {
            Some(&"fetch") => {
                let spec = args.last().unwrap();
                let base = spec.starts_with("+refs/heads/main:");
                fetches
                    .borrow_mut()
                    .push(if base { "base" } else { "head" });
                0
            }
            Some(&"merge-base") => head_code.get(),
            _ => 0,
        };
        let stdout = match args.get(1) {
            Some(&"ls-remote") => remote_main.get(),
            Some(&"rev-parse") => "c0ffee\n",
            _ => "",
        };
        Some(Run {
            ok: code == 0,
            code: Some(code),
            stdout: stdout.into(),
            stderr: String::new(),
        })
    };
    let asked = |reads: RefReads| {
        merge_result_verdict(dir.path(), &facts(9), reads, &run);
        fetches.take()
    };
    assert!(
        asked(RefReads::Held).is_empty(),
        "a warm-up fetches nothing"
    );
    assert_eq!(asked(RefReads::Reuse), ["base"], "the head is local");
    assert!(asked(RefReads::Reuse).is_empty(), "the base is fresh");
    assert_eq!(asked(RefReads::Live), ["base"], "ls-remote had no answer");
    remote_main.set("beef\trefs/heads/main\n");
    assert_eq!(asked(RefReads::Live), ["base"], "main moved");
    remote_main.set("c0ffee\trefs/heads/main\n");
    assert!(asked(RefReads::Live).is_empty(), "main is where it was");
    head_code.set(128);
    assert!(asked(RefReads::Held).is_empty(), "nor a missing head");
    assert_eq!(asked(RefReads::Reuse), ["head"], "the head is not here");
}

#[test]
fn a_preview_remembers_a_settled_merge_answer_for_the_same_inputs_only() {
    let dir = tempfile::tempdir().unwrap();
    let memo = dir.path().join("merge-result-9.json");
    // Two askers at once make one run: the second waits and reads the memo.
    let ran = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                let (verdict, _) = remembered_merge(&memo, "b0 h0 s", || {
                    // Another name is free while this one is held.
                    drop(one_reader("another answer"));
                    std::thread::sleep(Duration::from_millis(50));
                    ran.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    ("ok".into(), "clean".into())
                });
                assert_eq!(verdict, "ok");
            });
        }
    });
    assert_eq!(ran.into_inner(), 1);
    let runs = std::cell::Cell::new(0);
    let ask = |inputs: &str, verdict: &str| {
        remembered_merge(&memo, inputs, || {
            runs.set(runs.get() + 1);
            (verdict.to_string(), "why".to_string())
        })
        .0
    };
    assert_eq!(ask("b1 h1 s", "unknown"), "unknown");
    assert_eq!(ask("b1 h1 s", "red"), "red", "an unknown is asked again");
    assert_eq!(ask("b1 h1 s", "ok"), "red", "the same inputs answer alike");
    assert_eq!(runs.get(), 2);
    assert_eq!(ask("b2 h1 s", "ok"), "ok", "a moved base asks again");
    assert_eq!(runs.get(), 3);
}

#[test]
fn a_check_of_one_pr_does_not_stop_the_check_of_the_next() {
    let dir = tempfile::tempdir().unwrap();
    let ancestry_asked = std::cell::Cell::new(0);
    let run = |args: &[&str], at: &Path| {
        if args.get(1) == Some(&"merge-base") {
            ancestry_asked.set(ancestry_asked.get() + 1);
        }
        let (tool, rest) = args.split_first()?;
        let mut cmd = Command::new(tool);
        cmd.args(rest).current_dir(at);
        run_probe(cmd)
    };
    let git = |repo: &str, args: &[&str]| {
        let mut argv = vec!["git"];
        argv.extend_from_slice(args);
        let out = run(&argv, &dir.path().join(repo)).unwrap();
        assert!(out.ok, "{argv:?}: {}", out.stderr);
        out.stdout.trim().to_string()
    };
    std::fs::create_dir(dir.path().join("origin")).unwrap();
    git("origin", &["init", "-q", "-b", "main"]);
    git("origin", &["config", "user.name", "t"]);
    git("origin", &["config", "user.email", "t@example.invalid"]);
    git("origin", &["commit", "-q", "--allow-empty", "-m", "base"]);
    let [first, second] = ["1", "2"].map(|n| {
        git("origin", &["checkout", "-q", "--detach", "main"]);
        std::fs::write(dir.path().join("origin").join(n), n).unwrap();
        git("origin", &["add", n]);
        git("origin", &["commit", "-q", "-m", n]);
        git(
            "origin",
            &["update-ref", &format!("refs/pull/{n}/head"), "HEAD"],
        );
        git("origin", &["rev-parse", "HEAD"])
    });
    git("origin", &["checkout", "-q", "main"]);
    git(
        "origin",
        &["commit", "-q", "--allow-empty", "-m", "main moves"],
    );
    git(".", &["clone", "-q", "origin", "clone"]);
    let clone = dir.path().join("clone");
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/ci");
    std::fs::create_dir_all(clone.join("scripts/ci")).unwrap();
    std::fs::copy(
        scripts.join("check-merge-result.sh"),
        clone.join("scripts/ci/check-merge-result.sh"),
    )
    .unwrap();
    let check = |n: u64, head: &str| {
        let mut facts = facts(n);
        facts.head_sha = head.to_string();
        merge_result_verdict(&clone, &facts, RefReads::Live, &run)
    };
    for (n, head) in [(1, &first), (2, &second), (1, &first)] {
        let (verdict, reason) = check(n, head);
        assert_eq!(verdict, "ok", "PR {n}: {reason}");
    }
    ancestry_asked.take();
    assert_eq!(check(1, &first).0, "ok");
    assert_eq!(ancestry_asked.take(), 0, "the same two commits");
    // The next check fetches this commit and must see it, not the old base.
    git(
        "origin",
        &["merge", "-q", "--no-ff", "-m", "land 1", &first],
    );
    let (verdict, reason) = check(1, &first);
    assert_eq!(verdict, "ok", "{reason}");
    assert_eq!(ancestry_asked.take(), 1, "a moved base is a new question");
    // A preview looks in its memory before it asks git about the two commits.
    let cache = dir.path().join("cache");
    std::fs::create_dir(&cache).unwrap();
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _cache =
        crate::claims::EnvVarGuard::set("FNO_PR_STATUS_CACHE_DIR", cache.to_str().unwrap());
    let script = std::fs::read(clone.join("scripts/ci/check-merge-result.sh")).unwrap();
    let base = git("origin", &["rev-parse", "main"]);
    let row = MergeMemo {
        inputs: format!("{base} {second} {}", blake3::hash(&script).to_hex()),
        verdict: "red".into(),
        reason: "kept".into(),
    };
    let memo = cache.join("merge-result-2.json");
    std::fs::write(&memo, serde_json::to_vec(&row).unwrap()).unwrap();
    let preview = || {
        let mut facts = facts(2);
        facts.head_sha = second.clone();
        merge_result_verdict(&clone, &facts, RefReads::Held, &run)
    };
    assert_eq!(preview(), ("red".to_string(), "kept".to_string()));
    assert_eq!(ancestry_asked.take(), 0, "the memory answers first");
    // The read that decides a merge does not use it.
    let (verdict, reason) = check(2, &second);
    assert_eq!(verdict, "ok", "{reason}");
    assert_eq!(ancestry_asked.take(), 1);
    std::fs::remove_file(&memo).unwrap();
    let (verdict, reason) = preview();
    assert_eq!(verdict, "ok", "{reason}");
    git("clone", &["pack-refs", "--all"]);
    let main = git("origin", &["rev-parse", "main"]);
    assert_eq!(rev(&clone, "origin/main", &|_, _| None), main);
    let (verdict, reason) = check(3, &"a".repeat(40));
    assert_eq!(verdict, "unknown");
    assert!(
        reason.starts_with("could not fetch the PR head"),
        "{reason}"
    );
}

#[test]
fn hold_named_by_its_pr_binds_across_projects() {
    let hold = json!({"reason": "awaiting ops", "set_by": "lead", "release_when": "ops done", "review_on": "2026-10-06"});
    let root_row = json!({"id": "x-0001", "project": "fno", "cwd": "/repo"});
    let row = |held: bool| {
        let row = if held {
            json!({"id": "x-c9a1", "cwd": "/Users/x/.fno", "dispatch_hold": hold})
        } else {
            json!({"id": "x-c9a1", "cwd": "/Users/x/.fno"})
        };
        vec![root_row.clone(), row]
    };
    let mut by_branch = facts(9);
    by_branch.head_ref = "feature/x-c9a1-fix".into();
    let mut by_closure = facts(9);
    by_closure.head_ref = "docs/review-read-proof".into();
    by_closure.body = Some("Fixes x-c9a1".into());
    for named in [&by_branch, &by_closure] {
        match dispatch_hold_rows(Path::new("/repo"), named, &row(true)) {
            ProbeOutcome::Refused(text) => assert!(text.contains("dispatch-hold:x-c9a1"), "{text}"),
            other => panic!("expected Refused, got {other:?}"),
        }
    }
    assert_eq!(
        dispatch_hold_rows(Path::new("/repo"), &by_branch, &row(false)),
        ProbeOutcome::Clear
    );
}

#[test]
fn hold_binding_read_failure_is_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("not-a-dir");
    std::fs::write(&blocker, "").unwrap();
    let projection = [json!({"id": "x-0001", "project": "fno", "cwd": "/repo"})];
    let out = dispatch_hold_narrowed(
        Path::new("/repo"),
        &facts(9),
        &blocker.join("graph.json"),
        &projection,
        false,
    );
    match out {
        ProbeOutcome::Inconclusive(text) => {
            assert!(text.contains("dispatch-hold-unknown"), "{text}")
        }
        other => panic!("expected Inconclusive, got {other:?}"),
    }
}
