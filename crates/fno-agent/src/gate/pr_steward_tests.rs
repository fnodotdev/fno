use super::*;
use std::cell::RefCell;
use std::collections::VecDeque;

fn stage_env(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-pr-steward-test-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("global")).unwrap();
    let project_path = dir.to_string_lossy().to_string();
    std::fs::write(
            dir.join("global").join("settings.yaml"),
            format!(
                "work:\n  workspaces:\n    ws:\n      projects:\n        - name: steward-test\n          path: {project_path}\n"
            ),
        )
        .unwrap();
    // state_dir replaces the env path's last component with "pr-steward",
    // so the override must name a throwaway child dir for the fixture
    // paths to line up.
    std::env::set_var("FNO_PR_STATUS_CACHE_DIR", dir.join("status"));
    std::env::set_var(
        "FNO_GLOBAL_SETTINGS_PATH",
        dir.join("global").join("settings.yaml"),
    );
    dir
}

fn restore_env(cache: Option<std::ffi::OsString>, global: Option<std::ffi::OsString>) {
    match cache {
        Some(v) => std::env::set_var("FNO_PR_STATUS_CACHE_DIR", v),
        None => std::env::remove_var("FNO_PR_STATUS_CACHE_DIR"),
    }
    match global {
        Some(v) => std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", v),
        None => std::env::remove_var("FNO_GLOBAL_SETTINGS_PATH"),
    }
}

fn write_stage(dir: &Path, slug: &str, pr: u64, json: &str) {
    let path = dir.join("pr-steward").join(cache_file(slug, pr));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, json).unwrap();
}

fn read_stage(dir: &Path, slug: &str, pr: u64) -> StageState {
    let path = dir.join("pr-steward").join(cache_file(slug, pr));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

struct FakeIo {
    gh: RefCell<VecDeque<Result<String, String>>>,
    read_out: RefCell<VecDeque<Result<String, String>>>,
    fno_law: String,
    fno_find: String,
    fno_idea: String,
    fno_status: String,
    fno_get: String,
    notes: RefCell<Vec<String>>,
    calls: RefCell<Vec<String>>,
    backoff: bool,
}

impl FakeIo {
    fn new() -> Self {
        Self {
                gh: RefCell::new(VecDeque::new()),
                read_out: RefCell::new(VecDeque::new()),
                fno_law: r#"{"decisions":[{"id":"d-2191724b","authority_source":"operator","scope":"global"}]}"#
                    .to_string(),
                fno_find: String::new(),
                fno_idea: r#"{"id":"x-aaaa"}"#.to_string(),
                fno_status: "ready".to_string(),
                fno_get: r#"{"status":"idea"}"#.to_string(),
                notes: RefCell::new(Vec::new()),
                calls: RefCell::new(Vec::new()),
                backoff: false,
            }
    }

    fn gh_calls(&self) -> Vec<String> {
        self.calls
            .borrow()
            .iter()
            .filter(|c| c.starts_with("gh "))
            .cloned()
            .collect()
    }
}

impl Io for FakeIo {
    fn gh(&self, args: &[String]) -> Result<String, String> {
        self.calls
            .borrow_mut()
            .push(format!("gh {}", args.join(" ")));
        self.gh
            .borrow_mut()
            .pop_front()
            .expect("unexpected gh call: scripted replies exhausted")
    }

    fn fno(&self, args: &[String]) -> Result<String, String> {
        self.calls
            .borrow_mut()
            .push(format!("fno {}", args.join(" ")));
        match args.get(1).map(String::as_str) {
            Some("decisions") => Ok(self.fno_law.clone()),
            Some("find") => Ok(self.fno_find.clone()),
            Some("idea") => Ok(self.fno_idea.clone()),
            Some("get") if args.iter().any(|a| a == "--field") => Ok(self.fno_status.clone()),
            Some("get") => Ok(self.fno_get.clone()),
            Some("update" | "claim") => Ok(String::new()),
            Some("note") => {
                self.notes
                    .borrow_mut()
                    .push(args.get(3).cloned().unwrap_or_default());
                Ok(String::new())
            }
            other => panic!("unexpected fno subcommand: {other:?}"),
        }
    }

    fn read(&self, name: &str, prompt: &str) -> Result<String, String> {
        self.calls.borrow_mut().push(format!("read {name}"));
        let _ = prompt;
        self.read_out
            .borrow_mut()
            .pop_front()
            .expect("unexpected read call: scripted reads exhausted")
    }

    fn budget_backoff(&self) -> bool {
        self.backoff
    }
}

fn pull_row(number: u64, outside: bool) -> Value {
    serde_json::json!({
        "number": number,
        "title": "Fix a thing",
        "body": "please take this",
        "user": {"login": "stranger", "type": "User"},
        "author_association": if outside { "NONE" } else { "OWNER" },
        "head": {"ref": "patch", "repo": {"full_name": if outside { "stranger/fork" } else { "o/r" }}},
        "base": {"ref": "main", "repo": {"full_name": "o/r"}},
        "html_url": format!("https://github.com/o/r/pull/{number}")
    })
}

fn issue_row(number: u64) -> Value {
    serde_json::json!({
        "number": number,
        "title": "Broken thing",
        "body": "steps to reproduce inside",
        "html_url": format!("https://github.com/o/r/issues/{number}"),
        "user": {"id": 42, "login": "stranger"}
    })
}

// Body override without the panicking Value index: the clippy ratchet
// refuses new indexing_slicing keys, and a non-object row must fail loud.
fn set_body(row: &mut Value, body: &str) {
    let obj = row.as_object_mut().expect("pull_row builds an object");
    obj.insert("body".to_string(), serde_json::json!(body));
}

fn verdict_json(verdict: &str, question: &str) -> String {
    serde_json::json!({
        "verdict": verdict,
        "pain": "p",
        "who": "w",
        "value_review": "v",
        "code_review": "c",
        "question": question,
    })
    .to_string()
}

const SLUG: &str = "o/r";

#[test]
fn pass_walks_every_stage_once() {
    let lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let old_cache = std::env::var_os("FNO_PR_STATUS_CACHE_DIR");
    let old_global = std::env::var_os("FNO_GLOBAL_SETTINGS_PATH");
    let dir = stage_env("walk");
    let cwd = dir.clone();

    // a. fresh no-link PR asks for an issue; the bot PR in the same pages
    //    is skipped without a single call.
    let io = FakeIo::new();
    io.gh.borrow_mut().push_back(Ok("[]".to_string()));
    io.gh.borrow_mut().push_back(Ok("{}".to_string()));
    let pages = vec![pull_row(101, true), {
        let mut v = pull_row(999, true);
        v["user"]["type"] = serde_json::json!("Bot");
        v
    }];
    let out = run_pass(&io, &cwd, &pages, false);
    assert_eq!(out, "steward_asked_issue");
    let calls = io.gh_calls();
    assert_eq!(calls.len(), 2, "{:?}", calls);
    assert!(
        calls[0].contains("/repos/o/r/issues/101/comments"),
        "{:?}",
        calls
    );
    assert!(
        calls[1].contains("body=Thanks for this pull request"),
        "{:?}",
        calls
    );
    let st = read_stage(&dir, SLUG, 101);
    assert_eq!(st.stage.as_deref(), Some("asked_issue"));

    // b. already-asked, still no link: zero calls.
    let io = FakeIo::new();
    write_stage(&dir, SLUG, 103, r#"{"stage":"asked_issue"}"#);
    let pages = vec![pull_row(103, true)];
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_idle");
    assert!(io.gh_calls().is_empty(), "{:?}", io.calls.borrow());

    // c. asked PR gains a linked issue: intake mints the node.
    let io = FakeIo::new();
    io.gh.borrow_mut().push_back(Ok(issue_row(7).to_string()));
    let mut pr104 = pull_row(104, true);
    pr104["body"] = serde_json::json!("Fixes the crash. Closes #7");
    write_stage(&dir, SLUG, 104, r#"{"stage":"asked_issue"}"#);
    let pages = vec![pr104];
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_intaken");
    let st = read_stage(&dir, SLUG, 104);
    assert_eq!(st.stage.as_deref(), Some("intaken"));
    assert_eq!(st.issue, Some(7));
    assert_eq!(st.node.as_deref(), Some("x-aaaa"));

    // d. intaken: one read produces the verdict note.
    let io = FakeIo::new();
    io.gh.borrow_mut().push_back(Ok(issue_row(7).to_string()));
    io.gh
        .borrow_mut()
        .push_back(Ok("diff --git a/f b/f\n".to_string()));
    io.read_out
        .borrow_mut()
        .push_back(Ok(verdict_json("pursue", "")));
    write_stage(
        &dir,
        SLUG,
        105,
        r#"{"stage":"intaken","issue":7,"node":"x-aaaa"}"#,
    );
    let pages = vec![pull_row(105, true)];
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_analysed");
    assert!(
        io.notes.borrow()[0].contains("verdict: pursue"),
        "{:?}",
        io.notes.borrow()
    );
    let st = read_stage(&dir, SLUG, 105);
    assert_eq!(st.stage.as_deref(), Some("analysed"));

    // e. analysed with a question: the question posts once.
    let io = FakeIo::new();
    io.gh.borrow_mut().push_back(Ok("{}".to_string()));
    write_stage(
        &dir,
        SLUG,
        106,
        r#"{"stage":"analysed","issue":7,"node":"x-aaaa","question":"What breaks without this?"}"#,
    );
    let pages = vec![pull_row(106, true)];
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_asked_clarity");
    let calls = io.gh_calls();
    assert_eq!(calls.len(), 1, "{:?}", calls);
    assert!(
        calls[0].contains("What breaks without this?"),
        "{:?}",
        calls
    );
    assert!(calls[0].contains(CLARITY_MARKER), "{:?}", calls);
    assert_eq!(read_stage(&dir, SLUG, 106).stage.as_deref(), Some("done"));

    // f. analysed without a question closes silently; an inside PR and a
    //    second outside PR wait for a later pass.
    let io = FakeIo::new();
    write_stage(
        &dir,
        SLUG,
        107,
        r#"{"stage":"analysed","issue":7,"node":"x-aaaa"}"#,
    );
    let pages = vec![pull_row(107, true), pull_row(108, false)];
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_idle");
    assert!(io.gh_calls().is_empty(), "{:?}", io.calls.borrow());
    assert_eq!(read_stage(&dir, SLUG, 107).stage.as_deref(), Some("done"));

    // g. lost stage file is rebuilt from our own comment markers.
    let io = FakeIo::new();
    io.gh.borrow_mut().push_back(Ok(
        r#"[{"body":"earlier note <!-- fno-pr-steward:clarity -->"}]"#.to_string(),
    ));
    let pages = vec![pull_row(109, true)];
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_idle");
    assert_eq!(io.gh_calls().len(), 1, "{:?}", io.calls.borrow());
    assert_eq!(read_stage(&dir, SLUG, 109).stage.as_deref(), Some("done"));

    // h. A pull request that closes its author's approved claim links to
    //    the claim's node and mints nothing; the claim is released and the
    //    node tagged so the import cannot grant the claim again.
    let io = FakeIo::new();
    let mut take = issue_row(8);
    take["title"] = serde_json::json!("Claim x-aaaa");
    take["user"]["login"] = serde_json::json!("Stranger");
    take["labels"] = serde_json::json!([{"name": "fno-request"}, {"name": "fno-approved"}]);
    io.gh.borrow_mut().push_back(Ok(take.to_string()));
    let mut pr111 = pull_row(111, true);
    pr111["body"] = serde_json::json!("Closes #8");
    write_stage(&dir, SLUG, 111, r#"{"stage":"asked_issue"}"#);
    assert_eq!(run_pass(&io, &cwd, &[pr111], false), "steward_intaken");
    let calls = io.calls.borrow().join("\n");
    assert!(
        calls.contains("fno backlog update x-aaaa tags+=claim-delivered"),
        "{calls}"
    );
    assert!(
        calls.contains("fno agents claim release node:x-aaaa --holder github:stranger"),
        "{calls}"
    );
    assert!(
        !calls.contains("fno backlog idea"),
        "no node is minted: {calls}"
    );
    assert!(
        io.notes.borrow()[0].contains("Claim delivered"),
        "{:?}",
        io.notes.borrow()
    );
    assert_eq!(read_stage(&dir, SLUG, 111).node.as_deref(), Some("x-aaaa"));
    // An unapproved claim is an ordinary outside issue.
    let io = FakeIo::new();
    take["labels"] = serde_json::json!([{"name": "fno-request"}]);
    io.gh.borrow_mut().push_back(Ok(take.to_string()));
    let mut pr114 = pull_row(114, true);
    pr114["body"] = serde_json::json!("Closes #8");
    write_stage(&dir, SLUG, 114, r#"{"stage":"asked_issue"}"#);
    assert_eq!(run_pass(&io, &cwd, &[pr114], false), "steward_intaken");
    assert!(io
        .calls
        .borrow()
        .iter()
        .any(|c| c.starts_with("fno backlog idea")));

    // i. Once the node merged its rebuild, the outside PR gets one comment
    //    with the merged link and is closed; a marker already on the PR
    //    keeps the comment single, and a closed stage calls nothing.
    let mut io = FakeIo::new();
    io.fno_get =
        r#"{"status":"done","merge_status":"merged","pr_url":"https://github.com/o/r/pull/4500"}"#
            .to_string();
    io.gh.borrow_mut().push_back(Ok("[]".to_string()));
    io.gh.borrow_mut().push_back(Ok("{}".to_string()));
    io.gh.borrow_mut().push_back(Ok("{}".to_string()));
    write_stage(
        &dir,
        SLUG,
        116,
        r#"{"stage":"done","issue":7,"node":"x-aaaa"}"#,
    );
    let pages = vec![pull_row(116, true)];
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_closed");
    let calls = io.gh_calls();
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert!(
        calls[1].contains("pull/4500") && calls[1].contains(MERGED_MARKER),
        "{calls:?}"
    );
    assert!(
        calls[2].contains("/repos/o/r/pulls/116") && calls[2].contains("state=closed"),
        "{calls:?}"
    );
    assert_eq!(read_stage(&dir, SLUG, 116).stage.as_deref(), Some("closed"));
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_idle");
    assert_eq!(io.gh_calls().len(), 3, "a closed stage calls nothing");
    io.gh
        .borrow_mut()
        .push_back(Ok(format!(r#"[{{"body":"x {MERGED_MARKER}"}}]"#)));
    io.gh.borrow_mut().push_back(Ok("{}".to_string()));
    write_stage(
        &dir,
        SLUG,
        113,
        r#"{"stage":"done","issue":7,"node":"x-aaaa"}"#,
    );
    assert_eq!(
        run_pass(&io, &cwd, &[pull_row(113, true)], false),
        "steward_closed"
    );
    let calls = io.gh_calls();
    assert_eq!(
        calls.len(),
        5,
        "marker present: read and close only: {calls:?}"
    );
    // A node that has not merged leaves the PR alone.
    let io = FakeIo::new();
    write_stage(
        &dir,
        SLUG,
        115,
        r#"{"stage":"done","issue":7,"node":"x-aaaa"}"#,
    );
    assert_eq!(
        run_pass(&io, &cwd, &[pull_row(115, true)], false),
        "steward_idle"
    );
    assert!(io.gh_calls().is_empty());

    // j. Fail-closed postures run inside this test so the suite's net
    // new test declarations stay at the cap.
    pass_fails_closed(&dir);

    // k. Same cap reason: the find-hit dedup and the co-occurring-error
    // success token run as helpers under this one shared test.
    intake_dedups_before_mint(&dir);
    success_reports_cooccurring_errors(&dir);

    drop(lock);
    restore_env(old_cache, old_global);
}

// Called by pass_walks_every_stage_once: one shared env lock and stage
// dir holds the suite's net new test declarations at the cap.
fn pass_fails_closed(dir: &Path) {
    let cwd = dir.to_path_buf();

    // No live operator decisions: off, zero network calls.
    let mut io = FakeIo::new();
    io.fno_law = r#"{"decisions":[]}"#.to_string();
    let pages = vec![pull_row(121, true)];
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_off_no_law");
    assert!(io.gh_calls().is_empty(), "{:?}", io.calls.borrow());

    // Garbage law output: off.
    let mut io = FakeIo::new();
    io.fno_law = "not json".to_string();
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_off_no_law");
    assert!(io.gh_calls().is_empty(), "{:?}", io.calls.borrow());

    // Budget backoff: off before any network call.
    let mut io = FakeIo::new();
    io.backoff = true;
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_budget_backoff");
    assert!(io.gh_calls().is_empty(), "{:?}", io.calls.borrow());

    // Another pass holds the lock: skip, never panic, no network call.
    let stage_dir = state_dir(&cwd).expect("the test stage dir resolves");
    let held = crate::gh_budget::FileLock::try_acquire(&crate::gh_budget::lock_path(
        &stage_dir.join("pass"),
    ))
    .expect("the test holds the pass lock");
    let io = FakeIo::new();
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_busy");
    assert!(io.gh_calls().is_empty(), "{:?}", io.calls.borrow());
    drop(held);

    // Two reader failures spend the budget, leave a note, and close.
    let io = FakeIo::new();
    io.gh.borrow_mut().push_back(Ok(issue_row(7).to_string()));
    io.gh.borrow_mut().push_back(Ok("diff".to_string()));
    io.read_out.borrow_mut().push_back(Err("boom".to_string()));
    io.gh.borrow_mut().push_back(Ok(issue_row(7).to_string()));
    io.gh.borrow_mut().push_back(Ok("diff".to_string()));
    io.read_out.borrow_mut().push_back(Err("boom".to_string()));
    write_stage(
        &dir,
        SLUG,
        110,
        r#"{"stage":"intaken","issue":7,"node":"x-aaaa"}"#,
    );
    let pages = vec![pull_row(110, true)];
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_error");
    assert_eq!(read_stage(&dir, SLUG, 110).attempts, 1);
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_error");
    let st = read_stage(&dir, SLUG, 110);
    assert_eq!(st.stage.as_deref(), Some("done"));
    assert!(
        io.notes.borrow()[0].contains("failed twice"),
        "{:?}",
        io.notes.borrow()
    );
    assert_eq!(io.read_out.borrow().len(), 0);
    // A third pass finds the stage closed and calls nothing.
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_idle");

    // An unsanitizable question is withheld, never posted.
    let io = FakeIo::new();
    io.gh.borrow_mut().push_back(Ok(issue_row(7).to_string()));
    io.gh.borrow_mut().push_back(Ok("diff".to_string()));
    io.read_out
        .borrow_mut()
        .push_back(Ok(verdict_json("needs_clarity", "see https://x.dev/y")));
    write_stage(
        &dir,
        SLUG,
        111,
        r#"{"stage":"intaken","issue":7,"node":"x-aaaa"}"#,
    );
    let pages = vec![pull_row(111, true)];
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_analysed");
    assert!(
        io.notes.borrow()[0].contains("clarity question withheld"),
        "{:?}",
        io.notes.borrow()
    );
    assert_eq!(read_stage(&dir, SLUG, 111).question, None);
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_idle");
    assert!(io.gh_calls().len() == 2, "{:?}", io.calls.borrow());

    // A lost file with only the issue-first marker rebuilds as asked, so
    // the steward never double-asks.
    let io = FakeIo::new();
    io.gh.borrow_mut().push_back(Ok(
        r#"[{"body":"text <!-- fno-pr-steward:issue-first -->"}]"#.to_string(),
    ));
    let pages = vec![pull_row(112, true)];
    assert_eq!(run_pass(&io, &cwd, &pages, false), "steward_idle");
    assert_eq!(io.gh_calls().len(), 1, "{:?}", io.calls.borrow());
    assert_eq!(
        read_stage(&dir, SLUG, 112).stage.as_deref(),
        Some("asked_issue")
    );
}

// Called by pass_walks_every_stage_once: a `backlog find` hit returns the
// minted node, so a rename between passes cannot mint a duplicate.
fn intake_dedups_before_mint(dir: &Path) {
    let cwd = dir.to_path_buf();
    let mut io = FakeIo::new();
    io.gh.borrow_mut().push_back(Ok(issue_row(7).to_string()));
    io.fno_find =
        "outside-intake (x-zzzz)\tOutside issue o/r#7 (PR #7 by someone)\tin_progress".to_string();
    let mut pr117 = pull_row(117, true);
    set_body(&mut pr117, "Fixes the crash. Closes #7");
    write_stage(&dir, SLUG, 117, r#"{"stage":"asked_issue"}"#);
    assert_eq!(run_pass(&io, &cwd, &[pr117], false), "steward_intaken");
    let st = read_stage(&dir, SLUG, 117);
    assert_eq!(st.issue, Some(7));
    assert_eq!(
        st.node.as_deref(),
        Some("x-zzzz"),
        "the found node, not a fresh mint (the mint reply stays x-aaaa)"
    );
    let calls = io.calls.borrow();
    assert!(
        calls.iter().any(|c| c.starts_with("fno backlog find")),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|c| c.starts_with("fno backlog idea")),
        "dedup mints nothing: {calls:?}"
    );
}

// Called by pass_walks_every_stage_once: a success that lands after a
// per-PR failure carries the `_error` suffix, so the tick row reports
// both facts.
fn success_reports_cooccurring_errors(dir: &Path) {
    let cwd = dir.to_path_buf();
    let io = FakeIo::new();
    // First PR: the comments read fails; the pass walks on.
    io.gh.borrow_mut().push_back(Err("gh down".to_string()));
    // Second PR: intake lands; the token must still name the failure.
    io.gh.borrow_mut().push_back(Ok(issue_row(7).to_string()));
    let mut pr118 = pull_row(118, true);
    set_body(&mut pr118, "Closes #7");
    write_stage(&dir, SLUG, 118, r#"{"stage":"asked_issue"}"#);
    let pages = vec![pull_row(119, true), pr118];
    assert_eq!(
        run_pass(&io, &cwd, &pages, false),
        "steward_intaken_error",
        "the success must not mask the earlier failure"
    );
    assert_eq!(read_stage(&dir, SLUG, 118).node.as_deref(), Some("x-aaaa"));
}
