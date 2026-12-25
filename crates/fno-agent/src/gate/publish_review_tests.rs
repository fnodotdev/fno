use super::*;
use crate::backlog::create_cli::{parse_idea, ParsedIdea};

/// Scripted gh: pops one GhOut per call and records the argv so tests can
/// assert both answers and the exact commands (no POST may fire on a
/// refusal path - the call log proves the absence).
struct GhFake {
    answers: std::sync::Mutex<Vec<GhOut>>,
    calls: std::sync::Mutex<Vec<Vec<String>>>,
}

impl GhFake {
    fn new(answers: Vec<GhOut>) -> Self {
        GhFake {
            answers: std::sync::Mutex::new(answers),
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }

    fn gh_env(token: &str) -> String {
        format!("gh-token:{token}")
    }
}

impl Gh for GhFake {
    fn run(&self, args: &[String], token: Option<&str>, _cwd: &Path) -> GhOut {
        self.calls.lock().unwrap().push(args.to_vec());
        // Fail closed on an exhausted script: an unexpected call reads as
        // a failing gh, never an index panic.
        let mut answers = self.answers.lock().unwrap();
        let mut out = if answers.is_empty() {
            GhOut {
                ok: false,
                code: 1,
                stdout: String::new(),
                stderr: "gh-fake: unexpected call".to_string(),
            }
        } else {
            answers.remove(0)
        };
        drop(answers);
        if let Some(t) = token {
            // Prove the token rode the child env, not the caller's.
            out.stdout = format!("{}\n{}", GhFake::gh_env(t), out.stdout);
        }
        out
    }
}

fn view_answer() -> GhOut {
    GhOut {
            ok: true,
            code: 0,
            stdout: r#"{"number": 931, "author": {"login": "bllshttng"}, "headRefOid": "abc123", "url": "https://github.com/fnodotdev/fno/pull/931"}"#.to_string(),
            stderr: String::new(),
        }
}

fn post_ok() -> GhOut {
    GhOut {
        ok: true,
        code: 0,
        stdout: r#"{"id": 1}"#.to_string(),
        stderr: String::new(),
    }
}

fn readback(decision: &str) -> GhOut {
    GhOut {
        ok: true,
        code: 0,
        stdout: format!("{decision}\n"),
        stderr: String::new(),
    }
}

fn write_config(dir: &Path, identity: &str, token_env: &str) {
    let dir = dir.join(".fno");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        format!("[review]\nbot_identity = \"{identity}\"\nbot_token_env = \"{token_env}\"\n"),
    )
    .unwrap();
}

/// Config paths derive from `cwd`; each test gets its own temp dir so the
/// suite runs in parallel. HOME is not consulted: the project layer
/// carries both keys.
fn temp_repo(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-publish-review-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn scan_rows() {
    let dir = temp_repo("scan");
    let journal = dir.join("events.jsonl");
    std::fs::write(
            &journal,
            concat!(
                "{\"type\":\"review_attestation\",\"ts\":\"2026-09-11T10:00:00Z\",\"data\":{\"head_sha\":\"abc\",\"verdict\":\"fail\",\"reviewer\":\"r1\"}}\n",
                "{\"type\":\"other\",\"ts\":\"2026-09-11T11:00:00Z\",\"data\":{\"head_sha\":\"abc\"}}\n",
                "not json\n",
                "{\"type\":\"review_attestation\",\"ts\":\"2026-09-11T12:00:00Z\",\"data\":{\"head_sha\":\"other\",\"verdict\":\"pass\"}}\n",
                "{\"type\":\"review_attestation\",\"ts\":\"2026-09-11T13:00:00Z\",\"data\":{\"head_sha\":\"abc\",\"verdict\":\"pass\",\"reviewer\":\"r2\"}}\n",
            ),
        )
        .unwrap();
    let hit = newest_head_attestation(&[journal.clone()], "abc").unwrap();
    assert_eq!(hit.get("verdict").and_then(Value::as_str), Some("pass"));
    assert_eq!(hit.get("reviewer").and_then(Value::as_str), Some("r2"));
    assert!(newest_head_attestation(&[journal], "nope").is_none());
    assert!(newest_head_attestation(&[dir.join("absent.jsonl")], "abc").is_none());

    // A temp-dir cwd carries no project config; the test also assumes the
    // running environment's global config layer names no bot keys (true
    // on CI and on any machine that has not configured the lane).
    let dir = temp_repo("unconfigured");
    let fake = GhFake::new(vec![]);
    let answer = publish(
        &json!({"pr_number": 931, "head_sha": "abc123", "verdict": "pass",
                    "reviewer": "r", "cwd": dir.to_string_lossy(), "dry_run": false}),
        &fake,
        &|_| None,
    );
    assert_eq!(answer.status, "skipped");
    assert!(answer.reason.contains("bot_identity"));
    // The config check sits BEFORE any gh call: the fake never ran.
    assert!(fake.calls().is_empty());

    let dir = temp_repo("no-token");
    write_config(&dir, "fno-review-bot", "FNO_PUBLISH_REVIEW_TEST_UNSET");
    let fake = GhFake::new(vec![]);
    // Hermetic: the token lookup is injected, so an unset name is a None
    // without touching the process env.
    let answer = publish(
        &json!({"pr_number": 931, "head_sha": "abc123", "verdict": "pass",
                    "reviewer": "r", "cwd": dir.to_string_lossy(), "dry_run": false}),
        &fake,
        &|_| None,
    );
    assert_eq!(answer.status, "skipped");
    assert!(answer.reason.contains("FNO_PUBLISH_REVIEW_TEST_UNSET"));
    assert!(fake.calls().is_empty());

    let dir = temp_repo("posted");
    write_config(&dir, "fno-review-bot", "GH_REVIEW_BOT_TOKEN");
    let fake = GhFake::new(vec![view_answer(), post_ok(), readback("APPROVED")]);
    let answer = publish(
        &json!({"pr_number": 931, "head_sha": "abc123", "verdict": "pass",
                    "reviewer": "local_attestation", "cwd": dir.to_string_lossy(),
                    "dry_run": false}),
        &fake,
        &|_| Some("tok-123".to_string()),
    );
    assert_eq!(answer.status, "posted");
    assert_eq!(answer.review_decision.as_deref(), Some("APPROVED"));
    assert_eq!(
        answer.receipt,
        "bot-review: posted APPROVE as fno-review-bot on #931 (reviewDecision=APPROVED)"
    );
    let calls = fake.calls();
    assert_eq!(calls.len(), 3);
    assert!(calls[1].iter().any(|a| a.contains("event=APPROVE")));
    assert!(calls[1].iter().any(|a| a.contains("commit_id=abc123")));
    assert!(calls[2].contains(&".reviewDecision".to_string()));

    let dir = temp_repo("fail");
    write_config(&dir, "fno-review-bot", "GH_REVIEW_BOT_TOKEN");
    let fake = GhFake::new(vec![
        view_answer(),
        post_ok(),
        readback("CHANGES_REQUESTED"),
    ]);
    let answer = publish(
        &json!({"pr_number": 931, "head_sha": "abc123", "verdict": "fail",
                    "reviewer": "r", "cwd": dir.to_string_lossy(), "dry_run": false}),
        &fake,
        &|_| Some("tok-123".to_string()),
    );
    assert_eq!(answer.status, "posted");
    assert_eq!(answer.event, Some("REQUEST_CHANGES"));
    assert_eq!(answer.review_decision.as_deref(), Some("CHANGES_REQUESTED"));
    assert!(answer
        .receipt
        .ends_with("(reviewDecision=CHANGES_REQUESTED)"));

    // The POST receipt is not a positive marker: a verdict nobody can
    // read back must read as failed, never as a clean posted with an
    // empty decision. This is the exact "token GitHub silently demoted"
    // shape - the POST lands, the approval does not exist.
    let dir = temp_repo("unreadable-readback");
    write_config(&dir, "fno-review-bot", "GH_REVIEW_BOT_TOKEN");
    let fake = GhFake::new(vec![view_answer(), post_ok(), readback("")]);
    let answer = publish(
        &json!({"pr_number": 931, "head_sha": "abc123", "verdict": "pass",
                    "reviewer": "r", "cwd": dir.to_string_lossy(), "dry_run": false}),
        &fake,
        &|_| Some("tok-123".to_string()),
    );
    assert_eq!(answer.status, "failed");
    assert_eq!(answer.review_decision, None);
    assert!(answer.reason.contains("readback was unreadable"));
    assert!(answer.reason.contains("re-run fno do pr publish-review"));
    assert_eq!(answer.exit(), 1);

    // A real linked worktree: keys live ONLY in the canonical checkout's
    // project config; a publish running from the worktree must still see
    // them, or the lane reads unconfigured where all the work happens.
    let base = temp_repo("wt-base");
    write_config(&base, "fno-review-bot", "GH_REVIEW_BOT_TOKEN");
    let setups: &[&[&str]] = &[
        &["init", "-q", "-b", "main"],
        &["config", "user.email", "t@t"],
        &["config", "user.name", "t"],
    ];
    for args in setups {
        let status = std::process::Command::new("git")
            .args(*args)
            .current_dir(&base)
            .status()
            .unwrap();
        assert!(status.success());
    }
    std::fs::write(base.join("f.txt"), "x").unwrap();
    let commits: &[&[&str]] = &[&["add", "f.txt"], &["commit", "-qm", "x"]];
    for args in commits {
        let status = std::process::Command::new("git")
            .args(*args)
            .current_dir(&base)
            .status()
            .unwrap();
        assert!(status.success());
    }
    let wt = temp_repo("wt-linked");
    let out = std::process::Command::new("git")
        .args(["-C", base.to_str().unwrap(), "worktree", "add", "-q"])
        .arg(&wt)
        .status()
        .unwrap();
    assert!(out.success());
    let fake = GhFake::new(vec![]);
    let answer = publish(
        &json!({"pr_number": 931, "head_sha": "abc123", "verdict": "pass",
                    "reviewer": "r", "cwd": wt.to_string_lossy(), "dry_run": false}),
        &fake,
        &|_| None,
    );
    // The canonical leg answered: the env-var name came through the
    // config chain, and the missing token then skipped before any gh call.
    assert_eq!(answer.status, "skipped");
    assert!(answer.reason.contains("GH_REVIEW_BOT_TOKEN unset or empty"));
    assert!(fake.calls().is_empty());
    let _ = std::fs::remove_dir_all(&wt);
}

#[test]
fn refuse_rows() {
    let dir = temp_repo("collision");
    write_config(&dir, "bllshttng", "GH_REVIEW_BOT_TOKEN");
    let fake = GhFake::new(vec![view_answer()]);
    let answer = publish(
        &json!({"pr_number": 931, "head_sha": "abc123", "verdict": "pass",
                    "reviewer": "r", "cwd": dir.to_string_lossy(), "dry_run": false}),
        &fake,
        &|_| Some("tok-123".to_string()),
    );
    assert_eq!(answer.status, "refused");
    assert!(answer.reason.contains("is the PR author"));
    assert_eq!(fake.calls().len(), 1);

    let dir = temp_repo("stale");
    write_config(&dir, "fno-review-bot", "GH_REVIEW_BOT_TOKEN");
    let fake = GhFake::new(vec![view_answer()]);
    let answer = publish(
        &json!({"pr_number": 931, "head_sha": "deadbeef", "verdict": "pass",
                    "reviewer": "r", "cwd": dir.to_string_lossy(), "dry_run": false}),
        &fake,
        &|_| Some("tok-123".to_string()),
    );
    assert_eq!(answer.status, "refused");
    assert!(answer.reason.contains("stale pin"));
    assert!(answer.reason.contains("attested deadbeef"));
    assert!(answer.reason.contains("PR head is abc123"));
    assert_eq!(fake.calls().len(), 1);

    let dir = temp_repo("bad-verdict");
    write_config(&dir, "fno-review-bot", "GH_REVIEW_BOT_TOKEN");
    let fake = GhFake::new(vec![view_answer()]);
    let answer = publish(
        &json!({"pr_number": 931, "head_sha": "abc123", "verdict": "comment",
                    "reviewer": "r", "cwd": dir.to_string_lossy(), "dry_run": false}),
        &fake,
        &|_| Some("tok-123".to_string()),
    );
    assert_eq!(answer.status, "refused");
    assert!(answer.reason.contains("unmappable verdict"));
    assert_eq!(fake.calls().len(), 1);

    let dir = temp_repo("dry");
    write_config(&dir, "fno-review-bot", "GH_REVIEW_BOT_TOKEN");
    let fake = GhFake::new(vec![view_answer()]);
    let answer = publish(
        &json!({"pr_number": 931, "head_sha": "abc123", "verdict": "pass",
                    "reviewer": "r", "cwd": dir.to_string_lossy(), "dry_run": true}),
        &fake,
        &|_| Some("tok-123".to_string()),
    );
    assert_eq!(answer.status, "skipped");
    assert_eq!(answer.event, Some("APPROVE"));
    assert!(answer.reason.starts_with("dry-run: would post APPROVE"));
    assert_eq!(answer.exit(), 0);
    assert_eq!(fake.calls().len(), 1);

    let dir = temp_repo("post-fail");
    write_config(&dir, "fno-review-bot", "GH_REVIEW_BOT_TOKEN");
    let fake = GhFake::new(vec![
        view_answer(),
        GhOut {
            ok: false,
            code: 1,
            stdout: String::new(),
            stderr: "HTTP 403: Not Allowed".to_string(),
        },
    ]);
    let answer = publish(
        &json!({"pr_number": 931, "head_sha": "abc123", "verdict": "pass",
                    "reviewer": "r", "cwd": dir.to_string_lossy(), "dry_run": false}),
        &fake,
        &|_| Some("tok-123".to_string()),
    );
    assert_eq!(answer.status, "failed");
    assert_eq!(answer.stderr.as_deref(), Some("HTTP 403: Not Allowed"));
    assert_eq!(answer.exit(), 1);

    let posted = Answer::done(
        "posted",
        "posted APPROVE as b on #1 (reviewDecision=APPROVED)",
    );
    assert_eq!(posted.exit(), 0);
    let dry = Answer::done("skipped", "dry-run: would post APPROVE as b");
    assert_eq!(dry.exit(), 0);
    let no_att = Answer::done(
        "skipped",
        "no review attestation for HEAD or its branch; pass --verdict explicitly",
    );
    assert_eq!(no_att.exit(), 2);
    let refused = Answer::done("refused", "bot identity b is the PR author");
    assert_eq!(refused.exit(), 1);
}

/// The idempotency scan fails closed: a reviews-list read that errors
/// (403 rate limit, truncated paginate) answers failed and fires no POST.
/// The fall-through used to re-post the identical round on every stop.
#[test]
fn failed_list_read_posts_nothing() {
    let dir = temp_repo("round-list-fail");
    let journal = dir.join("events.jsonl");
    std::fs::write(
            &journal,
            "{\"type\":\"review_attestation\",\"ts\":\"2026-11-07T10:00:00Z\",\"data\":{\"reviewer\":\"code-review\",\"head_sha\":\"head1\",\"verdict\":\"pass\",\"branch\":\"feat/x\",\"findings\":[]}}\n",
        )
        .unwrap();
    let view = GhOut {
            ok: true,
            code: 0,
            stdout: r#"{"number": 931, "headRefOid": "head1", "headRefName": "feat/x", "url": "https://github.com/o/r/pull/931"}"#.to_string(),
            stderr: String::new(),
        };
    let fake = GhFake::new(vec![
        view,
        GhOut {
            ok: false,
            code: 1,
            stdout: String::new(),
            stderr: "HTTP 403: API rate limit exceeded".to_string(),
        },
    ]);
    let answer = publish_round(
        &json!({"pr_number": 931, "cwd": dir.to_string_lossy()}),
        &fake,
        &[journal],
    );
    assert_eq!(answer.status, "failed");
    assert!(answer.reason.contains("list reviews failed"));
    assert!(answer.reason.contains("HTTP 403"));
    // Two calls ran (view + list) and neither is a POST: the call log
    // proves the absence.
    let calls = fake.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|c| !c.contains(&"-X".to_string())));
}

/// Both arms of the re-pin, one table. A history rewrite before the first
/// push leaves the attested sha out of the PR, so the pinned POST draws a
/// refusal. A named 4xx is GitHub answering no: the round re-posts once at the
/// PR head and names both shas, because the pin and the thing reviewed are
/// then two different commits. A named 5xx is GitHub itself failing, so the
/// round keeps its failure and fires no second POST at another commit.
#[test]
fn the_repin_moves_the_pin_only_on_a_named_client_refusal() {
    for (stderr, repins, want_status) in [
        ("gh: Unprocessable Entity (HTTP 422)", true, "stale-posted"),
        ("gh: Server Error (HTTP 502)", false, "failed"),
    ] {
        let dir = temp_repo(if repins { "repin" } else { "no-repin" });
        let journal = dir.join("events.jsonl");
        std::fs::write(
                &journal,
                "{\"type\":\"review_attestation\",\"ts\":\"2026-11-07T10:00:00Z\",\"data\":{\"reviewer\":\"code-review\",\"head_sha\":\"gone111\",\"verdict\":\"pass\",\"branch\":\"feat/x\",\"findings\":[]}}\n",
            )
            .unwrap();
        let mut answers = vec![
            GhOut {
                ok: true,
                code: 0,
                stdout: r#"{"number": 931, "headRefOid": "head222", "headRefName": "feat/x", "url": "https://github.com/o/r/pull/931"}"#.to_string(),
                stderr: String::new(),
            },
            GhOut {
                ok: true,
                code: 0,
                stdout: "[]".to_string(),
                stderr: String::new(),
            },
            GhOut {
                ok: false,
                code: 1,
                stdout: String::new(),
                stderr: stderr.to_string(),
            },
        ];
        if repins {
            answers.push(GhOut {
                ok: true,
                code: 0,
                stdout: r#"{"id": 7, "html_url": "https://github.com/o/r/pull/931#pullrequestreview-7"}"#
                    .to_string(),
                stderr: String::new(),
            });
        }
        let fake = GhFake::new(answers);
        let answer = publish_round(
            &json!({"pr_number": 931, "cwd": dir.to_string_lossy()}),
            &fake,
            &[journal],
        );
        // The call log is the proof: it counts the POSTs and names the pin
        // each one carried, so a repeat of the refused pin cannot pass as a
        // re-pin.
        let calls = fake.calls();
        let posts: Vec<&Vec<String>> = calls
            .iter()
            .filter(|c| c.contains(&"-X".to_string()))
            .collect();
        assert_eq!(answer.status, want_status, "{stderr}");
        assert_eq!(posts.len(), usize::from(repins) + 1, "{stderr}");
        assert!(
            posts
                .first()
                .is_some_and(|p| p.iter().any(|a| a == "commit_id=gone111")),
            "{stderr}"
        );
        if repins {
            assert!(
                posts
                    .get(1)
                    .is_some_and(|p| p.iter().any(|a| a == "commit_id=head222")),
                "{stderr}"
            );
            assert!(answer.reason.contains("head222"), "{}", answer.reason);
            assert!(answer.reason.contains("gone111"), "{}", answer.reason);
        }
    }
}

/// The review body and the inline comments, on each visibility answer. An old
/// finding shows in full only on a repo GitHub names private; a public repo
/// and an unread one show the count and no byte of the finding. The round
/// still counts it, and the held text reaches the backlog once.
#[test]
fn an_old_finding_stays_off_a_pr_that_is_not_private() {
    let ok = |stdout: &str| GhOut {
        ok: true,
        code: 0,
        stdout: stdout.to_string(),
        stderr: String::new(),
    };
    let refused = || GhOut {
        ok: false,
        code: 1,
        stdout: String::new(),
        stderr: "gh: Not Found (HTTP 404)".to_string(),
    };
    for (tag, repo, shows_old) in [
        ("held-public", ok(r#"{"private": false}"#), false),
        ("held-unread", refused(), false),
        ("held-private", ok(r#"{"private": true}"#), true),
    ] {
        let dir = temp_repo(tag);
        let journal = dir.join("events.jsonl");
        let row = json!({"type": "review_attestation", "ts": "2026-11-07T10:00:00Z", "data": {
        "reviewer": "code-review", "head_sha": "head1", "verdict": "fail", "branch": "feat/x",
        "findings": [
            {"finding_key": "src/old.rs:7:correctness", "category": "correctness",
             "summary": "OLD-FAULT", "pre_existing": true},
            {"finding_key": "src/untagged.rs:8:security", "category": "security",
             "summary": "UNTAGGED-FAULT", "pre_existing": null},
            {"finding_key": "src/new.rs:9:security", "category": "security",
             "summary": "NEW-FAULT", "pre_existing": false},
        ]}});
        std::fs::write(&journal, format!("{row}\n")).unwrap();
        let fake = GhFake::new(vec![
            ok(
                r#"{"number": 931, "headRefOid": "head1", "headRefName": "feat/x", "url": "https://github.com/o/r/pull/931"}"#,
            ),
            ok("[]"),
            repo,
            post_ok(),
            post_ok(),
            post_ok(),
            post_ok(),
        ]);
        let payload = json!({"pr_number": 931, "cwd": dir.to_string_lossy()});
        let journals = [journal];
        let answer = publish_round(&payload, &fake, &journals);
        assert_eq!(answer.status, "posted", "{tag}");

        let calls: Vec<String> = fake.calls().iter().map(|c| c.join(" ")).collect();
        let sent = |route: &str| -> Vec<&String> {
            calls
                .iter()
                .filter(|c| c.contains("POST") && c.contains(route))
                .collect()
        };
        let (review, inline) = (sent("/reviews"), sent("/comments"));
        assert_eq!(review.len(), 1, "{tag}");
        assert!(review.iter().all(|c| c.contains("findings=3")), "{tag}");
        assert_eq!(inline.len(), if shows_old { 3 } else { 1 }, "{tag}");
        for (route, texts) in [("review", &review), ("inline", &inline)] {
            let has = |word: &str| texts.iter().any(|t| t.contains(word));
            assert!(has("NEW-FAULT"), "{tag} {route}");
            for word in ["OLD-FAULT", "UNTAGGED-FAULT", "old.rs", "untagged.rs"] {
                assert_eq!(has(word), shows_old, "{tag} {route} {word}");
            }
        }
        let counted = review
            .iter()
            .any(|c| c.contains("2 older findings are held privately."));
        assert_eq!(counted, !shows_old, "{tag}");

        // A repeat call posts nothing and still names what is held, so a
        // filing that was cut off runs again.
        let view = r#"{"number": 931, "headRefOid": "head1", "headRefName": "feat/x", "url": "https://github.com/o/r/pull/931"}"#;
        let visibility = format!(r#"{{"private": {shows_old}}}"#);
        let again = GhFake::new(vec![
            ok(view),
            ok(&round_marker("feat/x", "head1")),
            ok(&visibility),
        ]);
        let repeat = publish_round(&payload, &again, &journals);
        assert_eq!(repeat.status, "already-posted", "{tag}");
        assert_eq!(repeat.held.len(), answer.held.len(), "{tag}");

        let filed = std::sync::Mutex::new(Vec::new());
        let known = ["review-finding:src/untagged.rs:8:security".to_string()].into();
        let repo = Path::new("/paired/repo");
        let receipt = held_findings::file_held(&answer.held, "head1", repo, Some(known), &|args| {
            let ParsedIdea::Args(idea) = parse_idea(args) else {
                panic!("the filing did not parse: {args:?}");
            };
            assert_eq!(idea.add.cwd.as_deref(), Some("/paired/repo"));
            filed.lock().unwrap().push(args.join(" "));
            Ok(())
        });
        let filed = filed.into_inner().unwrap();
        assert_eq!(filed.len(), usize::from(!shows_old), "{tag}: {receipt}");
        assert!(filed.iter().all(|args| args.contains("OLD-FAULT")), "{tag}");
        if !shows_old {
            let refused = held_findings::file_held(
                &answer.held,
                "head1",
                repo,
                Some(Default::default()),
                &|_| Err(std::io::Error::other("backlog busy")),
            );
            assert!(refused.contains("2 NOT filed"), "{refused}");
        }
    }
}
