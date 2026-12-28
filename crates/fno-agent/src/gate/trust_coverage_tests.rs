use super::*;
use crate::bounded_cmd::OutputBounded;
use std::process::Command;

const REPO: &str = "github.com/example/app";

/// A repository whose branch was reviewed at `at` and then moved onto a later
/// main as `head`, with nothing else changed. The remote has main only.
struct Fixture {
    dir: tempfile::TempDir,
    at: String,
    head: String,
}

impl Fixture {
    fn new() -> Self {
        let mut fixture = Self {
            dir: tempfile::tempdir().unwrap(),
            at: String::new(),
            head: String::new(),
        };
        std::fs::create_dir_all(fixture.work().join("src")).unwrap();
        fixture.git(&["init", "-q", "-b", "main"]);
        fixture.git(&["config", "user.email", "scratch@example.com"]);
        fixture.git(&["config", "user.name", "scratch"]);
        fixture.commit("src/kept.rs", "kept\n");
        fixture.commit("docs/kept.md", "kept\n");
        fixture.git(&["checkout", "-q", "-b", "work"]);
        fixture.commit("src/one.rs", "one\n");
        fixture.at = fixture.commit("src/two.rs", "two\n");
        fixture.git(&["checkout", "-q", "main"]);
        fixture.commit("other/main.rs", "main moved\n");
        let remote = fixture.dir.path().join(format!("remotes/{REPO}.git"));
        // GitHub sends commits alone when it is asked for them.
        let filter = "uploadpack.allowFilter=true";
        fixture.git(&[
            "clone",
            "-q",
            "--bare",
            "-c",
            filter,
            ".",
            remote.to_str().unwrap(),
        ]);
        fixture.git(&["checkout", "-q", "work"]);
        fixture.git(&["rebase", "-q", "main"]);
        fixture.head = fixture.git(&["rev-parse", "HEAD"]);
        fixture
    }

    fn work(&self) -> PathBuf {
        self.dir.path().join("w")
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(self.work())
            .args(args)
            .output_bounded(60)
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn commit(&self, file: &str, text: &str) -> String {
        let file = self.work().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        self.git(&["add", "."]);
        self.git(&["commit", "-q", "-m", text]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// Give the object `name` the content of the object `other`.
    fn plant(&self, name: &str, other: &str) {
        let [name, other] = [name, other].map(|spec| {
            let id = self.git(&["rev-parse", spec]);
            let (folder, file) = id.split_at(2);
            self.work().join(".git/objects").join(folder).join(file)
        });
        std::fs::remove_file(&name).unwrap();
        std::fs::copy(other, name).unwrap();
    }

    fn question(&self, about: About) -> Question {
        Question {
            repo: REPO.to_string(),
            base: "main".to_string(),
            base_seen: String::new(),
            from: Vec::new(),
            head: self.head.clone(),
            about,
        }
    }

    fn review(&self) -> Question {
        let at = self.at.clone();
        self.question(About::Review { at, cap: 0 })
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn answer(&self, question: &Question) -> Result<Known, String> {
        let remote = format!("file://{}/remotes/", self.dir.path().display());
        question
            .answer(
                &self.root(),
                &remote,
                &self.work().join(".git/objects"),
                None,
            )
            .map_err(|error| error.to_string())
    }
}

/// Main moves many times while a PR is open, and its merge base stays.
#[test]
fn an_answer_is_read_once_for_its_merge_bases() {
    let fixture = Fixture::new();
    let mut commits = fixture.question(About::Commits);
    commits.from = vec![fixture.at.clone()];
    let first = fixture.answer(&commits).unwrap();
    let merge_base = fixture.git(&["rev-parse", "main"]);
    let since = fixture.git(&["rev-list", "--reverse", "main..work"]);
    let since = since.lines().map(str::to_string).collect();
    let read = Commits {
        merge_base: merge_base.clone(),
        since,
    };
    assert_eq!(first, Known::Commits(read));
    // Saved under the merge base of the store and not under the asker's.
    assert!(commits.remembered_in(&fixture.root()).is_none());
    let mut review = fixture.review();
    let carried = Known::Review(Freshness::CarriedBaseSync);
    assert_eq!(fixture.answer(&review).unwrap(), carried);

    let old = fixture.git(&["merge-base", "main", &fixture.at]);
    std::fs::remove_dir_all(fixture.dir.path().join("remotes")).unwrap();
    std::fs::remove_dir_all(fixture.work()).unwrap();
    commits.from = vec![merge_base.clone()];
    review.from = vec![old, merge_base];
    for question in [&mut commits, &mut review] {
        question.base_seen = "a".repeat(40);
    }
    assert_eq!(fixture.answer(&commits).unwrap(), first);
    assert_eq!(fixture.answer(&review).unwrap(), carried);
}

/// A stop check gives the whole question one limit, the wait for the store
/// included.
#[test]
fn an_asker_with_a_time_limit_does_not_wait_past_it() {
    let fixture = Fixture::new();
    let question = fixture.question(About::Commits);
    let ask = |limit| {
        let until = Some(Instant::now() + std::time::Duration::from_millis(limit));
        let objects = fixture.work().join(".git/objects");
        question
            .answer(&fixture.root(), "file:///none/", &objects, until)
            .unwrap_err()
    };
    let started = Instant::now();
    assert!(matches!(ask(500), ObjectsError::Late));
    let _held = ObjectStore::open(&fixture.root(), "", None).unwrap();
    assert!(matches!(ask(500), ObjectsError::Busy));
    assert!(started.elapsed().as_secs() < 10);
}

/// The store has seen the base that the asker has, so it does not fetch. A
/// squash merge puts a new commit over the same root folder that the store
/// already copied, so the store fetches again and still answers.
#[test]
fn a_known_base_is_not_fetched_again_and_an_unknown_one_is_no_answer() {
    let fixture = Fixture::new();
    fixture.answer(&fixture.question(About::Commits)).unwrap();
    // The review ask copies the branch's changed folders into the store.
    fixture.answer(&fixture.review()).unwrap();
    // A squash merge of the branch: the commit carries the root folder that
    // the review copied, and no commit of the work.
    let squash = fixture.git(&["commit-tree", "work^{tree}", "-p", "main", "-m", "squash"]);
    fixture.git(&["branch", "squash", &squash]);
    let remote = fixture.dir.path().join(format!("remotes/{REPO}.git"));
    fixture.git(&["push", "-q", remote.to_str().unwrap(), "squash:main"]);
    let mut review = fixture.review();
    review.base_seen = squash.clone();
    // The fetch of the squash needs the remote, so it goes before the
    // refusal asks, whose remote is gone.
    assert!(fixture.answer(&review).is_ok());
    std::fs::remove_dir_all(fixture.dir.path().join("remotes")).unwrap();
    review.base_seen = fixture.git(&["rev-parse", "main"]);
    assert!(fixture.answer(&review).is_ok());
    review.base_seen = fixture.head.clone();
    let refused = fixture.answer(&review).unwrap_err();
    assert!(refused.starts_with("git fetch"), "{refused}");
    assert!(refused.contains("fatal:"), "{refused}");
    assert!(refused.contains("and the repository exists."), "{refused}");
}

/// The repository's own refs name another main, which has the new commit.
#[test]
fn the_base_is_the_remote_s_and_not_the_one_the_repository_names() {
    let mut fixture = Fixture::new();
    fixture.commit("src/new.rs", "not reviewed\n");
    fixture.git(&["branch", "-f", "main", "HEAD"]);
    fixture.git(&["commit", "-q", "--allow-empty", "-m", "head"]);
    fixture.head = fixture.git(&["rev-parse", "HEAD"]);
    let stale = Known::Review(Freshness::Stale);
    assert_eq!(fixture.answer(&fixture.review()).unwrap(), stale);
    let Known::Commits(commits) = fixture.answer(&fixture.question(About::Commits)).unwrap() else {
        panic!("another kind of answer");
    };
    assert_eq!(commits.since.len(), 4);
}

#[test]
fn an_object_under_another_name_is_no_answer_and_is_not_remembered() {
    for (name, other) in [
        ("work:src", "main:src"),
        ("work^{tree}", "main^{tree}"),
        ("work~1", "main"),
        ("main:src", "work:src"),
        ("main^{tree}", "work^{tree}"),
    ] {
        let fixture = Fixture::new();
        fixture.plant(name, other);
        let review = fixture.review();
        assert!(fixture.answer(&review).is_err(), "{name} as {other}");
        assert!(review.remembered_in(&fixture.root()).is_none());
    }
}

/// The count of changed lines is the one answer that reads files.
#[test]
fn a_small_change_is_counted_from_files_that_match_their_names() {
    let mut fixture = Fixture::new();
    fixture.head = fixture.commit("src/two.rs", "two again\n");
    let at = fixture.at.clone();
    let review = fixture.question(About::Review { at, cap: 100 });
    let carried = Freshness::CarriedInterdiff { lines: 2, cap: 100 };
    let known = fixture.answer(&review).unwrap();
    assert_eq!(known, Known::Review(carried));

    std::fs::remove_dir_all(fixture.root()).unwrap();
    fixture.plant("work:src/two.rs", "work:src/one.rs");
    let refused = fixture.answer(&review).unwrap_err();
    assert!(refused.contains("does not match its name"), "{refused}");
}

#[test]
fn a_question_names_a_github_repo_a_branch_and_full_ids() {
    let fixture = Fixture::new();
    let with = |change: &dyn Fn(&mut Question)| {
        let mut question = fixture.review();
        change(&mut question);
        question.is_plain()
    };
    assert!(with(&|_| {}));
    assert!(with(&|q| q.base = "release/2.0".into()));
    for base in ["", "-x", "a..b", "a:b", "a//b", "+a", "a/.b", "a b"] {
        assert!(!with(&|q| q.base = base.into()), "{base:?}");
    }
    assert!(!with(&|q| q.repo = "example.com/o/r".into()));
    assert!(!with(&|q| q.head = "HEAD".into()));
    assert!(!with(&|q| q.base_seen = "main".into()));
    assert!(!with(&|q| q.from = vec!["main".into()]));
    let at = "--all".to_string();
    assert!(!with(&|q| q.about = About::Review {
        at: at.clone(),
        cap: 0
    }));
}
