use super::*;
use crate::bounded_cmd::OutputBounded;
use crate::pr_status_facts::GhReply;
use crate::trust_store::Grant;
use std::process::Command;

const SESSION: &str = "s-1";
const REPO: &str = "github.com/example/app";
const BRANCH: &str = "feature/x-aaaa-thing";
const PR: &str = "https://github.com/example/app/pull/7";

/// GitHub's one answer: a PR body.
struct FakeGh(Value);

impl GhProbe for FakeGh {
    fn run_gh(&self, _cwd: &Path, _args: &[String]) -> GhReply {
        Ok((true, self.0.to_string(), String::new()))
    }
}

/// A state root where `s-1` was spawned on `x-aaaa`, a checkout with one
/// commit on its branch, and the repo's remote.
struct Fixture {
    dir: tempfile::TempDir,
    remote: String,
    base: String,
    head: String,
    gh: FakeGh,
    projects: Vec<String>,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output_bounded(60)
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("w");
        let remotes = dir.path().join("remotes");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::create_dir_all(remotes.join("github.com/example")).unwrap();
        git(&checkout, &["init", "-q"]);
        for (key, value) in [
            ("user.email", "scratch@example.com"),
            ("user.name", "scratch"),
            ("commit.gpgsign", "false"),
        ] {
            git(&checkout, &["config", key, value]);
        }
        let mut fixture = Self {
            remote: format!("file://{}/", remotes.display()),
            dir,
            base: String::new(),
            head: String::new(),
            gh: FakeGh(Value::Null),
            projects: vec![REPO.to_string()],
        };
        fixture.base = fixture.commit("old");
        let bare = remotes.join(format!("{REPO}.git"));
        git(
            &checkout,
            &["clone", "-q", "--bare", ".", bare.to_str().unwrap()],
        );
        // Plain git then shows this file as binary and hides its change.
        std::fs::write(checkout.join(".gitattributes"), "a.txt -diff\n").unwrap();
        fixture.head = fixture.commit("new");
        let grant: Grant = serde_json::from_value(json!({
            "approved": true, "source": "config",
            "recorded_by": "spawn", "recorded_at": "2026-12-23T00:00:00Z",
        }))
        .unwrap();
        let store = fixture.store();
        store.grant("x-aaaa", "claude", SESSION, &grant).unwrap();
        fixture
    }

    fn checkout(&self) -> PathBuf {
        self.dir.path().join("w")
    }

    fn commit(&self, text: &str) -> String {
        let checkout = self.checkout();
        std::fs::write(checkout.join("a.txt"), format!("{text}\n")).unwrap();
        git(&checkout, &["add", "."]);
        git(&checkout, &["commit", "-q", "-m", text]);
        git(&checkout, &["rev-parse", "HEAD"])
    }

    /// The file of one object in the checkout.
    fn loose(&self, name: &str) -> PathBuf {
        let id = git(&self.checkout(), &["rev-parse", name]);
        let (folder, file) = id.split_at(2);
        self.checkout().join(".git/objects").join(folder).join(file)
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn store(&self) -> TrustStore {
        TrustStore::open_at(&self.root()).unwrap()
    }

    fn ask_as(&self, proven: Option<&str>, params: &Value) -> Result<Answer, String> {
        let root = self.root();
        let broker = Broker {
            root: &root,
            remote: &self.remote,
            gh: &self.gh,
            proven: &|_| proven.map(str::to_string),
            is_project: &|repo| self.projects.iter().any(|known| known == repo),
        };
        loop {
            match broker.answer(params) {
                // Another test holds the one build slot.
                Err(BrokerError::Busy) => std::thread::sleep(Duration::from_millis(50)),
                answer => return answer.map_err(|error| error.to_string()),
            }
        }
    }

    fn ask(&self, params: &Value) -> Result<Answer, String> {
        self.ask_as(None, params)
    }

    fn diff(&self) -> Value {
        json!({
            "ask": "diff", "session": SESSION, "repo": REPO, "branch": BRANCH,
            "head": self.head, "objects": self.checkout().join(".git/objects"),
        })
    }

    /// Which commits the head adds to the base branch.
    fn covered(&self) -> Value {
        let base = git(&self.checkout(), &["symbolic-ref", "--short", "HEAD"]);
        json!({
            "ask": "covered", "session": SESSION, "branch": BRANCH,
            "objects": self.checkout().join(".git/objects"),
            "question": {
                "repo": REPO, "base": base, "base_seen": "", "from": [], "head": self.head,
                "about": "commits",
            },
        })
    }

    fn review(&self, passed: bool, findings: Value) -> Value {
        json!({
            "ask": "review", "session": SESSION, "repo": REPO, "branch": BRANCH,
            "head": self.head, "reviewer": "code-review", "passed": passed,
            "findings": findings, "verdict": "pass", "recorded_by": "self",
        })
    }
}

fn with(mut params: Value, key: &str, value: Value) -> Value {
    let fields = params.as_object_mut().unwrap();
    fields.insert(key.to_string(), value);
    params
}

fn served(answer: &Answer) -> String {
    String::from_utf8(STANDARD.decode(&answer.diff).unwrap()).unwrap()
}

#[test]
fn a_served_diff_runs_nothing_from_the_checkout_and_hides_no_file() {
    let fixture = Fixture::new();
    let checkout = fixture.checkout();
    let ran = fixture.dir.path().join("ran");
    let external = format!("touch '{}' #", ran.display());
    git(&checkout, &["config", "diff.external", &external]);
    std::fs::create_dir_all(checkout.join(".git/info")).unwrap();
    std::fs::write(checkout.join(".git/info/attributes"), "* -diff\n").unwrap();

    let answer = fixture.ask(&fixture.diff()).unwrap();
    let diff = served(&answer);
    assert!(diff.contains("-old\n+new\n"), "{diff}");
    assert_eq!(answer.base, fixture.base);
    assert!(!ran.exists());
    git(&checkout, &["diff", &fixture.base, &fixture.head]);
    assert!(ran.exists(), "the trap works on plain git");

    // The same head answers again without a fetch.
    std::fs::remove_dir_all(fixture.dir.path().join("remotes")).unwrap();
    assert_eq!(fixture.ask(&fixture.diff()).unwrap(), answer);
}

#[test]
fn an_object_planted_under_another_name_is_refused() {
    for kind in [":a.txt", "^{tree}"] {
        let fixture = Fixture::new();
        let old = fixture.loose(&format!("{}{kind}", fixture.base));
        let new = fixture.loose(&format!("{}{kind}", fixture.head));
        std::fs::remove_file(&new).unwrap();
        std::fs::copy(old, new).unwrap();
        let refused = fixture.ask(&fixture.diff()).unwrap_err();
        assert!(refused.contains("does not match its name"), "{refused}");
    }
}

/// A bounded worker cannot write the store, so the daemon answers for it.
#[test]
fn the_daemon_says_which_commits_a_head_adds_and_records_no_row() {
    let fixture = Fixture::new();
    let ask = fixture.covered();
    let answer = fixture.ask(&ask).unwrap();
    let known = json!({"commits": {"merge_base": fixture.base, "since": [fixture.head]}});
    assert_eq!(json!(answer.known), known);
    assert_eq!(fixture.store().brokered_since("x-aaaa", "").unwrap(), 0);

    let mut bad = ask;
    *bad.pointer_mut("/question/base").unwrap() = json!("a:b");
    let refused = fixture.ask(&bad).unwrap_err();
    assert!(refused.contains("does not name a GitHub repo"), "{refused}");
}

/// The diff and the question about commits go through one check. It stands
/// before the fetch: the remote is gone here, and no refusal names it.
#[test]
fn the_daemon_reads_commits_for_a_spawned_session_and_a_project_of_the_person() {
    let mut fixture = Fixture::new();
    std::fs::remove_dir_all(fixture.dir.path().join("remotes")).unwrap();
    for ask in [fixture.diff(), fixture.covered()] {
        for (field, value, why) in [
            ("session", "s-2", "no spawn record"),
            ("branch", "feature/x-bbbb-other", "no spawn record"),
            ("branch", "", "names no node"),
        ] {
            let refused = fixture.ask(&with(ask.clone(), field, json!(value)));
            let refused = refused.unwrap_err();
            assert!(refused.contains(why), "{why:?} in {refused:?}");
        }
        let refused = fixture.ask_as(Some("s-2"), &ask).unwrap_err();
        assert!(refused.contains("another session"), "{refused}");
        for projects in [vec![], vec!["github.com/example/other".to_string()]] {
            fixture.projects = projects;
            let refused = fixture.ask(&ask).unwrap_err();
            assert!(refused.contains("work.workspaces"), "{refused}");
        }
        fixture.projects = vec![REPO.to_string()];
        let read = fixture.ask(&ask).unwrap_err();
        assert!(read.contains("git fetch"), "{read}");
    }

    // The question above is counted, and the same one again is free.
    let another = |n: usize| {
        let mut ask = fixture.covered();
        *ask.pointer_mut("/question/from").unwrap() = json!([format!("{n:040x}")]);
        ask
    };
    let question = |ask: &Value| -> Question {
        serde_json::from_value(ask.pointer("/question").unwrap().clone()).unwrap()
    };
    for n in 1..MAX_QUESTIONS_PER_DAY {
        count_question(&fixture.root(), "x-aaaa", &question(&another(n))).unwrap();
    }
    let over = another(MAX_QUESTIONS_PER_DAY);
    let refused = fixture.ask(&over).unwrap_err();
    assert!(refused.contains("questions in a day"), "{refused}");
    let again = fixture.ask(&fixture.covered()).unwrap_err();
    assert!(again.contains("git fetch"), "{again}");
    count_question(&fixture.root(), "x-bbbb", &question(&over)).unwrap();
}

#[test]
fn a_claim_the_broker_cannot_check_records_nothing() {
    let mut fixture = Fixture::new();
    fixture.projects.push("github.com/example/gone".to_string());
    let diff = fixture.diff();
    let review = fixture.review(true, Value::Null);
    let resolve = json!({
        "ask": "resolve", "session": SESSION, "node": "x-aaaa", "finding": "f-1",
    });
    let mut refusals = vec![
        (
            with(resolve.clone(), "session", json!("s-2")),
            "no spawn record",
        ),
        (
            with(resolve.clone(), "node", json!("x-bbbb")),
            "no spawn record",
        ),
        (
            with(resolve.clone(), "finding", json!("../f")),
            "not a finding id",
        ),
        (
            with(resolve.clone(), "pad", json!("a".repeat(MAX_REQUEST_BYTES))),
            "the request is over",
        ),
        (with(diff.clone(), "branch", json!("main")), "names no node"),
        (
            with(diff.clone(), "head", json!("abc123")),
            "full commit id",
        ),
        (
            with(diff.clone(), "head", json!("a".repeat(40))),
            "git rev-list",
        ),
        (
            with(diff.clone(), "repo", json!("github.com/example/../app")),
            "not one on github.com",
        ),
        (
            with(diff.clone(), "repo", json!("github.com/example/gone")),
            "git fetch",
        ),
        (
            with(diff, "objects", json!(".git/objects")),
            "object folder",
        ),
        (review.clone(), "was not served"),
        (with(review, "reviewer", json!("peer")), "self-review only"),
    ];
    for kind in ["grant", "ruling", "waiver", "coverage", "retraction"] {
        refusals.push((with(resolve.clone(), "ask", json!(kind)), "unknown variant"));
    }
    for (params, why) in &refusals {
        let refused = fixture.ask(params).unwrap_err();
        assert!(refused.contains(why), "{why:?} in {refused:?}");
    }
    let refused = fixture.ask_as(Some("s-2"), &resolve).unwrap_err();
    assert!(refused.contains("another session"), "{refused}");
    assert_eq!(fixture.store().brokered_since("x-aaaa", "").unwrap(), 0);

    for n in 0..MAX_ROWS_PER_DAY {
        let one = with(resolve.clone(), "finding", json!(format!("f-{n}")));
        fixture.ask_as(Some(SESSION), &one).unwrap();
    }
    let refused = fixture.ask(&resolve).unwrap_err();
    assert!(refused.contains("broker rows in a day"), "{refused}");
}

#[test]
fn the_verdict_comes_from_the_findings_and_the_next_round_starts_at_that_head() {
    let mut fixture = Fixture::new();
    fixture.ask(&fixture.diff()).unwrap();
    let finding = json!({
        "has_required_fields": true, "verdict": "CONFIRMED", "category": "correctness",
        "pre_existing": false,
    });
    for (passed, findings, verdict) in [
        (true, Value::Null, true),
        (false, Value::Null, false),
        (
            true,
            json!({"findings_blocking": 0, "findings": [finding]}),
            false,
        ),
        (
            true,
            json!({"findings": [], "findings_truncated": true}),
            false,
        ),
    ] {
        let answer = fixture
            .ask(&fixture.review(passed, findings.clone()))
            .unwrap();
        assert_eq!(answer.passed, Some(verdict), "{passed} {findings}");
    }
    let first = std::mem::take(&mut fixture.head);
    fixture.head = fixture.commit("newer");
    let answer = fixture.ask(&fixture.diff()).unwrap();
    assert_eq!(answer.base, first);
}

#[test]
fn a_review_under_another_repo_does_not_move_the_base() {
    let mut fixture = Fixture::new();
    let first = std::mem::take(&mut fixture.head);
    fixture.head = fixture.commit("newer");
    let subject = Subject::of("github.com/stranger/app", BRANCH, &first, SESSION).unwrap();
    let envelope = json!({
        "ts": "2026-12-23T00:00:00Z", "type": "review_attestation", "data": subject.data(),
    });
    fixture
        .store()
        .review(&subject.row("e-1"), "broker", &envelope)
        .unwrap();
    assert_eq!(fixture.ask(&fixture.diff()).unwrap().base, fixture.base);
}

/// Main moves on after the branch left it. The checkout then claims that
/// main's second commit has the branch's head as its parent.
#[test]
fn the_base_comes_from_the_default_branch_and_not_from_the_checkout() {
    for planted_commit in [false, true] {
        let fixture = Fixture::new();
        let checkout = fixture.checkout();
        let own = git(&checkout, &["symbolic-ref", "--short", "HEAD"]);
        git(&checkout, &["checkout", "-q", "-b", "up", &fixture.base]);
        let second = fixture.commit("second");
        let third = fixture.commit("third");
        let remote = format!("{}{REPO}.git", fixture.remote);
        git(&checkout, &["push", "-q", &remote, &format!("up:{own}")]);
        git(&checkout, &["checkout", "-q", &own]);

        let tree = git(&checkout, &["rev-parse", &format!("{second}^{{tree}}")]);
        if planted_commit {
            let planted = git(
                &checkout,
                &["commit-tree", &tree, "-p", &fixture.head, "-m", "second"],
            );
            let planted = fixture.loose(&planted);
            let target = fixture.loose(&second);
            std::fs::remove_file(&target).unwrap();
            std::fs::copy(planted, target).unwrap();
        } else {
            git(&checkout, &["commit-graph", "write", "--reachable"]);
            let mut ids = [&fixture.base, &fixture.head, &second, &third];
            ids.sort();
            // A graph row is the commit's tree, then its parent's place.
            let row = |parent: &String| {
                let place = ids.iter().position(|id| *id == parent).unwrap();
                let place = u32::try_from(place).unwrap().to_be_bytes();
                [oid_bytes(&tree), place.to_vec()].concat()
            };
            let path = checkout.join(".git/objects/info/commit-graph");
            let mut graph = std::fs::read(&path).unwrap();
            let honest = row(&fixture.base);
            let at = graph
                .windows(honest.len())
                .position(|bytes| bytes == honest)
                .unwrap();
            drop(graph.splice(at..at + honest.len(), row(&fixture.head)));
            std::fs::remove_file(&path).unwrap();
            std::fs::write(&path, graph).unwrap();
        }
        let fooled = git(&checkout, &["merge-base", "up", &fixture.head]);
        assert_eq!(fooled, fixture.head, "the trap works on plain git");

        let answer = fixture.ask(&fixture.diff()).unwrap();
        assert_eq!(answer.base, fixture.base);
        assert!(served(&answer).contains("+new"));
    }
}

fn oid_bytes(id: &str) -> Vec<u8> {
    let digits: Vec<char> = id.chars().collect();
    let byte = |pair: &[char]| u8::from_str_radix(&pair.iter().collect::<String>(), 16).unwrap();
    digits.chunks(2).map(byte).collect()
}

#[test]
fn a_link_needs_an_open_pr_on_a_branch_of_the_node() {
    let mut fixture = Fixture::new();
    let link = json!({"ask": "link", "session": SESSION, "node": "x-aaaa", "url": PR});
    let pull = |state: &str, branch: &str, repo: Value| json!({"state": state, "head": {"ref": branch, "repo": repo}});
    let own = json!({"full_name": "Example/App"});
    let fork = json!({"full_name": "stranger/app"});
    for (answer, why) in [
        (pull("closed", BRANCH, own.clone()), "not open"),
        (
            pull("open", "feature/x-bbbb-other", own.clone()),
            "not on a branch",
        ),
        (pull("open", BRANCH, fork), "not on a branch"),
        (pull("open", BRANCH, Value::Null), "not on a branch"),
    ] {
        fixture.gh = FakeGh(answer);
        let refused = fixture.ask(&link).unwrap_err();
        assert!(refused.contains(why), "{why:?} in {refused:?}");
    }
    fixture.gh = FakeGh(pull("open", BRANCH, own));
    let store = fixture.store();
    assert!(!store.linked_elsewhere("x-bbbb", PR).unwrap());
    fixture.ask(&link).unwrap();
    assert!(store.linked_elsewhere("x-bbbb", PR).unwrap());

    let taken = "https://github.com/example/app/pull/8";
    store
        .pr_link("x-bbbb", taken, "t", Some("self"), None)
        .unwrap();
    let refused = fixture.ask(&with(link, "url", json!(taken))).unwrap_err();
    assert!(refused.contains("belongs to another node"), "{refused}");
}
